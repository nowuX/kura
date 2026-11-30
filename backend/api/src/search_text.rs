//! Text as search compares it (design/data-model.md, "Search columns").

use caseless::Caseless;
use unicode_normalization::UnicodeNormalization;
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

/// Unicode case folding, NFD, nonspacing marks removed, NFC: "jose" finds
/// "José". Columns and queries go through this same function.
#[must_use]
pub fn normalize(text: &str) -> String {
    text.chars()
        .default_case_fold()
        .nfd()
        .filter(|c| c.general_category() != GeneralCategory::NonspacingMark)
        .nfc()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_and_accents_are_ignored() {
        for text in ["José", "JOSÉ", "Jose\u{301}", "jose"] {
            assert_eq!(normalize(text), "jose", "input {text:?}");
        }
        assert_eq!(normalize("Straße.JPG"), "strasse.jpg");
        assert_eq!(normalize("İstanbul"), "istanbul");
    }

    #[test]
    fn spacing_marks_and_other_scripts_stay() {
        assert_eq!(normalize("写真 2024"), "写真 2024");
        assert_eq!(normalize("का"), "का", "a vowel sign that takes space");
    }
}
