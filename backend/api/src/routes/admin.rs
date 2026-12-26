//! The owner's administration (design/api.md#admin). Every route here is
//! behind [`crate::accounts::auth::owner_only`].

use std::{collections::HashSet, fmt, time::Instant};

use axum::{
    Extension,
    extract::State,
    response::{IntoResponse, Response},
};
use common::id::Id;
use http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::assets::utc_instant;
use crate::{
    access::Refused,
    accounts::{
        auth::{Auth, now_ms, unauthorized},
        password, reauthentication,
    },
    app::AppState,
    backup,
    client_ip::ClientIp,
    error::ApiError,
    extract::{Json, Path, Query},
    ingest,
    names::{self, Name},
    repository::{self, AdminError, NewUser, Requester, Revoke},
};

/// Whether a user can sign in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UserState {
    Active,
    /// Cannot sign in; their library stays.
    Disabled,
    /// Being deleted in the background, until nothing of theirs is left.
    Deleting,
}

impl From<repository::UserState> for UserState {
    fn from(state: repository::UserState) -> Self {
        match state {
            repository::UserState::Active => Self::Active,
            repository::UserState::Disabled => Self::Disabled,
            repository::UserState::Deleting => Self::Deleting,
        }
    }
}

/// The users of the instance.
#[derive(Debug, Serialize, ToSchema)]
pub struct UserList {
    /// The owner first, then the others by name, ignoring case.
    pub items: Vec<User>,
}

/// A user, as the owner sees it.
#[derive(Debug, Serialize, ToSchema)]
pub struct User {
    pub id: String,
    pub name: String,
    pub is_owner: bool,
    pub state: UserState,
    /// RFC 3339 in UTC, precise to the hour; null before the first sign-in.
    #[schema(required)]
    pub last_used_at: Option<String>,
    /// Whether signing in with their name is locked from at least one network,
    /// after too many wrong passwords.
    pub sign_in_locked: bool,
}

/// A user to create. `Debug` never shows the passwords.
#[derive(Deserialize, ToSchema)]
pub struct NewUserRequest {
    /// Up to 64 characters, unique ignoring case.
    pub name: String,
    /// The new user's, 15 to 128 characters.
    pub password: String,
    /// The owner's own.
    pub current_password: String,
}

impl fmt::Debug for NewUserRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewUserRequest")
            .field("name", &self.name)
            .field("password", &"<redacted>")
            .field("current_password", &"<redacted>")
            .finish()
    }
}

/// A change of a user. `Debug` never shows the password.
#[derive(Deserialize, ToSchema)]
pub struct UpdateUserRequest {
    /// Whether they cannot sign in.
    pub disabled: bool,
    /// The owner's own, required to enable; ignored to disable.
    #[serde(default)]
    #[schema(nullable = false)]
    pub current_password: Option<String>,
}

impl fmt::Debug for UpdateUserRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let current_password = self.current_password.as_ref().map(|_| "<redacted>");
        f.debug_struct("UpdateUserRequest")
            .field("disabled", &self.disabled)
            .field("current_password", &current_password)
            .finish()
    }
}

/// A new password for a user. `Debug` never shows the passwords.
#[derive(Deserialize, ToSchema)]
pub struct ResetPasswordRequest {
    /// The user's new one, 15 to 128 characters.
    pub password: String,
    /// Whether to revoke the user's API keys too.
    pub revoke_keys: bool,
    /// The owner's own.
    pub current_password: String,
}

impl fmt::Debug for ResetPasswordRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResetPasswordRequest")
            .field("password", &"<redacted>")
            .field("revoke_keys", &self.revoke_keys)
            .field("current_password", &"<redacted>")
            .finish()
    }
}

/// The owner's own password, for an action that needs nothing else. `Debug`
/// never shows it.
#[derive(Deserialize, ToSchema)]
pub struct CurrentPassword {
    pub current_password: String,
}

impl fmt::Debug for CurrentPassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CurrentPassword")
            .field("current_password", &"<redacted>")
            .finish()
    }
}

/// The deletion of a user, going on in the background.
#[derive(Debug, Serialize, ToSchema)]
pub struct Deletion {
    /// Where the backup asked for with `?backup` is written, as the server
    /// sees it; absent without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub backup_path: Option<String>,
}

/// How to delete a user.
#[derive(Debug, Deserialize)]
pub struct DeleteParams {
    /// Present, with any value or none, to write a backup first.
    backup: Option<String>,
}

/// Every user of the instance, the owner first.
///
/// # Errors
///
/// `500 server.internal` when the database fails.
#[utoipa::path(
    get,
    path = "/api/v1/admin/users",
    operation_id = "list_users",
    responses(
        (status = 200, body = UserList),
        (status = 401, description = "No valid token"),
        (status = 403, body = crate::error::ErrorBody, description = "user.owner_only"),
    ),
)]
pub async fn list(State(state): State<AppState>) -> Result<Json<UserList>, ApiError> {
    let users = state
        .repository()
        .users()
        .await
        .map_err(ApiError::internal)?;
    let name_keys = users.iter().map(|user| user.name_key.as_str()).collect();
    let locked = state
        .failed_sign_ins()
        .locked_among(&name_keys, Instant::now());
    let items = users
        .iter()
        .map(|user| {
            Ok(User {
                id: user.id.to_string(),
                name: user.name.clone(),
                is_owner: user.is_owner,
                state: user.state.into(),
                last_used_at: user.last_used_at.map(utc_instant).transpose()?,
                sign_in_locked: locked.contains(user.name_key.as_str()),
            })
        })
        .collect::<Result<_, ApiError>>()?;
    Ok(Json(UserList { items }))
}

/// Creates a user, asking for the owner's current password. Their library
/// starts empty, and the owner sees nothing of it.
///
/// # Errors
///
/// `400 request.invalid`, `user.name_invalid`, `user.name_too_long`,
/// `user.password_too_short` or `user.password_too_long`, `403
/// auth.wrong_password`, `409 user.name_taken`, `429 auth.too_many_attempts`,
/// `auth.locked` or `auth.busy`, `507 server.storage_full` below the
/// free-space reserve, or `500 server.internal`.
#[utoipa::path(
    post,
    path = "/api/v1/admin/users",
    operation_id = "create_user",
    request_body = NewUserRequest,
    responses(
        (status = 201, body = User, description = "Created, as in the list"),
        (status = 400, body = crate::error::ErrorBody, description = "request.invalid, user.name_invalid, user.name_too_long, user.password_too_short or user.password_too_long"),
        (status = 401, description = "No valid token, or it stopped being valid meanwhile"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid, user.owner_only or auth.wrong_password"),
        (status = 409, body = crate::error::ErrorBody, description = "user.name_taken, also by a user being deleted"),
        (status = 429, body = crate::error::ErrorBody, description = "auth.too_many_attempts, auth.locked or auth.busy"),
        (status = 507, body = crate::error::ErrorBody, description = "server.storage_full"),
    ),
)]
pub async fn create(
    State(state): State<AppState>,
    auth: Auth,
    Extension(ClientIp(client)): Extension<ClientIp>,
    Json(body): Json<NewUserRequest>,
) -> Result<Response, Refused> {
    let name = Name::parse(&body.name, &names::USER, "name")?;
    password::check_new(&body.password, "password")?;
    let current_hash =
        reauthentication::check_password(&state, auth, client, &body.current_password).await?;
    ingest::above_reserve(&state).await?;
    let password_hash = state
        .hasher()
        .hash(&body.password)
        .await
        .map_err(ApiError::from)?;
    let id = Id::generate();
    let user = NewUser {
        id,
        name: &name.display,
        name_key: &name.key,
        password_hash: &password_hash,
        now: now_ms(),
    };
    let created = state
        .repository()
        .create_user(user, requester(auth, &current_hash))
        .await;
    if let Err(error) = created {
        return refuse(&state, auth, error);
    }
    // A name may be locked before anyone has it.
    let locked = state
        .failed_sign_ins()
        .locked_among(&HashSet::from([name.key.as_str()]), Instant::now());
    let user = User {
        id: id.to_string(),
        name: name.display,
        is_owner: false,
        state: UserState::Active,
        last_used_at: None,
        sign_in_locked: !locked.is_empty(),
    };
    Ok((StatusCode::CREATED, Json(user)).into_response())
}

/// Disables or enables a user; nothing changes when they already are.
/// Disabling deletes their sessions and API keys and closes their event
/// streams at once; their library stays. Enabling asks for the owner's current
/// password, since it gives access back.
///
/// # Errors
///
/// `400 request.invalid`, `403 auth.wrong_password`, `404` for an unknown user
/// or the owner, `409 user.deleting`, `429 auth.too_many_attempts`,
/// `auth.locked` or `auth.busy`, or `500 server.internal`.
#[utoipa::path(
    patch,
    path = "/api/v1/admin/users/{id}",
    operation_id = "update_user",
    params(("id" = String, Path, description = "The user's id")),
    request_body = UpdateUserRequest,
    responses(
        (status = 204, description = "In that state"),
        (status = 400, body = crate::error::ErrorBody, description = "request.invalid, also when enabling without current_password"),
        (status = 401, description = "No valid token, or it stopped being valid meanwhile"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid, user.owner_only or auth.wrong_password"),
        (status = 404, description = "No such user, or the owner"),
        (status = 409, body = crate::error::ErrorBody, description = "user.deleting"),
        (status = 429, body = crate::error::ErrorBody, description = "auth.too_many_attempts, auth.locked or auth.busy"),
    ),
)]
pub async fn update(
    State(state): State<AppState>,
    auth: Auth,
    Extension(ClientIp(client)): Extension<ClientIp>,
    Path(id): Path<Id>,
    Json(body): Json<UpdateUserRequest>,
) -> Result<Response, Refused> {
    let updated = if body.disabled {
        state.repository().disable_user(id).await
    } else {
        let current_password = body.current_password.ok_or_else(|| {
            ApiError::invalid(
                "Enabling a user needs the current password",
                Some("current_password".to_owned()),
            )
        })?;
        if let Err(error) = state.repository().admin_target(id).await {
            return refuse(&state, auth, error);
        }
        let current_hash =
            reauthentication::check_password(&state, auth, client, &current_password).await?;
        state
            .repository()
            .enable_user(id, requester(auth, &current_hash), now_ms())
            .await
            .map(|()| Vec::new())
    };
    match updated {
        Ok(ended) => Ok(changed(&state, ended)),
        Err(error) => refuse(&state, auth, error),
    }
}

/// Sets a user's password, asking for the owner's current one, and ends their
/// sessions, with their event streams, and their API keys too when
/// `revoke_keys` is true. Clears the sign-in waits and locks on their name.
///
/// # Errors
///
/// `400 request.invalid`, `user.password_too_short` or
/// `user.password_too_long`, `403 auth.wrong_password`, `404` for an unknown
/// user or the owner, `409 user.deleting`, `429 auth.too_many_attempts`,
/// `auth.locked` or `auth.busy`, or `500 server.internal`.
#[utoipa::path(
    post,
    path = "/api/v1/admin/users/{id}/password",
    operation_id = "reset_user_password",
    params(("id" = String, Path, description = "The user's id")),
    request_body = ResetPasswordRequest,
    responses(
        (status = 204, description = "Set"),
        (status = 400, body = crate::error::ErrorBody, description = "request.invalid, user.password_too_short or user.password_too_long"),
        (status = 401, description = "No valid token, or it stopped being valid meanwhile"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid, user.owner_only or auth.wrong_password"),
        (status = 404, description = "No such user, or the owner"),
        (status = 409, body = crate::error::ErrorBody, description = "user.deleting"),
        (status = 429, body = crate::error::ErrorBody, description = "auth.too_many_attempts, auth.locked or auth.busy"),
    ),
)]
pub async fn reset_password(
    State(state): State<AppState>,
    auth: Auth,
    Extension(ClientIp(client)): Extension<ClientIp>,
    Path(id): Path<Id>,
    Json(body): Json<ResetPasswordRequest>,
) -> Result<Response, Refused> {
    password::check_new(&body.password, "password")?;
    let name_key = match state.repository().admin_target(id).await {
        Ok(name_key) => name_key,
        Err(error) => return refuse(&state, auth, error),
    };
    let current_hash =
        reauthentication::check_password(&state, auth, client, &body.current_password).await?;
    let password_hash = state
        .hasher()
        .hash(&body.password)
        .await
        .map_err(ApiError::from)?;
    let revoke = if body.revoke_keys {
        Revoke::SessionsAndKeys
    } else {
        Revoke::Sessions
    };
    let reset = state
        .repository()
        .reset_password(
            id,
            &password_hash,
            revoke,
            requester(auth, &current_hash),
            now_ms(),
        )
        .await;
    match reset {
        Ok(ended) => {
            state.failed_sign_ins().unlock(&name_key);
            Ok(changed(&state, ended))
        }
        Err(error) => refuse(&state, auth, error),
    }
}

/// Clears every sign-in wait and lock on a user's name, asking for the owner's
/// current password, since it would let a guesser go on.
///
/// # Errors
///
/// `400 request.invalid`, `403 auth.wrong_password`, `404` for an unknown user
/// or the owner, `409 user.deleting`, `429 auth.too_many_attempts`,
/// `auth.locked` or `auth.busy`, or `500 server.internal`.
#[utoipa::path(
    post,
    path = "/api/v1/admin/users/{id}/unlock",
    operation_id = "unlock_user",
    params(("id" = String, Path, description = "The user's id")),
    request_body = CurrentPassword,
    responses(
        (status = 204, description = "Cleared, even when there was none"),
        (status = 400, body = crate::error::ErrorBody, description = "request.invalid"),
        (status = 401, description = "No valid token, or it stopped being valid meanwhile"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid, user.owner_only or auth.wrong_password"),
        (status = 404, description = "No such user, or the owner"),
        (status = 409, body = crate::error::ErrorBody, description = "user.deleting"),
        (status = 429, body = crate::error::ErrorBody, description = "auth.too_many_attempts, auth.locked or auth.busy"),
    ),
)]
pub async fn unlock(
    State(state): State<AppState>,
    auth: Auth,
    Extension(ClientIp(client)): Extension<ClientIp>,
    Path(id): Path<Id>,
    Json(body): Json<CurrentPassword>,
) -> Result<Response, Refused> {
    let name_key = match state.repository().admin_target(id).await {
        Ok(name_key) => name_key,
        Err(error) => return refuse(&state, auth, error),
    };
    reauthentication::check_password(&state, auth, client, &body.current_password).await?;
    state.failed_sign_ins().unlock(&name_key);
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Deletes a user and everything of theirs for good, asking for the owner's
/// current password. Their sessions and API keys end at once, with their event
/// streams; the rest goes in the background, and the user stays listed as
/// `deleting`, with their name taken, until nothing is left. Files other users
/// also have stay in those users' libraries. With `?backup` their originals and
/// a record of their library are first saved on the server, in the background
/// too.
///
/// # Errors
///
/// `400 request.invalid`, `403 auth.wrong_password`, `404` for an unknown user
/// or the owner, `409 user.deleting`, `429 auth.too_many_attempts`,
/// `auth.locked` or `auth.busy`, or `500 server.internal`.
#[utoipa::path(
    post,
    path = "/api/v1/admin/users/{id}/delete",
    operation_id = "delete_user",
    params(
        ("id" = String, Path, description = "The user's id"),
        ("backup" = Option<String>, Query, description = "Present to write a backup on the server first"),
    ),
    request_body = CurrentPassword,
    responses(
        (status = 202, body = Deletion, description = "Deleted in the background"),
        (status = 400, body = crate::error::ErrorBody, description = "request.invalid"),
        (status = 401, description = "No valid token, or it stopped being valid meanwhile"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid, user.owner_only or auth.wrong_password"),
        (status = 404, description = "No such user, or the owner"),
        (status = 409, body = crate::error::ErrorBody, description = "user.deleting"),
        (status = 429, body = crate::error::ErrorBody, description = "auth.too_many_attempts, auth.locked or auth.busy"),
    ),
)]
pub async fn delete(
    State(state): State<AppState>,
    auth: Auth,
    Extension(ClientIp(client)): Extension<ClientIp>,
    Path(id): Path<Id>,
    Query(params): Query<DeleteParams>,
    Json(body): Json<CurrentPassword>,
) -> Result<Response, Refused> {
    if let Err(error) = state.repository().admin_target(id).await {
        return refuse(&state, auth, error);
    }
    let current_hash =
        reauthentication::check_password(&state, auth, client, &body.current_password).await?;
    let now = now_ms();
    let backup = params
        .backup
        .map(|_| backup::folder(id, now))
        .transpose()
        .map_err(ApiError::internal)?;
    let started = state
        .repository()
        .start_deleting_user(id, backup.as_ref(), requester(auth, &current_hash), now)
        .await;
    match started {
        Ok(ended) => {
            end_tokens(&state, ended);
            let deletion = Deletion {
                backup_path: backup
                    .map(|folder| state.store().local_file(&folder).display().to_string()),
            };
            Ok((StatusCode::ACCEPTED, Json(deletion)).into_response())
        }
        Err(error) => refuse(&state, auth, error),
    }
}

/// The owner, whose password was just checked against `password_hash`.
pub(super) fn requester(auth: Auth, password_hash: &str) -> Requester<'_> {
    Requester {
        user_id: auth.user_id,
        token_id: auth.token_id,
        password_hash,
    }
}

/// `204` for a change that ended these tokens.
fn changed(state: &AppState, ended: Vec<Id>) -> Response {
    end_tokens(state, ended);
    StatusCode::NO_CONTENT.into_response()
}

/// Closes the event streams of tokens just deleted, and forgets them.
fn end_tokens(state: &AppState, ended: Vec<Id>) {
    for token_id in ended {
        state.token_ended(token_id);
    }
}

/// The answer to an action that changed nothing.
pub(super) fn refuse(state: &AppState, auth: Auth, error: AdminError) -> Result<Response, Refused> {
    let conflict = |code, message| ApiError::new(StatusCode::CONFLICT, code, message);
    let error = match error {
        AdminError::Unauthorized => return Ok(unauthorized(auth.transport, state.public_url())),
        AdminError::NotFound => return Err(Refused::NotFound),
        AdminError::Stale => reauthentication::wrong_password(),
        AdminError::NameTaken => {
            conflict("user.name_taken", "Another user has this name").with_field("name")
        }
        AdminError::Deleting => conflict("user.deleting", "The user is being deleted"),
        AdminError::Sqlx(error) => ApiError::internal(error),
    };
    Err(error.into())
}
