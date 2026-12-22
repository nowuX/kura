//! First-run setup (design/accounts.md, "Owner and setup").

use std::fmt;

use axum::{
    extract::{FromRequest, Request, State},
    response::{IntoResponse, Response},
};
use common::id::Id;
use http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::session::signed_in;
use crate::{
    accounts::{auth::check_origin, auth::now_ms, password},
    app::AppState,
    error::{ApiError, not_found},
    extract::Json,
    names::{self, Name},
    repository::{CreateOwnerError, NewUser},
};

/// Whether the instance still needs its owner.
#[derive(Debug, Serialize, ToSchema)]
pub struct SetupStatus {
    pub needed: bool,
}

/// The owner to create, with the code from the server log. `Debug` never
/// shows the code or the password.
#[derive(Deserialize, ToSchema)]
pub struct SetupRequest {
    pub code: String,
    pub name: String,
    pub password: String,
}

impl fmt::Debug for SetupRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SetupRequest")
            .field("code", &"<redacted>")
            .field("name", &self.name)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Why setup did not create the owner.
#[derive(Debug)]
pub enum SetupError {
    /// An error with a code.
    Api(ApiError),
    /// The instance already has its owner: setup no longer exists.
    Done,
}

impl From<ApiError> for SetupError {
    fn from(error: ApiError) -> Self {
        Self::Api(error)
    }
}

impl IntoResponse for SetupError {
    fn into_response(self) -> Response {
        match self {
            Self::Api(error) => error.into_response(),
            Self::Done => not_found(),
        }
    }
}

/// Whether setup is still needed: true only while the instance has no users.
///
/// # Errors
///
/// `500 server.internal` when the database fails.
#[utoipa::path(
    get,
    path = "/api/v1/setup",
    responses((status = 200, body = SetupStatus)),
)]
pub async fn status(State(state): State<AppState>) -> Result<Json<SetupStatus>, ApiError> {
    let has_users = state
        .repository()
        .has_users()
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(SetupStatus { needed: !has_users }))
}

/// Creates the owner and signs it in. Checks, in order: `Origin` before the
/// body; a user already exists (`404`); the code, in constant time; the name
/// and password rules; argon2id; then the transaction, whose own check that no
/// user exists also answers `404`. So nobody without the code spends hashing.
///
/// # Errors
///
/// See the responses: [`SetupError::Done`] is the bare `404`.
#[utoipa::path(
    post,
    path = "/api/v1/setup",
    request_body = SetupRequest,
    responses(
        (status = 204, description = "The owner exists and is signed in (session cookie set)"),
        (status = 400, body = crate::error::ErrorBody, description = "A malformed body, or a name or password the rules refuse"),
        (status = 403, body = crate::error::ErrorBody, description = "request.origin_invalid or setup.invalid_code"),
        (status = 404, description = "The instance already has its owner"),
        (status = 429, body = crate::error::ErrorBody, description = "auth.busy"),
    ),
)]
pub async fn create_owner(
    State(state): State<AppState>,
    request: Request,
) -> Result<Response, SetupError> {
    check_origin(request.headers(), state.public_url())?;
    let user_agent = request
        .headers()
        .get(http::header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    if state
        .repository()
        .has_users()
        .await
        .map_err(ApiError::internal)?
    {
        return Err(SetupError::Done);
    }
    let Json(body) = Json::<SetupRequest>::from_request(request, &state).await?;
    if !state
        .setup_code()
        .is_some_and(|code| code.matches(&body.code))
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "setup.invalid_code",
            "The setup code is wrong",
        )
        .with_field("code")
        .into());
    }
    let name = Name::parse(&body.name, &names::USER, "name")?;
    password::check_new(&body.password, "password")?;
    let password_hash = state
        .hasher()
        .hash(&body.password)
        .await
        .map_err(ApiError::from)?;
    let owner = Id::generate();
    let created = state
        .repository()
        .create_owner(NewUser {
            id: owner,
            name: &name.display,
            name_key: &name.key,
            password_hash: &password_hash,
            now: now_ms(),
        })
        .await;
    match created {
        Ok(()) => {}
        Err(CreateOwnerError::UsersExist) => return Err(SetupError::Done),
        Err(CreateOwnerError::Sqlx(error)) => return Err(ApiError::internal(error).into()),
    }
    tracing::info!(owner = %owner, "the owner was created");
    let response = signed_in(&state, owner, &password_hash, user_agent.as_deref()).await?;
    // Only `reset-owner-password` in this very moment: the new one signs in.
    response.ok_or_else(|| ApiError::internal("the new owner's password was reset").into())
}
