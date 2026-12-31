//! The database: the only module with SQL. One writer connection, so every
//! write transaction (`BEGIN IMMEDIATE`) queues in `api` instead of failing,
//! and a read-only pool for everything else.

use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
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

use tokio::sync::Notify;

use common::id::Id;

use crate::local_disk::{self, LocalDiskError};

mod albums;
mod assets;
mod backup;
mod bulk;
mod job_history;
mod jobs_panel;
mod maintenance;
mod purge;
mod queue;
mod timeline;
mod tokens;
mod users;

pub use albums::{
    Album, AlbumError, Cover, EntriesChange, EntriesOutcome, Membership, NewAlbum, Renamed,
};
pub use assets::{
    AssetDetail, AssetMonths, AssetState, DerivedFile, ExistingAsset, InsertedAsset, JobSource,
    NewAsset, OriginalFile, OwnedAsset, Thumb,
};
pub use backup::{BackupAlbum, BackupAsset, CapturedAt, DeletedUser};
pub use bulk::{BulkAction, BulkOutcome, BulkTarget, Trashed};
pub use job_history::HistoryHour;
pub use jobs_panel::{Failure, JobCounts, JobsPanel, QueuedJob, RunningJob};
pub use maintenance::Checkpoint;
pub use purge::{ExpiredAsset, FreedFiles, MarkedAsset, PurgedAsset};
pub use queue::{
    Claim, ClaimedJob, CodecOutcome, Enqueued, FailedJob, LeasedJob, NewJob, ResultWriter, Retry,
    StoredResult, Swept,
};
pub use timeline::{Month, MonthCount, Position, SortValue, TimelineItem, View, ViewItem};
pub use tokens::{ApiKeyOutcome, NewApiKey, Token};
pub use users::{AdminError, Requester, Revoke, User, UserState};

/// The schema migrations, embedded in the binary.
static MIGRATIONS: Migrator = sqlx::migrate!("./migrations");

/// How long a connection waits for a lock held elsewhere (the recovery
/// subcommand writes from another process) before giving up.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
/// Read connections: more bring no more throughput (design/data-model.md).
const READERS: u32 = 4;
/// Migration snapshots kept in `db/backups/`.
const SNAPSHOTS_KEPT: usize = 3;

/// The database of one instance.
#[derive(Debug, Clone)]
pub struct Repository {
    writer: SqlitePool,
    reader: SqlitePool,
    /// Wakes the claims waiting for a job.
    job_queued: Arc<Notify>,
    /// Wakes the background loop's purge.
    purge_wanted: Arc<Notify>,
    /// `db/backups/`: migration snapshots and the daily copy.
    backups: PathBuf,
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
    #[error("cannot take the snapshot before migrating: {0}")]
    Snapshot(#[from] CopyError),
}

/// Why a copy of the database (`VACUUM INTO`) could not be written.
#[derive(Debug, thiserror::Error)]
pub enum CopyError {
    #[error("cannot write {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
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

        let base = connect_options(&folder.join("kura.sqlite"));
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
        let backups = folder.join("backups");
        migrate(&writer, migrations, &backups).await?;
        let reader = SqlitePoolOptions::new()
            .max_connections(READERS)
            .connect_with(base.read_only(true))
            .await?;
        Ok(Self {
            writer,
            reader,
            job_queued: Arc::default(),
            purge_wanted: Arc::default(),
            backups,
        })
    }

    /// Opens an existing database for `api reset-owner-password`, which runs
    /// while `api` serves: one connection, no migrations, nothing created.
    ///
    /// # Errors
    ///
    /// A missing database, or an SQLite error.
    pub async fn open_for_recovery(data_dir: &Path) -> Result<Self, OpenError> {
        let options = connect_options(&data_dir.join("db/kura.sqlite"))
            .synchronous(SqliteSynchronous::Normal);
        let writer = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        Ok(Self {
            reader: writer.clone(),
            writer,
            job_queued: Arc::default(),
            purge_wanted: Arc::default(),
            backups: data_dir.join("db/backups"),
        })
    }

    /// Starts a write transaction on the one writer connection, taking the
    /// write lock at once (`BEGIN IMMEDIATE`). Only this module runs SQL.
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

    /// Creates the owner, the first account, in one transaction that also
    /// checks that no user exists yet, so two attempts cannot create two owners.
    ///
    /// # Errors
    ///
    /// [`CreateOwnerError::UsersExist`] once any user exists, or an SQLite error.
    pub async fn create_owner(&self, owner: NewUser<'_>) -> Result<(), CreateOwnerError> {
        let mut transaction = self.begin_write().await?;
        let users = sqlx::query_scalar!(r#"SELECT COUNT(*) AS "count!: i64" FROM users"#)
            .fetch_one(&mut *transaction)
            .await?;
        if users > 0 {
            return Err(CreateOwnerError::UsersExist);
        }
        let id = owner.id.as_bytes().as_slice();
        sqlx::query!(
            "INSERT INTO users (id, name, name_key, password_hash, is_owner, created_at)
             VALUES (?, ?, ?, ?, 1, ?)",
            id,
            owner.name,
            owner.name_key,
            owner.password_hash,
            owner.now,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Stores a new session and ends the user's sessions past `keep`, least
    /// recently used first, along with any that have expired; returns the ended
    /// ones. `None`, with nothing stored, when the password it was checked with
    /// is no longer the user's.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn create_session(
        &self,
        session: NewSession<'_>,
    ) -> Result<Option<Vec<Id>>, sqlx::Error> {
        let id = session.id.as_bytes().as_slice();
        let user_id = session.user_id.as_bytes().as_slice();
        let secret_hash = session.secret_hash.as_slice();
        let keep = i64::from(session.keep);
        let mut transaction = self.begin_write().await?;
        if let Some(password_hash) = session.password_hash
            && !tokens::is_current_password(&mut *transaction, session.user_id, password_hash)
                .await?
        {
            return Ok(None);
        }
        sqlx::query!(
            "INSERT INTO tokens (id, user_id, kind, secret_hash, name, created_at, last_used_at, expires_at)
             VALUES (?, ?, 'session', ?, ?, ?, ?, ?)",
            id,
            user_id,
            secret_hash,
            session.name,
            session.now,
            session.now,
            session.expires_at,
        )
        .execute(&mut *transaction)
        .await?;
        let ended = sqlx::query_scalar!(
            r#"DELETE FROM tokens
               WHERE user_id = ?1 AND kind = 'session'
                 AND (expires_at <= ?2 OR id NOT IN (
                     SELECT id FROM tokens
                     WHERE user_id = ?1 AND kind = 'session' AND expires_at > ?2
                     ORDER BY last_used_at DESC, id DESC
                     LIMIT ?3))
               RETURNING id AS "id!: Vec<u8>""#,
            user_id,
            session.now,
            keep,
        )
        .fetch_all(&mut *transaction)
        .await?;
        users::note_use(&mut *transaction, session.user_id, session.now).await?;
        transaction.commit().await?;
        let ended = ended
            .iter()
            .map(|id| id_from(id))
            .collect::<Result<_, _>>()?;
        Ok(Some(ended))
    }

    /// Changes a user's own password and ends their other sessions, and their
    /// other API keys too with `revoke_keys`, in one transaction that checks
    /// again what may have changed since the request was authenticated.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn change_password(
        &self,
        change: PasswordChange<'_>,
    ) -> Result<PasswordChanged, sqlx::Error> {
        let user_id = change.user_id.as_bytes().as_slice();
        let token_id = change.token_id.as_bytes().as_slice();
        let mut transaction = self.begin_write().await?;
        if !assets::is_authorized(
            &mut *transaction,
            change.token_id,
            change.user_id,
            change.now,
        )
        .await?
        {
            return Ok(PasswordChanged::Unauthorized);
        }
        let updated = sqlx::query!(
            "UPDATE users SET password_hash = ? WHERE id = ? AND password_hash = ?",
            change.new_hash,
            user_id,
            change.current_hash,
        )
        .execute(&mut *transaction)
        .await?;
        if updated.rows_affected() == 0 {
            return Ok(PasswordChanged::Stale);
        }
        let ended = sqlx::query_scalar!(
            r#"DELETE FROM tokens
               WHERE user_id = ? AND id <> ? AND (kind = 'session' OR ?)
               RETURNING id AS "id!: Vec<u8>""#,
            user_id,
            token_id,
            change.revoke_keys,
        )
        .fetch_all(&mut *transaction)
        .await?;
        transaction.commit().await?;
        let ended = ended
            .iter()
            .map(|id| id_from(id))
            .collect::<Result<_, _>>()?;
        Ok(PasswordChanged::Done { ended })
    }

    /// Whether the token is still valid and its user still active.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn is_token_valid(
        &self,
        token_id: Id,
        user_id: Id,
        now: i64,
    ) -> Result<bool, sqlx::Error> {
        assets::is_authorized(&self.reader, token_id, user_id, now).await
    }

    /// The token whose secret hashes to `secret_hash`, if it has not expired
    /// and its user is active. Never cached: every request looks it up.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn authenticate(
        &self,
        secret_hash: &[u8; 32],
        now: i64,
    ) -> Result<Option<TokenOwner>, sqlx::Error> {
        let secret_hash = secret_hash.as_slice();
        let row = sqlx::query!(
            r#"SELECT t.id AS "id: Vec<u8>", t.user_id AS "user_id: Vec<u8>", t.kind,
                      t.last_used_at, u.is_owner AS "is_owner: bool"
               FROM tokens t JOIN users u ON u.id = t.user_id
               WHERE t.secret_hash = ? AND (t.expires_at IS NULL OR t.expires_at > ?)
                 AND u.state = 'active'"#,
            secret_hash,
            now,
        )
        .fetch_optional(&self.reader)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(TokenOwner {
            token_id: id_from(&row.id)?,
            user_id: id_from(&row.user_id)?,
            kind: TokenKind::from_stored(&row.kind)?,
            is_owner: row.is_owner,
            last_used_at: row.last_used_at,
        }))
    }

    /// Records a use of a token and of `user_id`, whose token it is; a
    /// session's expiry moves to `expires_at`.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn touch_token(
        &self,
        token_id: Id,
        user_id: Id,
        now: i64,
        expires_at: Option<i64>,
    ) -> Result<(), sqlx::Error> {
        let id = token_id.as_bytes().as_slice();
        let mut transaction = self.begin_write().await?;
        sqlx::query!(
            "UPDATE tokens SET last_used_at = ?, expires_at = COALESCE(?, expires_at) WHERE id = ?",
            now,
            expires_at,
            id,
        )
        .execute(&mut *transaction)
        .await?;
        users::note_use(&mut *transaction, user_id, now).await?;
        transaction.commit().await
    }

    /// Whether any user exists; setup is needed until one does.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn has_users(&self) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM users) AS "exists!: bool""#)
            .fetch_one(&self.reader)
            .await
    }

    /// The user a sign-in names, by the folded name key, whatever its state.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn find_user_for_login(
        &self,
        name_key: &str,
    ) -> Result<Option<LoginUser>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT id AS "id: Vec<u8>", password_hash, state = 'active' AS "active!: bool"
               FROM users WHERE name_key = ?"#,
            name_key,
        )
        .fetch_optional(&self.reader)
        .await?;
        row.map(|row| {
            Ok(LoginUser {
                id: id_from(&row.id)?,
                password_hash: row.password_hash,
                active: row.active,
            })
        })
        .transpose()
    }

    /// The name and password hash of a user, to check their own password.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn credentials(&self, user_id: Id) -> Result<Option<Credentials>, sqlx::Error> {
        let id = user_id.as_bytes().as_slice();
        sqlx::query_as!(
            Credentials,
            "SELECT name, password_hash FROM users WHERE id = ?",
            id
        )
        .fetch_optional(&self.reader)
        .await
    }

    /// Replaces a user's password hash with a rehash of the same password,
    /// unless the password changed meanwhile; returns whether it did.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn replace_password_hash(
        &self,
        user_id: Id,
        old: &str,
        rehash: &str,
    ) -> Result<bool, sqlx::Error> {
        let id = user_id.as_bytes().as_slice();
        let mut transaction = self.begin_write().await?;
        let updated = sqlx::query!(
            "UPDATE users SET password_hash = ? WHERE id = ? AND password_hash = ?",
            rehash,
            id,
            old,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(updated.rows_affected() > 0)
    }

    /// The name and role of a user.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn profile(&self, user_id: Id) -> Result<Option<Profile>, sqlx::Error> {
        let id = user_id.as_bytes().as_slice();
        let row = sqlx::query!(
            r#"SELECT name, is_owner AS "is_owner: bool" FROM users WHERE id = ?"#,
            id,
        )
        .fetch_optional(&self.reader)
        .await?;
        Ok(row.map(|row| Profile {
            name: row.name,
            is_owner: row.is_owner,
        }))
    }

    /// Sets the owner's password and revokes every session and API key of the
    /// owner, in one transaction (`api reset-owner-password`).
    ///
    /// # Errors
    ///
    /// [`ResetOwnerError::NoOwner`] before setup, or an SQLite error.
    pub async fn reset_owner_password(&self, password_hash: &str) -> Result<(), ResetOwnerError> {
        let mut transaction = self.begin_write().await?;
        let owner =
            sqlx::query_scalar!(r#"SELECT id AS "id: Vec<u8>" FROM users WHERE is_owner = 1"#)
                .fetch_optional(&mut *transaction)
                .await?
                .ok_or(ResetOwnerError::NoOwner)?;
        sqlx::query!(
            "UPDATE users SET password_hash = ? WHERE id = ?",
            password_hash,
            owner
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query!("DELETE FROM tokens WHERE user_id = ?", owner)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Closes every connection, so the WAL is checkpointed on a clean stop.
    pub async fn close(&self) {
        self.reader.close().await;
        self.writer.close().await;
    }
}

/// A user to store; the caller has checked the name and hashed the password.
#[derive(Debug, Clone, Copy)]
pub struct NewUser<'a> {
    pub id: Id,
    pub name: &'a str,
    pub name_key: &'a str,
    pub password_hash: &'a str,
    /// Unix milliseconds.
    pub now: i64,
}

/// Why the owner was not created.
#[derive(Debug, thiserror::Error)]
pub enum CreateOwnerError {
    #[error("the instance already has users")]
    UsersExist,
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
}

/// A session to store.
#[derive(Debug, Clone, Copy)]
pub struct NewSession<'a> {
    pub id: Id,
    pub user_id: Id,
    pub secret_hash: &'a [u8; 32],
    /// The device label (`Firefox on Linux`).
    pub name: &'a str,
    /// Unix milliseconds.
    pub now: i64,
    pub expires_at: i64,
    /// Active sessions the user may keep (`sessions_per_user`).
    pub keep: u32,
    /// The stored hash the password was checked against, so a password change
    /// meanwhile leaves no session of the old one; `None` when no password was
    /// checked.
    pub password_hash: Option<&'a str>,
}

/// A user's change of their own password.
#[derive(Debug, Clone, Copy)]
pub struct PasswordChange<'a> {
    pub user_id: Id,
    /// The token that made the request, which stays whatever its kind.
    pub token_id: Id,
    /// The stored hash the current password was checked against.
    pub current_hash: &'a str,
    pub new_hash: &'a str,
    /// Also ends the user's API keys.
    pub revoke_keys: bool,
    /// Unix milliseconds.
    pub now: i64,
}

/// What became of a [`PasswordChange`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasswordChanged {
    /// Changed, ending these tokens.
    Done { ended: Vec<Id> },
    /// The token that made the request is no longer valid.
    Unauthorized,
    /// The current password was changed since it was checked.
    Stale,
}

/// What checking a user's own password needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credentials {
    pub name: String,
    pub password_hash: String,
}

/// What a sign-in needs from the user it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginUser {
    pub id: Id,
    pub password_hash: String,
    /// Only active users may sign in; the others get the same answer.
    pub active: bool,
}

/// A user's name and role, for `GET /api/v1/me`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub is_owner: bool,
}

/// Why the owner's password was not reset.
#[derive(Debug, thiserror::Error)]
pub enum ResetOwnerError {
    #[error("the instance has no owner yet: open the web to set it up")]
    NoOwner,
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
}

/// Sessions and API keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Session,
    ApiKey,
}

impl TokenKind {
    fn from_stored(text: &str) -> Result<Self, sqlx::Error> {
        match text {
            "session" => Ok(Self::Session),
            "api_key" => Ok(Self::ApiKey),
            other => Err(sqlx::Error::Decode(
                format!("unknown token kind {other:?}").into(),
            )),
        }
    }
}

/// A valid token and who it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenOwner {
    pub token_id: Id,
    pub user_id: Id,
    pub kind: TokenKind,
    pub is_owner: bool,
    /// Unix milliseconds.
    pub last_used_at: i64,
}

/// An id stored as a 16-byte blob.
fn id_from(bytes: &[u8]) -> Result<Id, sqlx::Error> {
    <[u8; 16]>::try_from(bytes)
        .map(Id::from_bytes)
        .map_err(|_| sqlx::Error::Decode("an id is not 16 bytes".into()))
}

fn connect_options(file: &Path) -> SqliteConnectOptions {
    SqliteConnectOptions::new()
        .filename(file)
        .busy_timeout(BUSY_TIMEOUT)
        // The container has nowhere to write temporary files.
        .pragma("temp_store", "memory")
        // Deleted content is overwritten as part of the delete; the setting
        // is not stored in the file (design/maintenance.md).
        .pragma("secure_delete", "on")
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
        let name = format!("kura-{version}.sqlite");
        tracing::info!(path = %backups.join(&name).display(), "snapshot before migrating");
        vacuum_into(writer, backups, &name).await?;
        prune_snapshots(backups).await?;
    }
    migrations.run(writer).await?;
    Ok(())
}

/// `VACUUM INTO` a temporary file in `backups`, fsynced and renamed over
/// `name`, so an earlier file of that name is only replaced by a complete
/// copy. A temporary file left by a crash is deleted first, and so is the
/// temporary file of a copy that fails.
async fn vacuum_into(pool: &SqlitePool, backups: &Path, name: &str) -> Result<(), CopyError> {
    tokio::fs::create_dir_all(backups)
        .await
        .map_err(|source| CopyError::Io {
            path: backups.to_owned(),
            source,
        })?;
    let target = backups.join(name);
    remove_temporary_copy(&target).await?;
    let written = copy_and_rename(pool, backups, &target).await;
    if written.is_err() {
        // A failed copy must not hold its disk space until the next one.
        if let Err(error) = remove_temporary_copy(&target).await {
            tracing::warn!(%error, "could not delete the temporary file of a failed DB copy");
        }
    }
    written
}

async fn copy_and_rename(
    pool: &SqlitePool,
    backups: &Path,
    target: &Path,
) -> Result<(), CopyError> {
    let temporary = temporary_copy(target);
    let io_error = |source| CopyError::Io {
        path: temporary.clone(),
        source,
    };
    let temporary_text = temporary.to_str().ok_or_else(|| {
        io_error(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the data folder path is not UTF-8",
        ))
    })?;
    sqlx::query("VACUUM INTO ?")
        .bind(temporary_text.to_owned())
        .execute(pool)
        .await?;
    let file = tokio::fs::File::open(&temporary).await.map_err(io_error)?;
    file.sync_all().await.map_err(io_error)?;
    tokio::fs::rename(&temporary, target)
        .await
        .map_err(io_error)?;
    let folder_error = |source| CopyError::Io {
        path: backups.to_owned(),
        source,
    };
    let folder = tokio::fs::File::open(backups).await.map_err(folder_error)?;
    folder.sync_all().await.map_err(folder_error)
}

/// Where [`vacuum_into`] writes `target` before renaming it.
fn temporary_copy(target: &Path) -> PathBuf {
    let mut name = target.as_os_str().to_owned();
    name.push(".tmp");
    PathBuf::from(name)
}

/// Deletes the temporary file of a copy to `target` and the rollback journal
/// SQLite writes next to it, either left by a crash or a failed copy.
async fn remove_temporary_copy(target: &Path) -> Result<(), CopyError> {
    let temporary = temporary_copy(target);
    let mut journal = temporary.as_os_str().to_owned();
    journal.push("-journal");
    for path in [temporary, PathBuf::from(journal)] {
        if let Err(source) = remove_if_present(&path).await {
            return Err(CopyError::Io { path, source });
        }
    }
    Ok(())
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
        remove_if_present(&path)
            .await
            .map_err(|source| OpenError::Io { path, source })?;
    }
    Ok(())
}

/// Deletes `path`; one already gone is fine.
async fn remove_if_present(path: &Path) -> io::Result<()> {
    match tokio::fs::remove_file(path).await {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use sqlx::{Connection, SqliteConnection};

    use super::{maintenance::VACUUM_STEP_PAGES, *};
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
        assert_eq!(pragma(&repository, "temp_store", "temp_store").await, "2");
        assert_eq!(
            pragma(&repository, "secure_delete", "secure_delete").await,
            "1"
        );
        let (reader_timeout, reader_temp, reader_secure_delete): (i64, i64, i64) = sqlx::query_as(
            "SELECT timeout, temp_store, secure_delete
             FROM pragma_busy_timeout, pragma_temp_store, pragma_secure_delete",
        )
        .fetch_one(&repository.reader)
        .await
        .expect("reader pragmas");
        assert_eq!(reader_timeout, 5000, "every connection waits for locks");
        assert_eq!(reader_temp, 2, "no connection writes temporary files");
        assert_eq!(reader_secure_delete, 1, "every connection zeroes deletes");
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

    /// The database as the migrations before `version` leave it.
    async fn before(data: &Data, version: &str) -> Repository {
        let folder = data.0.join("before");
        std::fs::create_dir_all(&folder).expect("create migrations dir");
        let all = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        for entry in std::fs::read_dir(all).expect("the migrations") {
            let entry = entry.expect("entry");
            if entry.file_name().to_string_lossy().as_ref() < version {
                std::fs::copy(entry.path(), folder.join(entry.file_name())).expect("copy");
            }
        }
        let migrations = Migrator::new(folder).await.expect("read migrations");
        Repository::open_with(&data.0, &migrations)
            .await
            .expect("open before the migration")
    }

    #[tokio::test]
    async fn the_last_use_of_each_user_comes_from_their_tokens() {
        let data = Data::new();
        let repository = before(&data, "0010").await;
        sqlx::raw_sql(
            "INSERT INTO users (id, name, name_key, password_hash, created_at) VALUES
                 (zeroblob(16), 'ana', 'ana', 'x', 1),
                 (randomblob(16), 'bea', 'bea', 'x', 1);
             INSERT INTO tokens
                 (id, user_id, kind, secret_hash, name, created_at, last_used_at, expires_at)
             VALUES
                 (randomblob(16), zeroblob(16), 'session', randomblob(32), 'a', 1, 30, 99),
                 (randomblob(16), zeroblob(16), 'api_key', randomblob(32), 'b', 1, 50, NULL),
                 (randomblob(16), zeroblob(16), 'session', randomblob(32), 'c', 1, 40, 99);",
        )
        .execute(&repository.writer)
        .await
        .expect("insert users and tokens");
        repository.close().await;

        let repository = Repository::open(&data.0).await.expect("migrate");
        let users = repository.users().await.expect("users");
        let last_uses: Vec<(&str, Option<i64>)> = users
            .iter()
            .map(|user| (user.name.as_str(), user.last_used_at))
            .collect();
        assert_eq!(last_uses, [("ana", Some(50)), ("bea", None)]);
    }

    #[tokio::test]
    async fn jobs_that_failed_before_take_the_time_their_last_attempt_was_due() {
        let data = Data::new();
        let repository = before(&data, "0012").await;
        sqlx::raw_sql(
            "INSERT INTO jobs
                 (id, content_hash, stage, priority, state, attempts, queued_at, run_after, error)
             VALUES
                 (randomblob(16), randomblob(32), 'codec', 'bulk', 'failed', 3, 10, 40, 'x'),
                 (randomblob(16), randomblob(32), 'codec', 'bulk', 'queued', 1, 20, 50, 'x');",
        )
        .execute(&repository.writer)
        .await
        .expect("insert jobs");
        repository.close().await;

        let repository = Repository::open(&data.0).await.expect("migrate");
        let failed_at: Vec<Option<i64>> =
            sqlx::query_scalar("SELECT failed_at FROM jobs ORDER BY queued_at")
                .fetch_all(&repository.writer)
                .await
                .expect("read the jobs");
        assert_eq!(failed_at, [Some(40), None]);
    }

    #[tokio::test]
    async fn the_job_history_starts_empty_and_keeps_the_jobs() {
        let data = Data::new();
        let repository = before(&data, "0014").await;
        sqlx::raw_sql(
            "INSERT INTO jobs (id, content_hash, stage, priority, state, attempts, queued_at,
                 run_after, error, failed_at)
             VALUES (randomblob(16), randomblob(32), 'codec', 'bulk', 'failed', 3, 10, 40, 'x', 50);",
        )
        .execute(&repository.writer)
        .await
        .expect("insert a job");
        repository.close().await;

        let repository = Repository::open(&data.0).await.expect("migrate");
        let ended = "SELECT COUNT(*) FROM job_history";
        assert_eq!(scalar(&repository, ended).await, 0);
        assert_eq!(scalar(&repository, "SELECT COUNT(*) FROM jobs").await, 1);
    }

    /// A database with `rows` rows of 4,000 random bytes in table `t1`, each
    /// about a page.
    async fn filled(data: &Data, rows: u32) -> Repository {
        let repository = Repository::open_with(&data.0, &migrations(data, 1).await)
            .await
            .expect("open");
        let mut transaction = repository.begin_write().await.expect("begin");
        sqlx::query("ALTER TABLE t1 ADD COLUMN bytes BLOB")
            .execute(&mut *transaction)
            .await
            .expect("add a column");
        sqlx::query(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?)
             INSERT INTO t1 (id, bytes) SELECT i, randomblob(4000) FROM n",
        )
        .bind(rows)
        .execute(&mut *transaction)
        .await
        .expect("fill");
        transaction.commit().await.expect("commit");
        repository
    }

    async fn scalar(repository: &Repository, query: &'static str) -> i64 {
        sqlx::query_scalar(query)
            .fetch_one(&repository.writer)
            .await
            .expect(query)
    }

    #[tokio::test]
    async fn the_checkpoint_empties_the_wal() {
        let data = Data::new();
        let repository = filled(&data, 10).await;
        let wal = data.0.join("db/kura.sqlite-wal");
        assert!(std::fs::metadata(&wal).expect("wal").len() > 0);
        assert_eq!(
            repository.checkpoint().await.expect("checkpoint"),
            Checkpoint::Done
        );
        assert_eq!(std::fs::metadata(&wal).expect("wal").len(), 0);
    }

    #[tokio::test]
    async fn a_checkpoint_blocked_by_a_reader_says_so() {
        let data = Data::new();
        let repository = filled(&data, 10).await;
        let mut reader = repository.reader.acquire().await.expect("reader");
        sqlx::query("BEGIN")
            .execute(&mut *reader)
            .await
            .expect("begin");
        let _: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t1")
            .fetch_one(&mut *reader)
            .await
            .expect("read a snapshot");
        let mut transaction = repository.begin_write().await.expect("begin");
        sqlx::query("DELETE FROM t1")
            .execute(&mut *transaction)
            .await
            .expect("write past the snapshot");
        transaction.commit().await.expect("commit");
        sqlx::query("PRAGMA busy_timeout = 50")
            .execute(&repository.writer)
            .await
            .expect("shorten the busy timeout");
        assert_eq!(
            repository.checkpoint().await.expect("checkpoint"),
            Checkpoint::Blocked
        );
        sqlx::query("COMMIT")
            .execute(&mut *reader)
            .await
            .expect("end the read");
        assert_eq!(
            repository.checkpoint().await.expect("checkpoint"),
            Checkpoint::Done,
            "the next pass finishes it"
        );
        let wal = data.0.join("db/kura.sqlite-wal");
        assert_eq!(std::fs::metadata(&wal).expect("wal").len(), 0);
    }

    #[tokio::test]
    async fn vacuum_steps_give_back_the_free_pages_a_bounded_number_at_a_time() {
        let data = Data::new();
        let repository = filled(&data, VACUUM_STEP_PAGES * 2).await;
        let before = scalar(&repository, "PRAGMA page_count").await;
        sqlx::query("DELETE FROM t1")
            .execute(&repository.writer)
            .await
            .expect("delete");
        let free = scalar(&repository, "PRAGMA freelist_count").await;
        assert!(free > i64::from(VACUUM_STEP_PAGES) * 2, "{free} free pages");
        let step = i64::from(VACUUM_STEP_PAGES);
        assert_eq!(
            repository.vacuum_step().await.expect("a step"),
            free - step,
            "one step's pages"
        );
        let mut steps = 1;
        while repository.vacuum_step().await.expect("a step") > 0 {
            steps += 1;
        }
        assert_eq!(
            steps + 1,
            (free + step - 1) / step,
            "the rest in later steps"
        );
        assert!(scalar(&repository, "PRAGMA page_count").await < before / 10);
        repository.optimize().await.expect("optimize");
    }

    #[tokio::test]
    async fn the_daily_copy_replaces_the_previous_one_whole() {
        let data = Data::new();
        let repository = filled(&data, 10).await;
        let backups = data.0.join("db/backups");
        std::fs::create_dir_all(&backups).expect("backups");
        std::fs::write(backups.join("kura-latest.sqlite"), b"previous").expect("previous");
        std::fs::write(backups.join("kura-latest.sqlite.tmp"), b"crash").expect("leftover");
        std::fs::write(backups.join("kura-latest.sqlite.tmp-journal"), b"crash").expect("journal");
        let size = repository.prepare_daily_copy().await.expect("prepare");
        assert_eq!(
            data.backups(),
            ["kura-latest.sqlite"],
            "a leftover and its journal are deleted first"
        );
        assert!(size >= 10 * 4000, "{size} bytes");
        let path = repository.write_daily_copy().await.expect("copy");
        assert_eq!(path, backups.join("kura-latest.sqlite"));
        assert_eq!(data.backups(), ["kura-latest.sqlite"]);
        let options = SqliteConnectOptions::new().filename(&path).read_only(true);
        let mut copy = SqliteConnection::connect_with(&options)
            .await
            .expect("open the copy");
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t1")
            .fetch_one(&mut copy)
            .await
            .expect("count");
        assert_eq!(rows, 10, "a whole copy");
    }

    #[tokio::test]
    async fn the_daily_copy_goes_on_while_a_write_holds_the_writer() {
        let data = Data::new();
        let repository = filled(&data, 10).await;
        let mut transaction = repository.begin_write().await.expect("begin");
        sqlx::query("DELETE FROM t1")
            .execute(&mut *transaction)
            .await
            .expect("an uncommitted write");
        let path = tokio::time::timeout(Duration::from_secs(2), repository.write_daily_copy())
            .await
            .expect("not waiting for the writer")
            .expect("copy");
        transaction.commit().await.expect("commit");
        let options = SqliteConnectOptions::new().filename(&path).read_only(true);
        let mut copy = SqliteConnection::connect_with(&options)
            .await
            .expect("open the copy");
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t1")
            .fetch_one(&mut copy)
            .await
            .expect("count");
        assert_eq!(rows, 10, "the snapshot before the write");
    }
}
