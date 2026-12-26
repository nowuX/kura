//! `api`'s background loop (design/pipeline.md): periodic passes over the
//! database. Each pass runs in its own task, so a panic is logged and the next
//! pass runs normally; no pass starts once the instance is stopping.

use std::{future::Future, time::Duration};

use tokio::{
    sync::watch,
    time::{self, MissedTickBehavior},
};

use common::{
    id::Id,
    storage::{Key, Store},
};

use crate::{
    accounts::auth::now_ms,
    app::AppState,
    backup::{self, BackupError},
    events::{self, Change},
    repository::{Checkpoint, DeletedUser, ExpiredAsset},
};

/// How often expired leases are swept, a fraction of the lease length so a
/// crashed worker's jobs come back soon after their lease ends.
const SWEEP_EVERY: Duration = Duration::from_secs(10);
/// Assets marked for purge deleted per batch, each batch one write
/// transaction: on the reference hardware a batch holds the writer about
/// 13 ms, and about 90 ms when it runs the WAL auto-checkpoint
/// (design/deletion.md).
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

/// The daily pass (design/maintenance.md): purges the trash past its
/// retention, trims the job history, then checkpoints, vacuums and optimizes
/// the database and writes the daily copy. A step that fails is logged and
/// tried again on the next pass; the steps after it still run.
pub async fn daily(state: AppState) {
    let stop = state.stopping();
    purge_expired_trash(&state).await;
    purge(state.clone()).await;
    if *stop.borrow() {
        return;
    }
    if let Err(error) = state.repository().trim_job_history(now_ms()).await {
        tracing::error!(%error, "trimming the job history failed; tried again on the next pass");
    }
    tidy_database(&state).await;
    if *stop.borrow() {
        return;
    }
    write_daily_copy(&state).await;
}

/// Marks for purge every trashed asset past the trash retention, of every
/// user but those being deleted; an asset can stay up to a day past it.
async fn purge_expired_trash(state: &AppState) {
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

/// The checkpoint, the incremental vacuum steps until no free page is left
/// (or the instance is stopping), and `PRAGMA optimize`.
async fn tidy_database(state: &AppState) {
    let repository = state.repository();
    match repository.checkpoint().await {
        Ok(Checkpoint::Done) => {}
        Ok(Checkpoint::Blocked) => {
            tracing::warn!(
                "daily checkpoint blocked by open readers; tried again on the next pass"
            );
        }
        Err(error) => {
            tracing::error!(%error, "daily checkpoint failed; tried again on the next pass");
        }
    }
    let stop = state.stopping();
    let mut free_pages = None;
    while !*stop.borrow() {
        match repository.vacuum_step().await {
            // A database without incremental auto-vacuum frees nothing.
            Ok(left) if left == 0 || free_pages.is_some_and(|before| left >= before) => break,
            Ok(left) => free_pages = Some(left),
            Err(error) => {
                tracing::error!(%error, "an incremental vacuum step failed; tried again on the next pass");
                break;
            }
        }
    }
    if *stop.borrow() {
        return;
    }
    if let Err(error) = repository.optimize().await {
        tracing::error!(%error, "PRAGMA optimize failed; tried again on the next pass");
    }
}

/// Writes `db/backups/kura-latest.sqlite`, unless it would leave less than
/// `min_free_space` free on the data disk; the previous copy stays then.
async fn write_daily_copy(state: &AppState) {
    let repository = state.repository();
    let size = match repository.prepare_daily_copy().await {
        Ok(size) => size,
        Err(error) => {
            tracing::error!(%error, "the daily DB copy failed; tried again on the next pass");
            return;
        }
    };
    let measure = {
        let state = state.clone();
        tokio::task::spawn_blocking(move || state.store().free_space())
    };
    let free_space = match measure.await {
        Ok(Ok(free_space)) => free_space,
        Ok(Err(error)) => {
            tracing::error!(%error, "the daily DB copy failed: no free space reading; tried again on the next pass");
            return;
        }
        Err(error) => {
            tracing::error!(%error, "the daily DB copy failed; tried again on the next pass");
            return;
        }
    };
    let min_free_space = state.upload_limits().min_free_space;
    if free_space
        .checked_sub(size)
        .is_none_or(|left| left < min_free_space)
    {
        tracing::warn!(
            free_space,
            size,
            min_free_space,
            "daily DB copy skipped: it would leave less than min_free_space; the previous copy stays"
        );
        return;
    }
    match repository.write_daily_copy().await {
        Ok(path) => tracing::info!(path = %path.display(), size, "daily DB copy written"),
        Err(error) => {
            tracing::error!(%error, "the daily DB copy failed; the previous copy stays");
        }
    }
}

/// Purges what is marked and the users being deleted: on start, so a restart
/// resumes, then whenever there is more, and every [`PURGE_RETRY_EVERY`].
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
            () = state.repository().purge_wanted() => {}
            () = time::sleep(PURGE_RETRY_EVERY) => {}
        }
    }
}

/// Deletes the assets marked for purge, those of the users being deleted
/// included once their backup is complete, and then each of those users once
/// nothing of theirs is left; one with anything left, or without the backup
/// asked for, waits for the next pass.
pub async fn purge(state: AppState) {
    let _one_at_a_time = state.purging().await;
    let deleting = match state.repository().users_being_deleted().await {
        Ok(users) => users,
        Err(error) => {
            tracing::error!(%error, "reading the users being deleted failed; tried again later");
            Vec::new()
        }
    };
    let mut ready = Vec::with_capacity(deleting.len());
    for user in &deleting {
        if back_up_and_mark(&state, user).await {
            ready.push(user.id);
        }
    }
    purge_marked(&state).await;
    for user_id in ready {
        if !state.is_ready() {
            return;
        }
        match state.repository().finish_deleting_user(user_id).await {
            Ok(true) => tracing::info!(%user_id, "user deleted, with everything of theirs"),
            Ok(false) => {}
            Err(error) => {
                tracing::error!(%user_id, %error, "deleting a user failed; tried again later");
            }
        }
    }
}

/// Writes the backup of a user being deleted, if one was asked for, and only
/// then marks their assets for purge, which takes them out of their albums.
/// Returns whether both are done.
async fn back_up_and_mark(state: &AppState, user: &DeletedUser) -> bool {
    let user_id = user.id;
    if let Some(folder) = &user.backup {
        match backup::write(state, user, folder).await {
            Ok(()) => {}
            Err(BackupError::Stopping) => return false,
            Err(error) => {
                let folder = folder.as_str();
                tracing::error!(%user_id, folder, %error, "the backup of a user failed; nothing of theirs is deleted, tried again later");
                return false;
            }
        }
    }
    match state.repository().mark_deleted_users_assets(user_id).await {
        Ok(marked) => {
            if marked > 0 {
                tracing::info!(%user_id, marked, "deleting a user: marked their assets for purge");
            }
            true
        }
        Err(error) => {
            tracing::error!(%user_id, %error, "marking a user's assets failed; tried again later");
            false
        }
    }
}

/// Deletes the assets marked for purge, batch after batch, trying each once:
/// one whose original cannot be deleted waits for the next pass without
/// holding back those after it. Ends when every marked asset was tried, a
/// batch fails or the instance is stopping.
async fn purge_marked(state: &AppState) {
    let stop = state.stopping();
    let mut after = None;
    loop {
        match purge_batch(state, after).await {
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
    delete_derived(store, &freed.derived).await;
    drop(freed);
    Ok(Batch {
        last,
        deleted: gone.len(),
        full,
    })
}

/// Deletes derived files no content references, while the caller holds the
/// writer connection that found them so.
pub(crate) async fn delete_derived(store: &Store, keys: &[Key]) {
    for key in keys {
        if let Err(error) = store.delete(key).await {
            tracing::warn!(key = key.as_str(), %error, "could not delete a derived file no content uses");
        }
    }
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
