//! The public API's request and response types that `kura-cli` uses, so `api`
//! and the CLI compile against the same structs (design/api.md). The others
//! stay in `api`.
//!
//! Reading one ignores the fields it does not know: within `/api/v1` a newer
//! server only adds.

use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{id::Id, metadata::Format};

/// The body of every error answer.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ErrorBody {
    pub errors: Vec<ErrorEntry>,
}

/// One error: a stable `code` (listed in design/errors.md), the form `field`
/// it belongs to when there is one, and an English `message`.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ErrorEntry {
    pub code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    pub message: String,
    /// Only on `server.internal`: the id the details are logged under.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// Only on `auth.*` waits: seconds to wait before trying again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<u64>,
    /// Only on `asset.duplicate` and `asset.duplicate_in_trash`: the asset
    /// the user already has.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
}

/// What a token is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TokenKind {
    /// A browser session, carried by the session cookie.
    Session,
    /// A key for `kura-cli` and scripts, sent as `Authorization: Bearer`.
    ApiKey,
}

/// A sign-in with a user name and password. `Debug` never shows the password.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct LoginRequest {
    pub user: String,
    pub password: String,
    /// What to create: a session, or an API key (for `kura-cli`).
    pub kind: TokenKind,
    /// A label for an API key, required for one; a session ignores it and is
    /// named from its `User-Agent`.
    #[serde(default)]
    pub name: Option<String>,
}

impl fmt::Debug for LoginRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginRequest")
            .field("user", &self.user)
            .field("password", &"<redacted>")
            .field("kind", &self.kind)
            .field("name", &self.name)
            .finish()
    }
}

/// The API key an `api_key` sign-in creates.
// `Debug` never shows it; not in the doc comment, which the API's document shows.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct LoginKey {
    /// Shown only here.
    pub secret: String,
}

impl fmt::Debug for LoginKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginKey")
            .field("secret", &"<redacted>")
            .finish()
    }
}

/// The signed-in user, for the web to decide which screens to show.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Me {
    pub name: String,
    pub is_owner: bool,
}

/// What clients need from the server.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Server {
    /// The exact release, shown only to signed-in users.
    pub version: String,
    /// The largest upload accepted, in bytes.
    pub max_upload_size: u64,
    /// Uploads a user may have in progress at once.
    pub uploads_per_user: u32,
    /// Days an asset stays in the trash before it is deleted for good.
    pub trash_retention_days: u32,
}

/// An asset as a timeline shows it.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Asset {
    pub id: String,
    /// The local capture date-time, `YYYY-MM-DDTHH:MM:SS.sss`.
    pub captured_at: String,
    /// Display width in pixels.
    pub width: u32,
    /// Display height in pixels.
    pub height: u32,
    #[serde(rename = "type")]
    pub kind: AssetType,
    /// A video's duration in whole milliseconds; absent for a photo and when
    /// unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub duration: Option<u64>,
    pub state: AssetState,
    /// The ThumbHash in base64, once `ready`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub thumbhash: Option<String>,
    /// The thumbnail's `v`, once `ready`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub v: Option<String>,
}

/// What an asset is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AssetType {
    Photo,
    Video,
}

impl From<Format> for AssetType {
    fn from(format: Format) -> Self {
        if format.is_video() {
            Self::Video
        } else {
            Self::Photo
        }
    }
}

/// Whether an asset's thumbnail and preview can be shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AssetState {
    Processing,
    Ready,
    Failed,
}

/// A BLAKE3 hash in lowercase hex.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(into = "String", try_from = "String")]
#[schema(value_type = String, pattern = "^[0-9a-f]{64}$")]
pub struct ContentHash(String);

/// Why a text is not a [`ContentHash`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a BLAKE3 hash in lowercase hex")]
pub struct ParseContentHashError;

impl ContentHash {
    /// Its 64 hexadecimal digits.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<blake3::Hash> for ContentHash {
    fn from(hash: blake3::Hash) -> Self {
        Self(hash.to_hex().to_string())
    }
}

impl TryFrom<String> for ContentHash {
    type Error = ParseContentHashError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        let is_hash = text.len() == 64
            && text
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
        if is_hash {
            Ok(Self(text))
        } else {
            Err(ParseContentHashError)
        }
    }
}

impl FromStr for ContentHash {
    type Err = ParseContentHashError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.to_owned().try_into()
    }
}

impl From<ContentHash> for String {
    fn from(hash: ContentHash) -> Self {
        hash.0
    }
}

/// The hashes of files to look for in the caller's library.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ExistsRequest {
    /// Up to 1000; an empty list is allowed.
    #[schema(max_items = 1000)]
    pub hashes: Vec<ContentHash>,
}

/// Each hash of the request, in its order.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Existences {
    pub items: Vec<Existence>,
}

/// Whether the caller's library has a file.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Existence {
    pub hash: ContentHash,
    pub state: ExistenceState,
    /// The asset with that content, in the library or the trash; absent when
    /// `missing`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub asset_id: Option<String>,
}

/// Where a file is in the caller's library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExistenceState {
    Missing,
    Present,
    InTrash,
}

/// One action on several of the caller's assets.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct BulkRequest {
    /// Up to 1000, counted as sent; a repeated id counts once.
    #[schema(value_type = Vec<String>, max_items = 1000)]
    pub ids: Vec<Id>,
    pub action: BulkAction,
    /// The album, for `album_add` and `album_remove` only.
    #[serde(default)]
    #[schema(value_type = Option<String>, nullable = false)]
    pub album: Option<Id>,
}

/// What a bulk request does to each asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BulkAction {
    Favorite,
    Unfavorite,
    Archive,
    Unarchive,
    Trash,
    Restore,
    Purge,
    AlbumAdd,
    AlbumRemove,
}

/// The caller's albums.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct AlbumList {
    /// Last changed first.
    pub items: Vec<AlbumItem>,
}

/// An album as the list shows it. Its numbers count only assets that are not
/// in the trash.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct AlbumItem {
    pub id: String,
    pub name: String,
    pub owner: AlbumOwner,
    pub item_count: u32,
    /// The oldest local capture date-time, `YYYY-MM-DDTHH:MM:SS.sss`; absent
    /// when the album shows no asset.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub first_captured_at: Option<String>,
    /// The newest local capture date-time; absent like `first_captured_at`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub last_captured_at: Option<String>,
    /// The newest asset that has a thumbnail; absent when none has one yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub cover: Option<AlbumCover>,
    /// The last change (assets added or removed, renamed), RFC 3339 in UTC.
    pub changed_at: String,
    /// Whether the caller owns it.
    pub owned: bool,
}

/// Who owns an album.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct AlbumOwner {
    pub id: String,
    pub name: String,
}

/// An album's cover: an asset and its thumbnail's `v`.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct AlbumCover {
    pub asset_id: String,
    pub v: String,
}

/// A name for an album.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct AlbumName {
    /// Up to 200 characters, unique among the owner's albums ignoring case.
    pub name: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_64_lowercase_hex_digits_are_a_hash() {
        let hash = blake3::hash(b"kura");
        let text = hash.to_hex().to_string();
        let parsed: ContentHash = text.parse().expect("a hash");
        assert_eq!(parsed, ContentHash::from(hash));
        assert_eq!(parsed.as_str(), text);
        for wrong in [
            "",
            &text[1..],
            &format!("{text}0"),
            &text.to_uppercase(),
            &format!("{}g", &text[1..]),
        ] {
            assert_eq!(
                wrong.parse::<ContentHash>(),
                Err(ParseContentHashError),
                "{wrong:?}"
            );
        }
        assert_eq!(
            serde_json::to_string(&parsed).expect("serialize"),
            format!("\"{text}\"")
        );
        assert!(serde_json::from_str::<ContentHash>("\"abc\"").is_err());
    }

    #[test]
    fn an_answer_of_a_newer_server_is_still_read() {
        let body = r#"{ "errors": [{ "code": "asset.duplicate", "message": "m", "new": 1 }] }"#;
        let ErrorBody { errors } = serde_json::from_str(body).expect("read");
        assert_eq!(errors[0].code, "asset.duplicate");
        assert_eq!(errors[0].asset_id, None);
    }

    #[test]
    fn debug_never_shows_a_password_or_a_key() {
        let login = LoginRequest {
            user: "ana".to_owned(),
            password: "hunter2".to_owned(),
            kind: TokenKind::ApiKey,
            name: None,
        };
        let key = LoginKey {
            secret: "hunter2".to_owned(),
        };
        let shown = format!("{login:?} {key:?}");
        assert!(!shown.contains("hunter2"), "{shown}");
    }
}
