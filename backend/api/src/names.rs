//! User, album and token names (design/api.md conventions, design/accounts.md,
//! design/data-model.md#albums): what is shown, and the key that compares it.

use caseless::Caseless;
use common::text::is_control_or_bidi;
use unicode_normalization::UnicodeNormalization;

use crate::error::ApiError;

/// The rules of one kind of name: its longest length and its error codes.
#[derive(Debug)]
pub struct NameRules {
    /// Longest name, in Unicode code points.
    max_chars: usize,
    invalid: (&'static str, &'static str),
    too_long: (&'static str, &'static str),
}

/// User names: 64 code points.
pub const USER: NameRules = NameRules {
    max_chars: 64,
    invalid: (
        "user.name_invalid",
        "The user name is empty or has forbidden characters",
    ),
    too_long: ("user.name_too_long", "The user name is too long"),
};

/// Album names: 200 code points.
pub const ALBUM: NameRules = NameRules {
    max_chars: 200,
    invalid: (
        "album.name_invalid",
        "The album name is empty or has forbidden characters",
    ),
    too_long: ("album.name_too_long", "The album name is too long"),
};

/// Token names (API key labels): 255 code points, since `kura-cli` sends the
/// hostname, of up to 253.
pub const TOKEN: NameRules = NameRules {
    max_chars: 255,
    invalid: (
        "token.name_invalid",
        "The key name is empty or has forbidden characters",
    ),
    too_long: ("token.name_too_long", "The key name is too long"),
};

/// A valid name: what is shown, and the key that compares it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    /// NFC and trimmed: shown as entered.
    pub display: String,
    /// NFC plus Unicode case folding, so "José" typed two ways, or "Straße"
    /// and "STRASSE", are one name.
    pub key: String,
}

impl Name {
    /// Checks a name in this order: NFC; control or bidirectional override
    /// characters refused; leading and trailing whitespace trimmed; empty
    /// refused; then the length. Refusing before trimming keeps a name with a
    /// control character at its end refused rather than silently cleaned.
    ///
    /// # Errors
    ///
    /// `400` with the `invalid` or `too_long` code of `rules`, naming `field`.
    pub fn parse(raw: &str, rules: &NameRules, field: &str) -> Result<Self, ApiError> {
        let invalid = || ApiError::bad_request(rules.invalid.0, rules.invalid.1).with_field(field);
        let normalized: String = raw.nfc().collect();
        if normalized.chars().any(is_control_or_bidi) {
            return Err(invalid());
        }
        let display = normalized.trim();
        if display.is_empty() {
            return Err(invalid());
        }
        if display.chars().count() > rules.max_chars {
            return Err(ApiError::bad_request(rules.too_long.0, rules.too_long.1).with_field(field));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn code(raw: &str, rules: &NameRules) -> Option<&'static str> {
        Name::parse(raw, rules, "name")
            .err()
            .map(|error| error.code())
    }

    #[test]
    fn names_are_trimmed_and_folded() {
        for rules in [&USER, &ALBUM, &TOKEN] {
            let name = Name::parse("  José  ", rules, "name").expect("valid");
            assert_eq!(name.display, "José");
            let decomposed = Name::parse("Jose\u{301}", rules, "name").expect("valid");
            assert_eq!(decomposed.display, "José", "NFC");
            assert_eq!(name.key, decomposed.key);
            let upper = Name::parse("STRASSE", rules, "name").expect("valid");
            let sharp = Name::parse("Straße", rules, "name").expect("valid");
            assert_eq!(upper.key, sharp.key, "full case folding");
        }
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
            assert_eq!(code(raw, &USER), Some("user.name_invalid"), "{raw:?}");
            assert_eq!(code(raw, &ALBUM), Some("album.name_invalid"), "{raw:?}");
        }
    }

    #[test]
    fn empty_names_are_invalid() {
        for raw in ["", "   ", "\u{3000}"] {
            assert_eq!(code(raw, &USER), Some("user.name_invalid"), "{raw:?}");
            assert_eq!(code(raw, &ALBUM), Some("album.name_invalid"), "{raw:?}");
        }
    }

    #[test]
    fn sign_ins_look_names_up_by_the_same_key() {
        let stored = Name::parse("José", &USER, "name").expect("valid");
        assert_eq!(
            lookup_key(" jose\u{301} ").as_deref(),
            Some(stored.key.as_str())
        );
        assert_eq!(lookup_key("  "), None);
    }

    #[test]
    fn the_length_counts_code_points() {
        assert_eq!(code(&"é".repeat(64), &USER), None);
        assert_eq!(code(&"é".repeat(65), &USER), Some("user.name_too_long"));
        assert_eq!(
            code(&format!("  {}  ", "a".repeat(64)), &USER),
            None,
            "trimmed first"
        );
        assert_eq!(code(&"é".repeat(200), &ALBUM), None);
        assert_eq!(code(&"é".repeat(201), &ALBUM), Some("album.name_too_long"));
        assert_eq!(
            code(&format!(" {} ", "a".repeat(200)), &ALBUM),
            None,
            "trimmed first"
        );
        assert_eq!(
            code(&"e\u{301}".repeat(200), &ALBUM),
            None,
            "counted after NFC"
        );
        assert_eq!(
            code(&"e\u{301}".repeat(201), &ALBUM),
            Some("album.name_too_long")
        );
    }

    #[test]
    fn forbidden_characters_are_refused_before_the_length() {
        let long = format!("{}\u{202E}", "a".repeat(300));
        assert_eq!(code(&long, &USER), Some("user.name_invalid"));
        assert_eq!(code(&long, &ALBUM), Some("album.name_invalid"));
    }

    #[test]
    fn the_field_is_named() {
        let error = Name::parse("", &ALBUM, "title").expect_err("empty");
        assert_eq!(error.field(), Some("title"));
    }
}
