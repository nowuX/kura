//! The OpenAPI document, the source of the web's TypeScript client. It is
//! committed as `backend/api/openapi.json`, which a test keeps in step with the
//! code; serving it at `/api/v1/openapi.json` comes in 0.6.

use utoipa::OpenApi;

use crate::{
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
    ),
    components(schemas(ErrorBody, ErrorEntry, timeline::ViewName))
)]
pub struct ApiDoc;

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
