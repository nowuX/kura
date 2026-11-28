//! User names (design/accounts.md, design/api.md conventions).

use caseless::Caseless;
use unicode_normalization::UnicodeNormalization;

use crate::error::ApiError;

/// Longest user name, in Unicode code points.
const MAX_CHARS: usize = 64;

/// A valid user name: what is shown, and the key that compares it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserName {
    /// NFC and trimmed: shown as entered.
    pub display: String,
    /// NFC plus Unicode case folding, so "José" typed two ways, or "Straße"
    /// and "STRASSE", are one name.
    pub key: String,
}

impl UserName {
    /// Checks a name in this order: NFC; control or bidirectional override
    /// characters refused; leading and trailing whitespace trimmed; empty
    /// refused; then the length. Refusing before trimming keeps a name with a
    /// control character at its end refused rather than silently cleaned.
    ///
    /// # Errors
    ///
    /// `400 user.name_invalid` or `400 user.name_too_long`, naming `field`.
    pub fn parse(raw: &str, field: &str) -> Result<Self, ApiError> {
        let normalized: String = raw.nfc().collect();
        if normalized.chars().any(is_control_or_bidi) {
            return Err(invalid(field));
        }
        let display = normalized.trim();
        if display.is_empty() {
            return Err(invalid(field));
        }
        if display.chars().count() > MAX_CHARS {
            return Err(
                ApiError::bad_request("user.name_too_long", "The user name is too long")
                    .with_field(field),
            );
        }
        Ok(Self {
            display: display.to_owned(),
            key: fold(display),
        })
    }
}

/// The key a sign-in looks the user up by: the name as typed, NFC, trimmed
/// and folded like stored names, so padding or case cannot dodge a match.
/// `None` when nothing is left.
#[must_use]
pub fn lookup_key(raw: &str) -> Option<String> {
    let normalized: String = raw.nfc().collect();
    let trimmed = normalized.trim();
    (!trimmed.is_empty()).then(|| fold(trimmed))
}

/// The comparison key of an already trimmed name.
fn fold(name: &str) -> String {
    name.chars().default_case_fold().nfc().collect()
}

fn invalid(field: &str) -> ApiError {
    ApiError::bad_request(
        "user.name_invalid",
        "The user name is empty or has forbidden characters",
    )
    .with_field(field)
}

fn is_control_or_bidi(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(raw: &str) -> Option<&'static str> {
        UserName::parse(raw, "name").err().map(|error| error.code())
    }

    #[test]
    fn names_are_trimmed_and_folded() {
        let name = UserName::parse("  José  ", "name").expect("valid");
        assert_eq!(name.display, "José");
        let decomposed = UserName::parse("Jose\u{301}", "name").expect("valid");
        assert_eq!(decomposed.display, "José", "NFC");
        assert_eq!(name.key, decomposed.key);
        let upper = UserName::parse("STRASSE", "name").expect("valid");
        let sharp = UserName::parse("Straße", "name").expect("valid");
        assert_eq!(upper.key, sharp.key, "full case folding");
    }

    #[test]
    fn control_and_bidi_characters_are_refused_before_trimming() {
        for raw in [
            "\nAlice\t",
            "Al\u{1b}ice",
            "a\u{202E}b",
            "x\u{2066}",
            "a\u{85}",
        ] {
            assert_eq!(code(raw), Some("user.name_invalid"), "{raw:?}");
        }
    }

    #[test]
    fn empty_names_are_invalid() {
        for raw in ["", "   ", "\u{3000}"] {
            assert_eq!(code(raw), Some("user.name_invalid"), "{raw:?}");
        }
    }

    #[test]
    fn sign_ins_look_names_up_by_the_same_key() {
        let stored = UserName::parse("José", "name").expect("valid");
        assert_eq!(
            lookup_key(" jose\u{301} ").as_deref(),
            Some(stored.key.as_str())
        );
        assert_eq!(lookup_key("  "), None);
    }

    #[test]
    fn the_length_counts_code_points() {
        assert_eq!(code(&"é".repeat(64)), None);
        assert_eq!(code(&"é".repeat(65)), Some("user.name_too_long"));
        assert_eq!(
            code(&format!("  {}  ", "a".repeat(64))),
            None,
            "trimmed first"
        );
    }
}
