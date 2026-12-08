//! The daily pass's work on the database file (design/maintenance.md): the
//! checkpoint, the incremental vacuum steps, `PRAGMA optimize` and the daily
//! copy, none of which pauses writes for long.

use std::path::PathBuf;

use super::{CopyError, Repository, remove_temporary_copy, vacuum_into};

/// Free pages given back to the filesystem per incremental-vacuum step, each
/// step one write transaction (design/maintenance.md): on the reference
/// hardware a step takes about 10 ms, and about every second one runs the
/// WAL auto-checkpoint, about 100 ms.
pub(super) const VACUUM_STEP_PAGES: u32 = 512;

/// The daily copy's name in `db/backups/`.
const DAILY_COPY: &str = "kura-latest.sqlite";

/// What a checkpoint did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checkpoint {
    /// The WAL is copied into the DB file and emptied.
    Done,
    /// Readers kept it from finishing.
    Blocked,
}

impl Repository {
    /// `wal_checkpoint(TRUNCATE)`, so earlier page versions leave the WAL.
    /// It waits for open readers up to the busy timeout.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn checkpoint(&self) -> Result<Checkpoint, sqlx::Error> {
        let (busy, _, _): (i64, i64, i64) = sqlx::query_as("PRAGMA wal_checkpoint(TRUNCATE)")
            .fetch_one(&self.writer)
            .await?;
        Ok(if busy == 0 {
            Checkpoint::Done
        } else {
            Checkpoint::Blocked
        })
    }

    /// Gives up to [`VACUUM_STEP_PAGES`] free pages back to the filesystem in
    /// one write transaction, and returns the free pages left.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn vacuum_step(&self) -> Result<i64, sqlx::Error> {
        let mut transaction = self.begin_write().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA incremental_vacuum({VACUUM_STEP_PAGES})"
        )))
        .execute(&mut *transaction)
        .await?;
        let left: i64 = sqlx::query_scalar("PRAGMA freelist_count")
            .fetch_one(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(left)
    }

    /// `PRAGMA optimize`: refreshes the query planner's statistics where they
    /// are stale, with SQLite's bounded analysis. Every table is looked at
    /// (`0x10000`), not only those this connection queried: reads go through
    /// the other pool.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn optimize(&self) -> Result<(), sqlx::Error> {
        sqlx::query("PRAGMA optimize(0x1fffe)")
            .execute(&self.writer)
            .await
            .map(|_| ())
    }

    /// Deletes a temporary daily copy left by a crash, with its journal, and
    /// returns how many bytes a new copy takes: the pages in use.
    ///
    /// # Errors
    ///
    /// An I/O error deleting it, or an SQLite error.
    pub async fn prepare_daily_copy(&self) -> Result<u64, CopyError> {
        remove_temporary_copy(&self.daily_copy()).await?;
        let size: i64 = sqlx::query_scalar(
            "SELECT (page_count - freelist_count) * page_size
             FROM pragma_page_count, pragma_freelist_count, pragma_page_size",
        )
        .fetch_one(&self.reader)
        .await?;
        Ok(u64::try_from(size).unwrap_or(0))
    }

    /// Writes `db/backups/kura-latest.sqlite`: `VACUUM INTO` a temporary file
    /// on a read connection, so writes go on meanwhile, fsynced and renamed
    /// over the previous copy.
    ///
    /// # Errors
    ///
    /// An I/O or SQLite error; the previous copy stays.
    pub async fn write_daily_copy(&self) -> Result<PathBuf, CopyError> {
        vacuum_into(&self.reader, &self.backups, DAILY_COPY).await?;
        Ok(self.daily_copy())
    }

    fn daily_copy(&self) -> PathBuf {
        self.backups.join(DAILY_COPY)
    }
}
