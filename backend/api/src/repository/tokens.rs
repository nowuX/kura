//! A user's sessions and API keys (design/accounts.md#tokens-and-sessions):
//! the list, creating keys, and ending or revoking them.

use common::id::Id;

use super::{Repository, TokenKind, assets::is_authorized, id_from, users::note_use};

/// A session or an API key, as its user sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub id: Id,
    pub kind: TokenKind,
    /// Device or key label.
    pub name: String,
    /// Unix milliseconds.
    pub created_at: i64,
    /// Unix milliseconds.
    pub last_used_at: i64,
}

/// An API key to store.
#[derive(Debug, Clone, Copy)]
pub struct NewApiKey<'a> {
    pub id: Id,
    pub user_id: Id,
    pub secret_hash: &'a [u8; 32],
    pub name: &'a str,
    /// Unix milliseconds.
    pub now: i64,
    /// Keys the user may have (`api_keys_per_user`).
    pub limit: u32,
    /// The stored hash the password was checked against.
    pub password_hash: &'a str,
    /// The token that asked for it; `None` at a sign-in.
    pub requested_by: Option<Id>,
}

/// What became of a [`NewApiKey`]. Nothing is stored unless it was created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiKeyOutcome {
    Created,
    /// The user already has as many as they may.
    LimitReached,
    /// The token that asked for it is no longer valid.
    Unauthorized,
    /// The password was changed since it was checked, or the user is no longer
    /// active.
    Stale,
}

impl Repository {
    /// The user's sessions that have not expired and their API keys, last used
    /// first.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn tokens_of(&self, user_id: Id, now: i64) -> Result<Vec<Token>, sqlx::Error> {
        let user_id = user_id.as_bytes().as_slice();
        sqlx::query!(
            r#"SELECT id AS "id: Vec<u8>", kind, name, created_at, last_used_at
               FROM tokens
               WHERE user_id = ? AND (expires_at IS NULL OR expires_at > ?)
               ORDER BY last_used_at DESC, id DESC"#,
            user_id,
            now,
        )
        .fetch_all(&self.reader)
        .await?
        .into_iter()
        .map(|row| {
            Ok(Token {
                id: id_from(&row.id)?,
                kind: TokenKind::from_stored(&row.kind)?,
                name: row.name,
                created_at: row.created_at,
                last_used_at: row.last_used_at,
            })
        })
        .collect()
    }

    /// Stores a new API key, in one transaction that checks the limit and,
    /// again, what may have changed since the password was checked.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn create_api_key(&self, key: NewApiKey<'_>) -> Result<ApiKeyOutcome, sqlx::Error> {
        let mut transaction = self.begin_write().await?;
        if let Some(token_id) = key.requested_by
            && !is_authorized(&mut *transaction, token_id, key.user_id, key.now).await?
        {
            return Ok(ApiKeyOutcome::Unauthorized);
        }
        if !is_current_password(&mut *transaction, key.user_id, key.password_hash).await? {
            return Ok(ApiKeyOutcome::Stale);
        }
        let user_id = key.user_id.as_bytes().as_slice();
        let keys = sqlx::query_scalar!(
            r#"SELECT COUNT(*) AS "count!: i64" FROM tokens WHERE user_id = ? AND kind = 'api_key'"#,
            user_id,
        )
        .fetch_one(&mut *transaction)
        .await?;
        if keys >= i64::from(key.limit) {
            return Ok(ApiKeyOutcome::LimitReached);
        }
        let id = key.id.as_bytes().as_slice();
        let secret_hash = key.secret_hash.as_slice();
        sqlx::query!(
            "INSERT INTO tokens (id, user_id, kind, secret_hash, name, created_at, last_used_at)
             VALUES (?, ?, 'api_key', ?, ?, ?, ?)",
            id,
            user_id,
            secret_hash,
            key.name,
            key.now,
            key.now,
        )
        .execute(&mut *transaction)
        .await?;
        if key.requested_by.is_none() {
            note_use(&mut *transaction, key.user_id, key.now).await?;
        }
        transaction.commit().await?;
        Ok(ApiKeyOutcome::Created)
    }

    /// Revokes one token of the user; returns whether they had it.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn delete_token(&self, user_id: Id, token_id: Id) -> Result<bool, sqlx::Error> {
        let user_id = user_id.as_bytes().as_slice();
        let id = token_id.as_bytes().as_slice();
        let mut transaction = self.begin_write().await?;
        let deleted = sqlx::query!(
            "DELETE FROM tokens WHERE id = ? AND user_id = ?",
            id,
            user_id
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(deleted.rows_affected() > 0)
    }

    /// Ends every session of the user but `current`, and returns them. API keys
    /// are not touched.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub async fn end_other_sessions(
        &self,
        user_id: Id,
        current: Id,
    ) -> Result<Vec<Id>, sqlx::Error> {
        let user_id = user_id.as_bytes().as_slice();
        let current = current.as_bytes().as_slice();
        let mut transaction = self.begin_write().await?;
        let ended = sqlx::query_scalar!(
            r#"DELETE FROM tokens
               WHERE user_id = ? AND id <> ? AND kind = 'session'
               RETURNING id AS "id!: Vec<u8>""#,
            user_id,
            current,
        )
        .fetch_all(&mut *transaction)
        .await?;
        transaction.commit().await?;
        ended.iter().map(|id| id_from(id)).collect()
    }
}

/// Whether the user is active and `password_hash` is still their stored hash.
pub(super) async fn is_current_password<'c>(
    executor: impl sqlx::SqliteExecutor<'c>,
    user_id: Id,
    password_hash: &str,
) -> Result<bool, sqlx::Error> {
    let user_id = user_id.as_bytes().as_slice();
    sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM users WHERE id = ? AND password_hash = ? AND state = 'active'
           ) AS "current!: bool""#,
        user_id,
        password_hash,
    )
    .fetch_one(executor)
    .await
}
