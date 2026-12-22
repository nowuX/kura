//! The users of the instance, for the owner's administration
//! (design/api.md#admin): the list, creating, disabling, enabling and deleting
//! one, resetting their password, and their last use.

use common::{id::Id, storage::Key};
use sqlx::SqliteConnection;

use super::{NewUser, Repository, assets::is_authorized, id_from, tokens::is_current_password};

/// A user, as the owner sees it. Nothing of their library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub id: Id,
    pub name: String,
    /// The name folded for comparison, which sign-ins are counted by.
    pub name_key: String,
    pub is_owner: bool,
    pub state: UserState,
    /// Unix milliseconds, precise to the hour; `None` before the first sign-in.
    pub last_used_at: Option<i64>,
}

/// Whether a user can sign in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserState {
    Active,
    Disabled,
    /// Being deleted in the background.
    Deleting,
}

impl UserState {
    fn from_stored(text: &str) -> Result<Self, sqlx::Error> {
        match text {
            "active" => Ok(Self::Active),
            "disabled" => Ok(Self::Disabled),
            "deleting" => Ok(Self::Deleting),
            other => Err(sqlx::Error::Decode(
                format!("unknown user state {other:?}").into(),
            )),
        }
    }
}

/// Who asked for a re-authenticated action, as checked before it, for the
/// action's transaction to check again.
#[derive(Debug, Clone, Copy)]
pub struct Requester<'a> {
    pub user_id: Id,
    pub token_id: Id,
    /// The stored hash their password was checked against.
    pub password_hash: &'a str,
}

/// Which tokens of a user end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revoke {
    Sessions,
    SessionsAndKeys,
}

/// Why an action of the owner changed nothing.
#[derive(Debug, thiserror::Error)]
pub enum AdminError {
    #[error("the token that asked for it is no longer valid")]
    Unauthorized,
    #[error("the requester's password was changed since it was checked")]
    Stale,
    /// Whatever the other user's state.
    #[error("another user has the name")]
    NameTaken,
    #[error("no such user, or the owner")]
    NotFound,
    #[error("the user is being deleted")]
    Deleting,
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
}

impl Repository {
    /// Every user: the owner first, then the others by name, ignoring case.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn users(&self) -> Result<Vec<User>, sqlx::Error> {
        sqlx::query!(
            r#"SELECT id AS "id: Vec<u8>", name, name_key, is_owner AS "is_owner: bool", state,
                      last_used_at
               FROM users
               ORDER BY is_owner DESC, name_key"#,
        )
        .fetch_all(&self.reader)
        .await?
        .into_iter()
        .map(|row| {
            Ok(User {
                id: id_from(&row.id)?,
                name: row.name,
                name_key: row.name_key,
                is_owner: row.is_owner,
                state: UserState::from_stored(&row.state)?,
                last_used_at: row.last_used_at,
            })
        })
        .collect()
    }

    /// Stores a new user, active and never the owner.
    ///
    /// # Errors
    ///
    /// [`AdminError::NameTaken`], or `Unauthorized` or `Stale` when
    /// `requester` changed since their password was checked.
    pub async fn create_user(
        &self,
        user: NewUser<'_>,
        requester: Requester<'_>,
    ) -> Result<(), AdminError> {
        let mut transaction = self.begin_write().await?;
        check_requester(&mut transaction, requester, user.now).await?;
        let id = user.id.as_bytes().as_slice();
        let inserted = sqlx::query!(
            "INSERT INTO users (id, name, name_key, password_hash, created_at)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT (name_key) DO NOTHING",
            id,
            user.name,
            user.name_key,
            user.password_hash,
            user.now,
        )
        .execute(&mut *transaction)
        .await?;
        if inserted.rows_affected() == 0 {
            return Err(AdminError::NameTaken);
        }
        transaction.commit().await?;
        Ok(())
    }

    /// The name key of a user the owner may act on.
    ///
    /// # Errors
    ///
    /// [`AdminError::NotFound`], also for the owner, or
    /// [`AdminError::Deleting`].
    pub async fn admin_target(&self, user_id: Id) -> Result<String, AdminError> {
        admin_target(&self.reader, user_id).await
    }

    /// Disables a user and deletes their sessions and API keys, which it
    /// returns. One already disabled stays as they are.
    ///
    /// # Errors
    ///
    /// As [`Self::admin_target`].
    pub async fn disable_user(&self, user_id: Id) -> Result<Vec<Id>, AdminError> {
        let mut transaction = self.begin_write().await?;
        admin_target(&mut *transaction, user_id).await?;
        let id = user_id.as_bytes().as_slice();
        sqlx::query!("UPDATE users SET state = 'disabled' WHERE id = ?", id)
            .execute(&mut *transaction)
            .await?;
        let ended = end_tokens(&mut *transaction, user_id, Revoke::SessionsAndKeys).await?;
        transaction.commit().await?;
        Ok(ended)
    }

    /// Enables a disabled user. One already active stays as they are.
    ///
    /// # Errors
    ///
    /// As [`Self::admin_target`], or `Unauthorized` or `Stale` when
    /// `requester` changed since their password was checked.
    pub async fn enable_user(
        &self,
        user_id: Id,
        requester: Requester<'_>,
        now: i64,
    ) -> Result<(), AdminError> {
        let mut transaction = self.begin_write().await?;
        check_requester(&mut transaction, requester, now).await?;
        admin_target(&mut *transaction, user_id).await?;
        let id = user_id.as_bytes().as_slice();
        sqlx::query!("UPDATE users SET state = 'active' WHERE id = ?", id)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Sets the password of a user, whatever it was, and ends the tokens
    /// `revoke` says, which it returns.
    ///
    /// # Errors
    ///
    /// As [`Self::enable_user`].
    pub async fn reset_password(
        &self,
        user_id: Id,
        password_hash: &str,
        revoke: Revoke,
        requester: Requester<'_>,
        now: i64,
    ) -> Result<Vec<Id>, AdminError> {
        let mut transaction = self.begin_write().await?;
        check_requester(&mut transaction, requester, now).await?;
        admin_target(&mut *transaction, user_id).await?;
        let id = user_id.as_bytes().as_slice();
        sqlx::query!(
            "UPDATE users SET password_hash = ? WHERE id = ?",
            password_hash,
            id,
        )
        .execute(&mut *transaction)
        .await?;
        let ended = end_tokens(&mut *transaction, user_id, revoke).await?;
        transaction.commit().await?;
        Ok(ended)
    }

    /// Starts deleting a user, whom nothing brings back: they can no longer
    /// sign in, and their sessions and API keys, which it returns, are deleted.
    /// Wakes the purge, which writes the backup to `backup`, if there is to be
    /// one, and deletes the rest.
    ///
    /// # Errors
    ///
    /// As [`Self::enable_user`].
    pub async fn start_deleting_user(
        &self,
        user_id: Id,
        backup: Option<&Key>,
        requester: Requester<'_>,
        now: i64,
    ) -> Result<Vec<Id>, AdminError> {
        let mut transaction = self.begin_write().await?;
        check_requester(&mut transaction, requester, now).await?;
        admin_target(&mut *transaction, user_id).await?;
        let id = user_id.as_bytes().as_slice();
        let backup = backup.map(Key::as_str);
        sqlx::query!(
            "UPDATE users SET state = 'deleting', backup_key = ? WHERE id = ?",
            backup,
            id,
        )
        .execute(&mut *transaction)
        .await?;
        let ended = end_tokens(&mut *transaction, user_id, Revoke::SessionsAndKeys).await?;
        transaction.commit().await?;
        self.purge_wanted.notify_one();
        Ok(ended)
    }

    /// Marks for purge every asset of a user being deleted; returns how many.
    /// Wakes nobody: the purge that marks them deletes them itself.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn mark_deleted_users_assets(&self, user_id: Id) -> Result<u64, sqlx::Error> {
        let id = user_id.as_bytes().as_slice();
        let mut transaction = self.begin_write().await?;
        let marked = sqlx::query!(
            "UPDATE assets SET purging = 1
             WHERE user_id IN (SELECT id FROM users WHERE id = ? AND state = 'deleting')
               AND purging = 0",
            id,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(marked.rows_affected())
    }

    /// Deletes a user being deleted, with their albums, unless they have an
    /// asset left; returns whether it did. Their name is free from then on.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn finish_deleting_user(&self, user_id: Id) -> Result<bool, sqlx::Error> {
        let id = user_id.as_bytes().as_slice();
        let mut transaction = self.begin_write().await?;
        // Each EXISTS reads the partial index of its half of the assets.
        let deleted = sqlx::query!(
            "DELETE FROM users
             WHERE id = ? AND state = 'deleting'
               AND NOT EXISTS (SELECT 1 FROM assets WHERE user_id = users.id AND purging = 0)
               AND NOT EXISTS (SELECT 1 FROM assets WHERE user_id = users.id AND purging = 1)",
            id,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(deleted.rows_affected() > 0)
    }
}

/// Checks again, inside the transaction of a re-authenticated action, that the
/// token is valid and the password checked is still the requester's.
pub(super) async fn check_requester(
    connection: &mut SqliteConnection,
    requester: Requester<'_>,
    now: i64,
) -> Result<(), AdminError> {
    let Requester {
        user_id,
        token_id,
        password_hash,
    } = requester;
    if !is_authorized(&mut *connection, token_id, user_id, now).await? {
        return Err(AdminError::Unauthorized);
    }
    if !is_current_password(&mut *connection, user_id, password_hash).await? {
        return Err(AdminError::Stale);
    }
    Ok(())
}

/// The name key of a user the owner may act on: any but the owner, unless
/// they are being deleted.
async fn admin_target<'c>(
    executor: impl sqlx::SqliteExecutor<'c>,
    user_id: Id,
) -> Result<String, AdminError> {
    let id = user_id.as_bytes().as_slice();
    let user = sqlx::query!(
        "SELECT name_key, state FROM users WHERE id = ? AND is_owner = 0",
        id,
    )
    .fetch_optional(executor)
    .await?
    .ok_or(AdminError::NotFound)?;
    match UserState::from_stored(&user.state)? {
        UserState::Active | UserState::Disabled => Ok(user.name_key),
        UserState::Deleting => Err(AdminError::Deleting),
    }
}

/// Deletes the tokens of a user that `revoke` says, and returns them.
async fn end_tokens<'c>(
    executor: impl sqlx::SqliteExecutor<'c>,
    user_id: Id,
    revoke: Revoke,
) -> Result<Vec<Id>, sqlx::Error> {
    let id = user_id.as_bytes().as_slice();
    let keys_too = revoke == Revoke::SessionsAndKeys;
    sqlx::query_scalar!(
        r#"DELETE FROM tokens
           WHERE user_id = ? AND (kind = 'session' OR ?)
           RETURNING id AS "id!: Vec<u8>""#,
        id,
        keys_too,
    )
    .fetch_all(executor)
    .await?
    .iter()
    .map(|id| id_from(id))
    .collect()
}

/// Records that the user signed in or used one of their tokens.
pub(super) async fn note_use<'c>(
    executor: impl sqlx::SqliteExecutor<'c>,
    user_id: Id,
    now: i64,
) -> Result<(), sqlx::Error> {
    let id = user_id.as_bytes().as_slice();
    sqlx::query!("UPDATE users SET last_used_at = ? WHERE id = ?", now, id)
        .execute(executor)
        .await
        .map(|_| ())
}
