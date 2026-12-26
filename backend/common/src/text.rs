//! Cleaning text that comes from files or clients before it is stored or
//! shown, and comparing names.

use caseless::Caseless;
use unicode_normalization::UnicodeNormalization;

/// Control characters (C0 and C1) and bidirectional override characters, which
/// could reach a terminal as escape sequences or disguise a name.
#[must_use]
pub fn is_control_or_bidi(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// The character itself, or `_` for one of [`is_control_or_bidi`].
#[must_use]
pub fn replace_control_or_bidi(c: char) -> char {
    if is_control_or_bidi(c) { '_' } else { c }
}

/// What compares user and album names: two are the same when their keys are.
/// It is NFC plus Unicode case folding, without the whitespace around, so
/// "José" typed two ways, or "Straße" and "STRASSE", are one name.
#[must_use]
pub fn name_key(name: &str) -> String {
    let name: String = name.nfc().collect();
    name.trim().chars().default_case_fold().nfc().collect()
}
