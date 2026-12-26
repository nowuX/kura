//! The OpenAPI document, the source of the web's TypeScript client. It is
//! committed as `backend/api/openapi.json`, which a test keeps in step with the
//! code, and served at `/api/v1/openapi.json` for scripts.

use std::sync::LazyLock;

use axum::response::{IntoResponse, Response};
use http::header;
use utoipa::OpenApi;

use crate::{
    accounts::auth::Auth,
    error::{ErrorBody, ErrorEntry},
    health,
    routes::{
        account, admin, albums, assets, events, jobs, media, session, setup, timeline, tokens,
    },
};

/// Every route and schema of the public API.
#[derive(Debug, OpenApi)]
#[openapi(
    info(title = "Kura API", description = "The public API of Kura."),
    paths(
        health::health,
        setup::status,
        setup::create_owner,
        session::login,
        session::logout,
        account::me,
        account::change_password,
        account::server,
        admin::list,
        admin::create,
        admin::update,
        admin::reset_password,
        admin::unlock,
        admin::delete,
        jobs::list,
        jobs::retry,
        jobs::reprocess_all,
        tokens::list,
        tokens::create,
        tokens::delete,
        tokens::revoke_sessions,
        assets::upload,
        assets::exists,
        assets::detail,
        assets::bulk,
        assets::empty_trash,
        albums::list,
        albums::create,
        albums::header,
        albums::rename,
        albums::delete,
        media::original,
        media::thumb,
        media::preview,
        timeline::buckets,
        timeline::bucket,
        events::events,
        serve,
    ),
    components(schemas(ErrorBody, ErrorEntry, timeline::ViewName))
)]
pub struct ApiDoc;

static DOCUMENT: LazyLock<String> = LazyLock::new(document);

/// This document: every route and schema of the API, of the exact release that
/// answers.
#[utoipa::path(
    get,
    path = "/api/v1/openapi.json",
    operation_id = "openapi",
    tag = "openapi",
    responses(
        (status = 200, body = Object, description = "The OpenAPI document"),
        (status = 401, description = "No valid token"),
    ),
)]
pub async fn serve(_auth: Auth) -> Response {
    (
        [(header::CONTENT_TYPE, "application/json")],
        DOCUMENT.as_str(),
    )
        .into_response()
}

/// The document as committed: pretty JSON with a final newline.
///
/// # Panics
///
/// Never in practice: the document is plain data that always serializes.
#[must_use]
pub fn document() -> String {
    let mut json = ApiDoc::openapi()
        .to_pretty_json()
        .expect("the OpenAPI document always serializes");
    json.push('\n');
    json
}
