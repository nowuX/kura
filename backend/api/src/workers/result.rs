//! Reading a `codec` result: a JSON payload, one thumbnail and one preview.

use axum::extract::{
    Multipart,
    multipart::{Field, MultipartError},
};
use bytes::{Bytes, BytesMut};
use common::worker::{CodecResult, PREVIEW_PART, RESULT_PART, THUMB_PART};
use http::StatusCode;

/// Largest JSON payload.
const MAX_PAYLOAD: usize = 16 * 1024;
/// Largest thumbnail, well above what the release's settings produce.
/// Provisional until measured.
const MAX_THUMB: usize = 2 * 1024 * 1024;
/// Largest preview, likewise provisional.
const MAX_PREVIEW: usize = 8 * 1024 * 1024;
/// Room for the multipart framing.
const FRAMING: usize = 16 * 1024;
/// Largest result request.
pub(super) const BODY_LIMIT: usize = MAX_PAYLOAD + MAX_THUMB + MAX_PREVIEW + FRAMING;
/// Longest ThumbHash accepted, in bytes; real ones have about 25.
const MAX_THUMBHASH: usize = 32;

/// A validated result.
#[derive(Debug)]
pub(super) struct Delivery {
    pub(super) result: CodecResult,
    pub(super) thumb: Bytes,
    pub(super) preview: Bytes,
}

/// Reads a result with exactly its three parts, in any order, each within its
/// own size cap: `413` over a cap, `400` for anything else that is wrong.
pub(super) async fn read(mut body: Multipart) -> Result<Delivery, StatusCode> {
    let mut payload = None;
    let mut thumb = None;
    let mut preview = None;
    while let Some(field) = body.next_field().await.map_err(status)? {
        let (part, cap) = match field.name() {
            Some(RESULT_PART) => (&mut payload, MAX_PAYLOAD),
            Some(THUMB_PART) => (&mut thumb, MAX_THUMB),
            Some(PREVIEW_PART) => (&mut preview, MAX_PREVIEW),
            _ => return Err(StatusCode::BAD_REQUEST),
        };
        if part.is_some() {
            return Err(StatusCode::BAD_REQUEST);
        }
        *part = Some(read_part(field, cap).await?);
    }
    let payload: Bytes = payload.ok_or(StatusCode::BAD_REQUEST)?;
    let result: CodecResult =
        serde_json::from_slice(&payload).map_err(|_| StatusCode::BAD_REQUEST)?;
    if !(1..=MAX_THUMBHASH).contains(&result.thumbhash.len()) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let image = |part: Option<Bytes>| {
        part.filter(|bytes| !bytes.is_empty())
            .ok_or(StatusCode::BAD_REQUEST)
    };
    Ok(Delivery {
        result,
        thumb: image(thumb)?,
        preview: image(preview)?,
    })
}

async fn read_part(mut field: Field<'_>, cap: usize) -> Result<Bytes, StatusCode> {
    let mut bytes = BytesMut::new();
    while let Some(chunk) = field.chunk().await.map_err(status)? {
        if bytes.len() + chunk.len() > cap {
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes.freeze())
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "map_err hands the error over by value"
)]
fn status(error: MultipartError) -> StatusCode {
    error.status()
}
