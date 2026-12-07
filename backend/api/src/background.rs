//! `api`'s background loop (design/pipeline.md): periodic passes over the
//! database. Each pass runs in its own task, so a panic is logged and the next
//! pass runs normally; no pass starts once the instance is stopping.

use std::{future::Future, time::Duration};

use tokio::{
    sync::watch,
    time::{self, MissedTickBehavior},
};

use common::id::Id;

use crate::{
    accounts::auth::now_ms,
    app::AppState,
    events::{self, Change},
    repository::ExpiredAsset,
};

/// How often expired leases are swept, a fraction of the lease length so a
/// crashed worker's jobs come back soon after their lease ends.
const SWEEP_EVERY: Duration = Duration::from_secs(10);
/// Assets marked for purge deleted per batch, each batch one write
/// transaction. Provisional, until measured against how long a batch holds
/// the writer on the reference hardware.
pub const PURGE_BATCH: u32 = 100;
/// How often marked assets are looked for without a new mark, so a batch that
/// failed is tried again.
const PURGE_RETRY_EVERY: Duration = Duration::from_secs(60);
/// How often the daily pass runs (design/maintenance.md), the first on start,
/// with nothing stored.
const DAILY_EVERY: Duration = Duration::from_hours(24);
/// A day of trash retention, in milliseconds.
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// Runs the background passes until the instance is stopping. A pass in progress
/// then finishes; no new one starts.
pub async fn run(state: AppState) {
    let sweeps = {
        let state = state.clone();
        every(SWEEP_EVERY, state.stopping(), "lease sweep", move || {
            sweep_leases(state.clone())
        })
    };
    let daily_passes = {
        let state = state.clone();
        every(DAILY_EVERY, state.stopping(), "daily pass", move || {
            daily(state.clone())
        })
    };
    tokio::join!(sweeps, daily_passes, purges(state));
}

/// The daily pass: marks for purge every trashed asset past the trash
/// retention, of every user, for the batches of [`purge`] to delete; an asset
/// can stay up to a day past it. A failure waits for the next pass.
pub async fn daily(state: AppState) {
    let retention = i64::from(state.trash_retention_days()) * DAY_MS;
    let marked = state
        .repository()
        .mark_expired_trash_for_purge(now_ms() - retention)
        .await;
    match marked {
        Ok(expired) => {
            if !expired.is_empty() {
                tracing::info!(
                    marked = expired.len(),
                    "daily purge: marked the trash past its retention"
                );
            }
            for ExpiredAsset { user_id, asset } in expired {
                state.events().publish(user_id, &Change::Purged(asset));
            }
        }
        Err(error) => {
            tracing::error!(%error, "daily purge failed; tried again on the next pass");
        }
    }
}

/// Purges what is marked: on start, so a restart resumes, then whenever
/// assets are marked, and every [`PURGE_RETRY_EVERY`].
async fn purges(state: AppState) {
    let mut stop = state.stopping();
    loop {
        if *stop.borrow() {
            return;
        }
        if let Err(error) = tokio::spawn(purge(state.clone())).await {
            tracing::error!(pass = "purge", %error, "background pass failed; the next one runs as usual");
        }
        tokio::select! {
            biased;
            _ = stop.wait_for(|stopping| *stopping) => return,
            () = state.repository().purge_marked() => {}
            () = time::sleep(PURGE_RETRY_EVERY) => {}
        }
    }
}

/// Deletes the assets marked for purge, batch after batch, trying each once:
/// one whose original cannot be deleted waits for the next pass without
/// holding back those after it. Ends when every marked asset was tried, a
/// batch fails or the instance is stopping.
pub async fn purge(state: AppState) {
    let stop = state.stopping();
    let mut after = None;
    loop {
        match purge_batch(&state, after).await {
            Ok(Batch {
                last,
                deleted,
                full,
            }) => {
                if deleted > 0 {
                    tracing::info!(deleted, "purged a batch of assets");
                }
                if !full || *stop.borrow() {
                    return;
                }
                after = last;
            }
            Err(error) => {
                tracing::error!(%error, "purging a batch failed; tried again later");
                return;
            }
        }
    }
}

/// What one batch did.
struct Batch {
    /// The last marked asset it tried.
    last: Option<Id>,
    /// Assets whose original and row it deleted.
    deleted: usize,
    /// Whether it found a whole batch, so more may follow.
    full: bool,
}

/// Deletes up to [`PURGE_BATCH`] marked assets after `after`: each original
/// first (a missing one counts as deleted), then their rows in one
/// transaction, then the derived files no content references any more, before
/// letting the writer go.
async fn purge_batch(state: &AppState, after: Option<Id>) -> Result<Batch, sqlx::Error> {
    let repository = state.repository();
    let store = state.store();
    let marked = repository.marked_assets(after, PURGE_BATCH).await?;
    let last = marked.last().map(|asset| asset.id);
    let full = u32::try_from(marked.len()).is_ok_and(|marked| marked >= PURGE_BATCH);
    if marked.is_empty() {
        return Ok(Batch {
            last,
            deleted: 0,
            full,
        });
    }
    let paused = state.pause_uploads().await;
    let mut gone = Vec::with_capacity(marked.len());
    for asset in &marked {
        match store.delete(&asset.key).await {
            Ok(()) => gone.push(asset.id),
            Err(error) => {
                tracing::error!(asset_id = %asset.id, %error, "could not delete an original; tried again later");
            }
        }
    }
    if gone.is_empty() {
        return Ok(Batch {
            last,
            deleted: 0,
            full,
        });
    }
    let freed = repository.delete_marked(&gone).await?;
    drop(paused);
    for key in &freed.derived {
        if let Err(error) = store.delete(key).await {
            tracing::warn!(key = key.as_str(), %error, "could not delete a derived file no content uses");
        }
    }
    drop(freed);
    Ok(Batch {
        last,
        deleted: gone.len(),
        full,
    })
}

/// Ends the expired leases and logs what it did.
async fn sweep_leases(state: AppState) {
    match state.repository().sweep_expired_leases(now_ms()).await {
        Ok(swept) if !swept.failed.is_empty() => {
            tracing::warn!(
                retried = swept.retried,
                failed = swept.failed.len(),
                "expired leases: jobs queued again or failed"
            );
            for content_hash in &swept.failed {
                events::content_changed(&state, content_hash).await;
            }
        }
        Ok(swept) if swept.retried > 0 => {
            tracing::info!(retried = swept.retried, "expired leases: jobs queued again");
        }
        Ok(_) => {}
        Err(error) => tracing::error!(%error, "sweeping expired leases failed"),
    }
}

/// Runs `pass` every `period`, the first right away, each in its own task,
/// until `stop` turns `true` or its sender is dropped.
async fn every<F, P>(period: Duration, mut stop: watch::Receiver<bool>, name: &'static str, pass: F)
where
    F: Fn() -> P,
    P: Future<Output = ()> + Send + 'static,
{
    let mut ticks = time::interval(period);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = stop.wait_for(|stopping| *stopping) => return,
            _ = ticks.tick() => {}
        }
        if let Err(error) = tokio::spawn(pass()).await {
            tracing::error!(pass = name, %error, "background pass failed; the next one runs as usual");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };

    use super::*;

    const PERIOD: Duration = Duration::from_millis(5);

    #[tokio::test]
    async fn a_panicking_pass_does_not_stop_the_loop() {
        let (stopper, stop) = watch::channel(false);
        let passes = Arc::new(AtomicU32::new(0));
        let counted = Arc::clone(&passes);
        let looping = tokio::spawn(every(PERIOD, stop, "test", move || {
            let counted = Arc::clone(&counted);
            async move {
                assert!(
                    counted.fetch_add(1, Ordering::SeqCst) != 0,
                    "the first pass panics"
                );
            }
        }));
        while passes.load(Ordering::SeqCst) < 3 {
            time::sleep(PERIOD).await;
        }
        stopper.send(true).expect("the loop listens");
        looping.await.expect("the loop ends without panicking");
    }

    #[tokio::test]
    async fn no_pass_starts_once_stopping() {
        let (stopper, stop) = watch::channel(false);
        stopper.send(true).expect("the loop listens");
        let passes = Arc::new(AtomicU32::new(0));
        let counted = Arc::clone(&passes);
        every(PERIOD, stop, "test", move || {
            let counted = Arc::clone(&counted);
            async move {
                counted.fetch_add(1, Ordering::SeqCst);
            }
        })
        .await;
        assert_eq!(
            passes.load(Ordering::SeqCst),
            0,
            "even the first tick is skipped"
        );
    }

    #[tokio::test]
    async fn the_loop_ends_when_its_stop_sender_goes() {
        let (stopper, stop) = watch::channel(false);
        let looping = tokio::spawn(every(PERIOD, stop, "test", || async {}));
        drop(stopper);
        time::timeout(Duration::from_secs(5), looping)
            .await
            .expect("the loop ends")
            .expect("without panicking");
    }
}
