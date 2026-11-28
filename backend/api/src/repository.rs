//! The database: the only module with SQL. One writer connection, so every
//! write transaction (`BEGIN IMMEDIATE`) queues in `api` instead of failing,
//! and a read-only pool for everything else.

use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use sqlx::{
    Sqlite, SqlitePool, Transaction,
    migrate::{MigrateError, Migrator},
    sqlite::{
        SqliteAutoVacuum, SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions,
        SqliteSynchronous,
    },
};

use crate::local_disk::{self, LocalDiskError};

/// The schema migrations, embedded in the binary.
static MIGRATIONS: Migrator = sqlx::migrate!("./migrations");

/// How long a connection waits for a lock held elsewhere (the recovery
/// subcommand writes from another process) before giving up.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
/// Read connections; provisional until measured on the reference hardware.
const READERS: u32 = 8;
/// Migration snapshots kept in `db/backups/`.
const SNAPSHOTS_KEPT: usize = 3;

/// The database of one instance.
#[derive(Debug, Clone)]
pub struct Repository {
    writer: SqlitePool,
    reader: SqlitePool,
}

/// Why the database could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error(transparent)]
    LocalDisk(#[from] LocalDiskError),
    #[error("cannot prepare {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cannot open the database: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("cannot migrate the database: {0}")]
    Migrate(#[from] MigrateError),
}

impl Repository {
    /// Opens `<data_dir>/db/kura.sqlite`, creating it when missing, and brings
    /// it to the binary's schema.
    ///
    /// # Errors
    ///
    /// A network filesystem, an I/O or SQLite error, or a migration failure,
    /// including a database from a newer release (downgrades are not supported).
    pub async fn open(data_dir: &Path) -> Result<Self, OpenError> {
        Self::open_with(data_dir, &MIGRATIONS).await
    }

    /// [`Repository::open`] with the given migrations.
    async fn open_with(data_dir: &Path, migrations: &Migrator) -> Result<Self, OpenError> {
        let folder = data_dir.join("db");
        create_folder(&folder).await?;
        local_disk::check(&folder)?;

        let base = SqliteConnectOptions::new()
            .filename(folder.join("kura.sqlite"))
            .busy_timeout(BUSY_TIMEOUT);
        // Incremental auto-vacuum only takes effect when set before the first
        // table exists; on an existing database the pragma changes nothing.
        let writer = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                base.clone()
                    .create_if_missing(true)
                    .auto_vacuum(SqliteAutoVacuum::Incremental)
                    .journal_mode(SqliteJournalMode::Wal)
                    .synchronous(SqliteSynchronous::Normal),
            )
            .await?;
        migrate(&writer, migrations, &folder.join("backups")).await?;
        let reader = SqlitePoolOptions::new()
            .max_connections(READERS)
            .connect_with(base.read_only(true))
            .await?;
        Ok(Self { writer, reader })
    }

    /// Starts a write transaction on the one writer connection, taking the
    /// write lock at once (`BEGIN IMMEDIATE`). Only this module runs SQL.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the write methods arrive with the first tables")
    )]
    async fn begin_write(&self) -> Result<Transaction<'static, Sqlite>, sqlx::Error> {
        self.writer.begin_with("BEGIN IMMEDIATE").await
    }

    /// Whether the database answers a read.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn ping(&self) -> Result<(), sqlx::Error> {
        sqlx::query_scalar!(r#"SELECT 1 AS "one!: i64""#)
            .fetch_one(&self.reader)
            .await
            .map(|_| ())
    }

    /// Closes every connection, so the WAL is checkpointed on a clean stop.
    pub async fn close(&self) {
        self.reader.close().await;
        self.writer.close().await;
    }
}

async fn create_folder(path: &Path) -> Result<(), OpenError> {
    tokio::fs::create_dir_all(path)
        .await
        .map_err(|source| OpenError::Io {
            path: path.to_owned(),
            source,
        })
}

/// Runs the pending migrations, first taking a snapshot of a database that
/// already has a schema: `VACUUM INTO db/backups/kura-<schema version>.sqlite`,
/// a consistent copy even in WAL mode. The last three snapshots are kept. A
/// database left dirty by a failed migration is not snapshotted: the migrator
/// refuses it and the earlier snapshot stays.
async fn migrate(
    writer: &SqlitePool,
    migrations: &Migrator,
    backups: &Path,
) -> Result<(), OpenError> {
    let applied = applied_migrations(writer).await?;
    let clean = applied.iter().all(|&(_, success)| success);
    let current = applied.iter().map(|&(version, _)| version).max();
    let pending = migrations.iter().any(|migration| {
        !migration.migration_type.is_down_migration()
            && !applied
                .iter()
                .any(|&(version, _)| version == migration.version)
    });
    if let (Some(version), true, true) = (current, pending, clean) {
        snapshot(writer, backups, version).await?;
        prune_snapshots(backups).await?;
    }
    migrations.run(writer).await?;
    Ok(())
}

/// `VACUUM INTO` a temporary file, fsynced and renamed over
/// `kura-<version>.sqlite`, so an earlier snapshot of that version is only
/// replaced by a complete one.
async fn snapshot(writer: &SqlitePool, backups: &Path, version: i64) -> Result<(), OpenError> {
    create_folder(backups).await?;
    let target = backups.join(format!("kura-{version}.sqlite"));
    let temporary = backups.join(format!("kura-{version}.sqlite.tmp"));
    remove_if_present(&temporary).await?;
    let io_error = |source| OpenError::Io {
        path: temporary.clone(),
        source,
    };
    let temporary_text = temporary.to_str().ok_or_else(|| {
        io_error(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the data folder path is not UTF-8",
        ))
    })?;
    tracing::info!(path = %target.display(), "snapshot before migrating");
    sqlx::query("VACUUM INTO ?")
        .bind(temporary_text.to_owned())
        .execute(writer)
        .await?;
    let file = tokio::fs::File::open(&temporary).await.map_err(io_error)?;
    file.sync_all().await.map_err(io_error)?;
    tokio::fs::rename(&temporary, &target)
        .await
        .map_err(io_error)?;
    let folder = tokio::fs::File::open(backups).await.map_err(io_error)?;
    folder.sync_all().await.map_err(io_error)
}

/// Every recorded migration with whether it succeeded; none on a new database.
async fn applied_migrations(writer: &SqlitePool) -> Result<Vec<(i64, bool)>, sqlx::Error> {
    let has_table: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations')",
    )
    .fetch_one(writer)
    .await?;
    if !has_table {
        return Ok(Vec::new());
    }
    sqlx::query_as("SELECT version, success FROM _sqlx_migrations")
        .fetch_all(writer)
        .await
}

/// Deletes all but the newest [`SNAPSHOTS_KEPT`] migration snapshots
/// (`kura-<version>.sqlite`); the daily copy `kura-latest.sqlite` is not one.
async fn prune_snapshots(backups: &Path) -> Result<(), OpenError> {
    let io_error = |source| OpenError::Io {
        path: backups.to_owned(),
        source,
    };
    let mut snapshots = Vec::new();
    let mut entries = tokio::fs::read_dir(backups).await.map_err(io_error)?;
    while let Some(entry) = entries.next_entry().await.map_err(io_error)? {
        let name = entry.file_name();
        let version = name
            .to_str()
            .and_then(|name| name.strip_prefix("kura-")?.strip_suffix(".sqlite"))
            .and_then(|version| version.parse::<i64>().ok());
        if let Some(version) = version {
            snapshots.push((version, entry.path()));
        }
    }
    snapshots.sort_unstable_by_key(|(version, _)| std::cmp::Reverse(*version));
    for (_, path) in snapshots.into_iter().skip(SNAPSHOTS_KEPT) {
        remove_if_present(&path).await?;
    }
    Ok(())
}

async fn remove_if_present(path: &Path) -> Result<(), OpenError> {
    match tokio::fs::remove_file(path).await {
        Err(source) if source.kind() != io::ErrorKind::NotFound => Err(OpenError::Io {
            path: path.to_owned(),
            source,
        }),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use sqlx::{Connection, SqliteConnection};

    use super::*;
    use common::id::Id;

    /// A temporary data folder, removed on drop.
    struct Data(PathBuf);

    impl Data {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("kura-db-test-{}", Id::generate()));
            std::fs::create_dir_all(&path).expect("create data dir");
            Self(path)
        }

        fn backups(&self) -> Vec<String> {
            let Ok(dir) = std::fs::read_dir(self.0.join("db/backups")) else {
                return Vec::new();
            };
            let mut names: Vec<String> = dir
                .map(|entry| {
                    entry
                        .expect("entry")
                        .file_name()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for Data {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Migrations `1..=last`, each creating table `t<n>`, in their own folder.
    async fn migrations(data: &Data, last: i64) -> Migrator {
        let folder = data.0.join(format!("migrations-{last}"));
        std::fs::create_dir_all(&folder).expect("create migrations dir");
        for version in 1..=last {
            std::fs::write(
                folder.join(format!("{version}_t{version}.sql")),
                format!("CREATE TABLE t{version} (id INTEGER PRIMARY KEY);"),
            )
            .expect("write migration");
        }
        Migrator::new(folder).await.expect("read migrations")
    }

    /// A pragma's value as text; `column` is its result column's name.
    async fn pragma(repository: &Repository, name: &str, column: &str) -> String {
        let query = format!("SELECT CAST({column} AS TEXT) FROM pragma_{name}");
        sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .fetch_one(&repository.writer)
            .await
            .expect("pragma")
    }

    #[tokio::test]
    async fn a_new_database_has_the_required_settings() {
        let data = Data::new();
        let repository = Repository::open_with(&data.0, &migrations(&data, 1).await)
            .await
            .expect("open");
        assert!(data.0.join("db/kura.sqlite").exists());
        assert_eq!(
            pragma(&repository, "journal_mode", "journal_mode").await,
            "wal"
        );
        assert_eq!(
            pragma(&repository, "auto_vacuum", "auto_vacuum").await,
            "2",
            "incremental"
        );
        assert_eq!(
            pragma(&repository, "synchronous", "synchronous").await,
            "1",
            "normal"
        );
        assert_eq!(pragma(&repository, "busy_timeout", "timeout").await, "5000");
        let reader_timeout: String =
            sqlx::query_scalar("SELECT CAST(timeout AS TEXT) FROM pragma_busy_timeout")
                .fetch_one(&repository.reader)
                .await
                .expect("reader pragma");
        assert_eq!(reader_timeout, "5000", "every connection waits for locks");
        repository.ping().await.expect("ping");
        assert!(
            data.backups().is_empty(),
            "no snapshot of an empty database"
        );
    }

    #[tokio::test]
    async fn reads_go_through_a_read_only_pool() {
        let data = Data::new();
        let repository = Repository::open_with(&data.0, &migrations(&data, 1).await)
            .await
            .expect("open");
        let write = sqlx::query("INSERT INTO t1 (id) VALUES (1)")
            .execute(&repository.reader)
            .await;
        assert!(write.is_err(), "the read pool cannot write");
        let mut transaction = repository.begin_write().await.expect("begin");
        sqlx::query("INSERT INTO t1 (id) VALUES (1)")
            .execute(&mut *transaction)
            .await
            .expect("insert");
        transaction.commit().await.expect("commit");
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t1")
            .fetch_one(&repository.reader)
            .await
            .expect("count");
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn a_write_transaction_takes_the_lock_at_once() {
        let data = Data::new();
        let repository = Repository::open_with(&data.0, &migrations(&data, 1).await)
            .await
            .expect("open");
        let transaction = repository.begin_write().await.expect("begin");
        let options = SqliteConnectOptions::new()
            .filename(data.0.join("db/kura.sqlite"))
            .busy_timeout(Duration::ZERO);
        let mut other = SqliteConnection::connect_with(&options)
            .await
            .expect("connect");
        let competing = sqlx::query("BEGIN IMMEDIATE").execute(&mut other).await;
        assert!(competing.is_err(), "another writer must wait for the lock");
        drop(transaction);
    }

    #[tokio::test]
    async fn migrating_takes_a_snapshot_and_keeps_the_last_three() {
        let data = Data::new();
        Repository::open_with(&data.0, &migrations(&data, 1).await)
            .await
            .expect("open at 1")
            .close()
            .await;
        for last in 2..=5 {
            Repository::open_with(&data.0, &migrations(&data, last).await)
                .await
                .expect("migrate")
                .close()
                .await;
        }
        assert_eq!(
            data.backups(),
            ["kura-2.sqlite", "kura-3.sqlite", "kura-4.sqlite"],
            "a snapshot per migration from the previous version, three kept"
        );
        let snapshot =
            SqliteConnectOptions::new().filename(data.0.join("db/backups/kura-4.sqlite"));
        let mut snapshot = SqliteConnection::connect_with(&snapshot)
            .await
            .expect("open snapshot");
        let tables: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name LIKE 't%'",
        )
        .fetch_one(&mut snapshot)
        .await
        .expect("count tables");
        assert_eq!(
            tables, 4,
            "the snapshot holds the schema before migration 5"
        );
    }

    #[tokio::test]
    async fn a_retried_migration_replaces_its_snapshot_whole() {
        let data = Data::new();
        Repository::open_with(&data.0, &migrations(&data, 1).await)
            .await
            .expect("open at 1")
            .close()
            .await;
        std::fs::create_dir_all(data.0.join("db/backups")).expect("backups");
        std::fs::write(data.0.join("db/backups/kura-1.sqlite"), b"stale").expect("stale");
        std::fs::write(data.0.join("db/backups/kura-1.sqlite.tmp"), b"partial").expect("tmp");
        Repository::open_with(&data.0, &migrations(&data, 2).await)
            .await
            .expect("migrate")
            .close()
            .await;
        assert_eq!(data.backups(), ["kura-1.sqlite"]);
        let snapshot = std::fs::read(data.0.join("db/backups/kura-1.sqlite")).expect("read");
        assert!(
            snapshot.starts_with(b"SQLite format 3"),
            "a real database, not the stale file"
        );
    }

    #[tokio::test]
    async fn a_dirty_database_keeps_its_earlier_snapshot() {
        let data = Data::new();
        Repository::open_with(&data.0, &migrations(&data, 1).await)
            .await
            .expect("open at 1")
            .close()
            .await;
        let options = SqliteConnectOptions::new().filename(data.0.join("db/kura.sqlite"));
        let mut connection = SqliteConnection::connect_with(&options)
            .await
            .expect("connect");
        sqlx::query("UPDATE _sqlx_migrations SET success = 0")
            .execute(&mut connection)
            .await
            .expect("mark dirty");
        connection.close().await.expect("close");
        std::fs::create_dir_all(data.0.join("db/backups")).expect("backups");
        std::fs::write(data.0.join("db/backups/kura-1.sqlite"), b"earlier").expect("earlier");
        let result = Repository::open_with(&data.0, &migrations(&data, 2).await).await;
        assert!(matches!(result, Err(OpenError::Migrate(_))), "{result:?}");
        let kept = std::fs::read(data.0.join("db/backups/kura-1.sqlite")).expect("read");
        assert_eq!(kept, b"earlier");
    }

    #[tokio::test]
    async fn the_daily_copy_is_never_pruned() {
        let data = Data::new();
        Repository::open_with(&data.0, &migrations(&data, 1).await)
            .await
            .expect("open")
            .close()
            .await;
        std::fs::create_dir_all(data.0.join("db/backups")).expect("backups");
        std::fs::write(data.0.join("db/backups/kura-latest.sqlite"), b"copy").expect("latest");
        for last in 2..=6 {
            Repository::open_with(&data.0, &migrations(&data, last).await)
                .await
                .expect("migrate")
                .close()
                .await;
        }
        assert!(data.backups().contains(&"kura-latest.sqlite".to_owned()));
    }

    #[tokio::test]
    async fn an_already_migrated_database_takes_no_snapshot() {
        let data = Data::new();
        let migrator = migrations(&data, 2).await;
        for _ in 0..2 {
            Repository::open_with(&data.0, &migrator)
                .await
                .expect("open")
                .close()
                .await;
        }
        assert_eq!(data.backups(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_database_from_a_newer_release_is_refused() {
        let data = Data::new();
        Repository::open_with(&data.0, &migrations(&data, 3).await)
            .await
            .expect("open at 3")
            .close()
            .await;
        let older = Repository::open_with(&data.0, &migrations(&data, 2).await).await;
        assert!(matches!(older, Err(OpenError::Migrate(_))), "{older:?}");
    }
}
