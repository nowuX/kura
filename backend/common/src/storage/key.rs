use std::fmt;

use serde::{Deserialize, Serialize};

use crate::id::Id;

/// Where a file lives, relative to the store root: `library/…`, `staging/…`,
/// `derived/…` or `exports/…`. A key never holds `.` or `..` components, an
/// empty component, a backslash or a NUL, so it can never leave its folder.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Key(String);

/// The top-level folders of the data layout.
const ROOTS: [&str; 4] = ["library", "staging", "derived", "exports"];

/// Why a stored string is not a valid key.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid storage key {0:?}")]
pub struct InvalidKey(String);

impl Key {
    /// Checks a key read back from the database or a job.
    ///
    /// # Errors
    ///
    /// [`InvalidKey`] when it does not start with a layout folder, or holds an
    /// empty, `.` or `..` component, a backslash or a NUL.
    pub fn parse(text: impl Into<String>) -> Result<Self, InvalidKey> {
        let text = text.into();
        let mut components = text.split('/');
        let root_ok = components.next().is_some_and(|root| ROOTS.contains(&root));
        let rest: Vec<&str> = components.collect();
        let rest_ok = !rest.is_empty()
            && rest
                .iter()
                .all(|c| !c.is_empty() && *c != "." && *c != ".." && !c.contains(['\\', '\0']));
        if root_ok && rest_ok {
            Ok(Self(text))
        } else {
            Err(InvalidKey(text))
        }
    }

    /// The key as stored.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The hash and extension in a derived file's name; `None` for any other key.
    #[must_use]
    pub fn derived_name(&self) -> Option<(&str, &str)> {
        if self.root() != "derived" {
            return None;
        }
        self.0.rsplit('/').next()?.split_once('.')
    }

    /// Checks a listing prefix: a layout folder alone (`staging`) or followed
    /// by safe components (`library/<user>`), with an optional trailing `/`.
    pub(crate) fn check_prefix(prefix: &str) -> Result<&str, InvalidKey> {
        let trimmed = prefix.trim_end_matches('/');
        let valid = ROOTS.contains(&trimmed) || Self::parse(trimmed).is_ok();
        if valid {
            Ok(trimmed)
        } else {
            Err(InvalidKey(prefix.to_owned()))
        }
    }

    /// The top-level folder: `library`, `staging`, `derived` or `exports`.
    pub(crate) fn root(&self) -> &str {
        self.0.split('/').next().unwrap_or_default()
    }

    /// A file in `staging/`, named by an opaque id.
    pub(crate) fn staging(id: Id) -> Self {
        Self(format!("staging/{id}"))
    }

    /// A derived file named by the BLAKE3 hex of its own bytes:
    /// `derived/<kind>/<h[0..2]>/<h>.<ext>`.
    pub(crate) fn derived(kind: DerivedKind, hash_hex: &str, extension: &str) -> Self {
        let shard = hash_hex.get(..2).unwrap_or(hash_hex);
        Self(format!(
            "derived/{}/{shard}/{hash_hex}.{extension}",
            kind.folder()
        ))
    }

    /// Built from parts the caller has already made safe.
    pub(crate) fn from_trusted(text: String) -> Self {
        debug_assert!(Self::parse(text.clone()).is_ok(), "unsafe key {text:?}");
        Self(text)
    }
}

impl std::str::FromStr for Key {
    type Err = InvalidKey;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl TryFrom<String> for Key {
    type Error = InvalidKey;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::parse(text)
    }
}

impl From<Key> for String {
    fn from(key: Key) -> Self {
        key.0
    }
}

impl AsRef<str> for Key {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The kinds of derived file, each in its own folder under `derived/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DerivedKind {
    Thumb,
    Preview,
}

impl DerivedKind {
    fn folder(self) -> &'static str {
        match self {
            Self::Thumb => "thumbs",
            Self::Preview => "previews",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_keys_parse() {
        for text in [
            "library/01936f5e-8c2a-7b3e-9f41-5d2c8a7e1b04/2026/2026-11-17/IMG_0001.jpg",
            "staging/01936f5e-8c2a-7b3e-9f41-5d2c8a7e1b04",
            "derived/thumbs/ab/abcdef.webp",
            "exports/x-2026-11-17/user.json",
        ] {
            assert_eq!(
                Key::parse(text).map(|k| k.as_str().to_owned()).as_deref(),
                Ok(text)
            );
        }
    }

    #[test]
    fn keys_that_could_escape_are_refused() {
        for text in [
            "",
            "library",
            "library/",
            "/library/a",
            "db/kura.sqlite",
            "library/../db/kura.sqlite",
            "library/a/./b",
            "library/a//b",
            "library/a\\b",
            "library/a\0b",
            "kura.toml",
        ] {
            assert!(Key::parse(text).is_err(), "input {text:?}");
        }
    }

    #[test]
    fn derived_keys_are_sharded_by_hash() {
        let key = Key::derived(DerivedKind::Preview, "c0ffee", "avif");
        assert_eq!(key.as_str(), "derived/previews/c0/c0ffee.avif");
        assert_eq!(key.derived_name(), Some(("c0ffee", "avif")));
        let original = Key::parse("library/u/2026/a.jpg").expect("valid");
        assert_eq!(original.derived_name(), None);
    }
}
