//! Server-sent events (design/events.md): hints that tell open web clients
//! what to refetch. A stream is closed by dropping it here; nothing is kept
//! for streams that are not open.

use std::{
    collections::{BTreeMap, BTreeSet},
    convert::Infallible,
    sync::{Mutex, MutexGuard},
    time::Duration,
};

use axum::response::sse::Event;
use futures_util::{Stream, StreamExt, stream};
use jiff::Timestamp;
use serde::Serialize;
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::{self, Instant, Interval, MissedTickBehavior},
};

use common::id::Id;

use crate::{
    access,
    accounts::auth::{Auth, now_ms},
    app::AppState,
    error::ApiError,
    repository::{AssetMonths, PurgedAsset},
};

/// Most changes a stream holds until it can send them. One that falls further
/// behind is closed: its client reconnects and refetches everything.
const MAX_PENDING: usize = 10_000;

/// What happened to an asset or an album.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Created(Id),
    /// Ready, failed, with new derived images, or with a flag changed.
    Updated(Id),
    /// Moved to the trash at `trashed_at` (Unix milliseconds).
    Trashed {
        id: Id,
        trashed_at: i64,
    },
    /// Restored from the trash it entered at `trashed_at` (Unix milliseconds),
    /// so that month of the trash is refetched too.
    Restored {
        id: Id,
        trashed_at: i64,
    },
    /// Marked for purge, with the months it was in: it can no longer be read,
    /// so it is published only to whoever could see it just before.
    Purged(PurgedAsset),
    /// An album was created, renamed or deleted, or its assets changed. It is
    /// published only to its owner, who saw it (a deleted one just before).
    Album(Id),
}

/// The open streams, oldest first.
#[derive(Debug, Default)]
pub struct Events {
    streams: Mutex<Vec<OpenStream>>,
}

/// Dropping it closes the stream at once.
#[derive(Debug)]
struct OpenStream {
    user_id: Id,
    token_id: Id,
    changes: mpsc::Sender<Change>,
    _open: oneshot::Sender<Infallible>,
}

/// A stream's end of an [`OpenStream`].
#[derive(Debug)]
struct Subscription {
    changes: mpsc::Receiver<Change>,
    /// Ends when the stream is closed.
    open: oneshot::Receiver<Infallible>,
}

impl Events {
    /// Tells the streams of a user who may see the asset. Each stream checks
    /// that again when it sends.
    pub fn publish(&self, user_id: Id, change: &Change) {
        // A stream that is gone, or that is too far behind, is dropped.
        self.streams().retain(|stream| {
            stream.user_id != user_id || stream.changes.try_send(change.clone()).is_ok()
        });
    }

    /// Closes the streams of a session that was revoked.
    pub fn close_session(&self, token_id: Id) {
        self.streams().retain(|stream| stream.token_id != token_id);
    }

    /// Opens a stream, closing the user's oldest ones so that at most
    /// `per_user` are open.
    fn open(&self, auth: Auth, per_user: usize) -> Subscription {
        let (sender, changes) = mpsc::channel(MAX_PENDING);
        let (guard, open) = oneshot::channel();
        let mut streams = self.streams();
        streams.retain(|stream| !stream.changes.is_closed());
        let of_user = streams
            .iter()
            .filter(|stream| stream.user_id == auth.user_id)
            .count();
        let mut excess = (of_user + 1).saturating_sub(per_user);
        streams.retain(|stream| {
            let close = excess > 0 && stream.user_id == auth.user_id;
            excess -= usize::from(close);
            !close
        });
        streams.push(OpenStream {
            user_id: auth.user_id,
            token_id: auth.token_id,
            changes: sender,
            _open: guard,
        });
        Subscription { changes, open }
    }

    fn streams(&self) -> MutexGuard<'_, Vec<OpenStream>> {
        self.streams.lock().expect("lock poisoned")
    }
}

/// Publishes [`Change::Updated`] for every asset with that content.
pub async fn content_changed(state: &AppState, content_hash: &[u8; 32]) {
    // A stream opened after this starts from what is stored now.
    if state.events().streams().is_empty() {
        return;
    }
    match state.repository().assets_of_content(content_hash).await {
        Ok(assets) => {
            for asset in assets {
                state
                    .events()
                    .publish(asset.user_id, &Change::Updated(asset.id));
            }
        }
        // Only a hint is lost; the change itself is stored.
        Err(error) => tracing::error!(%error, "could not send the events of a content"),
    }
}

/// How often a stream sends.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// The shortest time between two batches of events.
    pub batch: Duration,
    /// Between keepalives, which also check the session again.
    pub keepalive: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            batch: Duration::from_secs(1),
            keepalive: Duration::from_secs(30),
        }
    }
}

/// Opens an event stream for `auth`'s user. It ends when its session is
/// revoked or no longer valid, when newer streams of the user take its place,
/// when it falls too far behind, and when `api` stops.
pub fn stream(
    state: AppState,
    auth: Auth,
    timing: Timing,
) -> impl Stream<Item = Result<Event, Infallible>> + Send + use<> {
    let per_user = usize::try_from(state.limits().sse_streams_per_user).unwrap_or(usize::MAX);
    let Subscription { changes, open } = state.events().open(auth, per_user);
    let mut keepalive = time::interval(timing.keepalive);
    keepalive.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let connection = Connection {
        open,
        stopping: state.stopping(),
        feed: Feed {
            state,
            auth,
            changes,
            keepalive,
            batch: timing.batch,
            next_batch: Instant::now(),
        },
    };
    stream::unfold(connection, |mut connection| async {
        let events = connection.next().await?;
        Some((stream::iter(events), connection))
    })
    .flatten()
    .map(Ok)
}

struct Connection {
    open: oneshot::Receiver<Infallible>,
    stopping: watch::Receiver<bool>,
    feed: Feed,
}

impl Connection {
    /// The next events to send; `None` ends the stream.
    async fn next(&mut self) -> Option<Vec<Event>> {
        tokio::select! {
            biased;
            _ = &mut self.open => None,
            _ = self.stopping.wait_for(|stopping| *stopping) => None,
            events = self.feed.next() => events,
        }
    }
}

struct Feed {
    state: AppState,
    auth: Auth,
    changes: mpsc::Receiver<Change>,
    /// Its first tick is immediate: the session was authenticated before the
    /// stream opened, and may have been revoked in between.
    keepalive: Interval,
    batch: Duration,
    next_batch: Instant,
}

impl Feed {
    async fn next(&mut self) -> Option<Vec<Event>> {
        loop {
            let mut changes = Vec::new();
            let receive = async {
                time::sleep_until(self.next_batch).await;
                self.changes.recv_many(&mut changes, MAX_PENDING).await
            };
            tokio::select! {
                biased;
                _ = self.keepalive.tick() => return self.keepalive().await,
                // The sender lives as long as the stream is open.
                received = receive => if received == 0 {
                    return None;
                },
            }
            match self.messages(&changes).await {
                Ok(messages) if messages.is_empty() => {}
                Ok(messages) => {
                    self.next_batch = Instant::now() + self.batch;
                    return Some(messages);
                }
                // Logged already; the client reconnects and refetches.
                Err(_) => return None,
            }
        }
    }

    /// The keepalive comment, if the session is still valid.
    async fn keepalive(&self) -> Option<Vec<Event>> {
        let valid = self
            .state
            .repository()
            .is_token_valid(self.auth.token_id, self.auth.user_id, now_ms())
            .await
            .map_err(ApiError::internal)
            .ok()?;
        valid.then(|| vec![Event::default().comment("keepalive")])
    }

    /// One message per kind of change, with the assets the user may see now
    /// and the albums that changed.
    async fn messages(&self, changes: &[Change]) -> Result<Vec<Event>, ApiError> {
        let Batch {
            created,
            updated,
            removed,
            purged,
            albums,
        } = Batch::of(changes);
        let mut named: BTreeSet<Id> = created.clone();
        named.extend(updated.keys());
        named.extend(removed.keys());
        let months = if named.is_empty() {
            BTreeMap::new()
        } else {
            let repository = self.state.repository();
            let readable = access::readable_assets(repository, self.auth, &named).await?;
            repository
                .asset_months(&readable)
                .await
                .map_err(ApiError::internal)?
        };
        // The month the change names, or the one it is in now. A restore
        // followed by a purge in this batch still names the month it left.
        let asset_event = |id: &Id, trashed_at: Option<i64>| {
            let months = months
                .get(id)
                .or_else(|| trashed_at.and(purged.get(id).copied()))?;
            Some((
                *id,
                ChangedAsset {
                    id: id.to_string(),
                    capture_month: &months.capture_month,
                    upload_month: &months.upload_month,
                    trashed_month: trashed_at
                        .and_then(utc_month)
                        .or_else(|| months.trashed_month.clone()),
                },
            ))
        };
        let mut gone: Vec<(Id, ChangedAsset<'_>)> = removed
            .iter()
            .filter_map(|(id, trashed_at)| asset_event(id, Some(*trashed_at)))
            .chain(purged.iter().map(|(id, months)| {
                (
                    *id,
                    ChangedAsset {
                        id: id.to_string(),
                        capture_month: &months.capture_month,
                        upload_month: &months.upload_month,
                        trashed_month: months.trashed_month.clone(),
                    },
                )
            }))
            .collect();
        gone.sort_by_key(|(id, _)| *id);
        let mut messages = Vec::new();
        for (name, assets) in [
            (
                "asset.created",
                created
                    .iter()
                    .filter_map(|id| asset_event(id, None))
                    .collect::<Vec<_>>(),
            ),
            (
                "asset.updated",
                updated
                    .iter()
                    .filter_map(|(id, trashed_at)| asset_event(id, *trashed_at))
                    .collect(),
            ),
            ("asset.removed", gone),
        ] {
            let assets: Vec<ChangedAsset<'_>> =
                assets.into_iter().map(|(_, asset)| asset).collect();
            if !assets.is_empty() {
                let data =
                    serde_json::to_string(&AssetsChanged { assets }).map_err(ApiError::internal)?;
                messages.push(Event::default().event(name).data(data));
            }
        }
        if !albums.is_empty() {
            let albums = albums
                .iter()
                .map(|id| ChangedAlbum { id: id.to_string() })
                .collect();
            let data =
                serde_json::to_string(&AlbumsChanged { albums }).map_err(ApiError::internal)?;
            messages.push(Event::default().event("album.changed").data(data));
        }
        Ok(messages)
    }
}

/// A batch of changes, each asset once per kind of event.
#[derive(Debug, Default)]
struct Batch<'a> {
    created: BTreeSet<Id>,
    /// With when a restored asset was trashed, for the trash month it left.
    updated: BTreeMap<Id, Option<i64>>,
    /// With when it was trashed, as the change says: the asset may be back by
    /// the time the batch reads it.
    removed: BTreeMap<Id, i64>,
    /// With the months it was in: it cannot be read any more.
    purged: BTreeMap<Id, &'a AssetMonths>,
    albums: BTreeSet<Id>,
}

impl<'a> Batch<'a> {
    fn of(changes: &'a [Change]) -> Self {
        let mut batch = Self::default();
        for change in changes {
            match change {
                Change::Created(id) => {
                    batch.created.insert(*id);
                }
                Change::Updated(id) => {
                    batch.updated.entry(*id).or_insert(None);
                }
                Change::Restored { id, trashed_at } => {
                    // Back in the views: no longer removed. The first restore
                    // keeps its month.
                    batch.removed.remove(id);
                    batch
                        .updated
                        .entry(*id)
                        .or_insert(None)
                        .get_or_insert(*trashed_at);
                }
                Change::Trashed { id, trashed_at } => {
                    batch.removed.insert(*id, *trashed_at);
                }
                Change::Purged(asset) => {
                    batch.removed.remove(&asset.id);
                    batch.purged.insert(asset.id, &asset.months);
                }
                Change::Album(id) => {
                    batch.albums.insert(*id);
                }
            }
        }
        batch
    }
}

/// The UTC month, `YYYY-MM`, of a time in Unix milliseconds.
fn utc_month(millis: i64) -> Option<String> {
    let time = Timestamp::from_millisecond(millis).ok()?;
    Some(time.strftime("%Y-%m").to_string())
}

/// The data of an asset event.
#[derive(Debug, Serialize)]
struct AssetsChanged<'a> {
    assets: Vec<ChangedAsset<'a>>,
}

/// The data of `album.changed`.
#[derive(Debug, Serialize)]
struct AlbumsChanged {
    albums: Vec<ChangedAlbum>,
}

#[derive(Debug, Serialize)]
struct ChangedAlbum {
    id: String,
}

#[derive(Debug, Serialize)]
struct ChangedAsset<'a> {
    id: String,
    capture_month: &'a str,
    upload_month: &'a str,
    /// While it is in the trash, or when it was just restored from it.
    #[serde(skip_serializing_if = "Option::is_none")]
    trashed_month: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{accounts::auth::Transport, repository::TokenKind};

    fn auth(user_id: Id, token_id: Id) -> Auth {
        Auth {
            token_id,
            user_id,
            kind: TokenKind::Session,
            is_owner: false,
            transport: Transport::Cookie,
        }
    }

    fn is_open(subscription: &mut Subscription) -> bool {
        matches!(
            subscription.open.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        )
    }

    #[test]
    fn a_stream_past_the_limit_closes_the_users_oldest() {
        let events = Events::default();
        let (user, other) = (Id::generate(), Id::generate());
        let mut others = events.open(auth(other, Id::generate()), 2);
        let mut streams: Vec<Subscription> = (0..4)
            .map(|_| events.open(auth(user, Id::generate()), 2))
            .collect();
        let open: Vec<bool> = streams.iter_mut().map(is_open).collect();
        assert_eq!(open, [false, false, true, true]);
        assert!(is_open(&mut others), "another user's");
        // One that ended on its own no longer counts.
        drop(streams.pop());
        let mut newest = events.open(auth(user, Id::generate()), 2);
        assert!(is_open(&mut streams[2]), "still within the limit");
        assert!(is_open(&mut newest), "the newest");
    }

    #[test]
    fn closing_a_session_closes_only_its_streams() {
        let events = Events::default();
        let (user, token) = (Id::generate(), Id::generate());
        let mut first = events.open(auth(user, token), 9);
        let mut second = events.open(auth(user, token), 9);
        let mut other = events.open(auth(user, Id::generate()), 9);
        events.close_session(token);
        assert!(!is_open(&mut first), "the session's");
        assert!(!is_open(&mut second), "the session's");
        assert!(is_open(&mut other), "another session's");
    }

    #[test]
    fn a_stream_too_far_behind_is_closed() {
        let events = Events::default();
        let user = Id::generate();
        let mut stream = events.open(auth(user, Id::generate()), 9);
        let change = Change::Updated(Id::generate());
        for _ in 0..MAX_PENDING {
            events.publish(user, &change);
        }
        assert!(is_open(&mut stream), "full");
        events.publish(Id::generate(), &change);
        assert!(is_open(&mut stream), "another user's change");
        events.publish(user, &change);
        assert!(!is_open(&mut stream), "overflowed");
    }
}
