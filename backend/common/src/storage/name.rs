//! File names: the one stored and shown, and the portable one used in library keys.

use jiff::civil::Date;
use unicode_normalization::UnicodeNormalization;

use super::Key;
use crate::id::Id;

/// Longest file name in a key, in bytes: the limit of every common filesystem.
const MAX_NAME_BYTES: usize = 255;

/// Names Windows reserves, whatever their extension.
const RESERVED: [&str; 30] = [
    "CON", "PRN", "AUX", "NUL", "COM0", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
    "COM8", "COM9", "COM¹", "COM²", "COM³", "LPT0", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6",
    "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³",
];

/// The name stored in the database, shown in the UI and used for downloads:
/// the client's name in Unicode NFC, with control and bidirectional override
/// characters replaced by `_`, so an odd name never fails an upload and never
/// reaches a terminal as an escape sequence.
#[must_use]
pub fn stored_file_name(name: &str) -> String {
    name.nfc()
        .map(|c| if is_control_or_bidi(c) { '_' } else { c })
        .collect()
}

fn is_control_or_bidi(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Longest extension kept apart from the stem; anything longer is no real
/// extension and is cut with the rest of the name.
const MAX_EXTENSION_BYTES: usize = 32;

/// The portable copy of a stored name used in library keys, so the library can
/// be copied to any filesystem: no separators, `..`, control or reserved
/// characters, no leading dots, no trailing dots or spaces, no Windows reserved
/// name, at most 255 bytes, case preserved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortableName {
    stem: String,
    extension: Option<String>,
    /// Stands in for a stem with nothing left (`...`, `.jpg`).
    asset: Id,
}

impl PortableName {
    /// Builds it from a [`stored_file_name`].
    #[must_use]
    pub fn new(stored_name: &str, asset: Id) -> Self {
        let replaced = replace_unportable(stored_name);
        let replaced = replaced.trim_end_matches(['.', ' ']);
        let (stem, extension) = match replaced.rsplit_once('.') {
            Some((stem, extension)) if extension.len() <= MAX_EXTENSION_BYTES => {
                (stem.to_owned(), Some(extension.to_owned()))
            }
            _ => (replaced.to_owned(), None),
        };
        // `..` goes after the trim, so `...` leaves nothing rather than `_`.
        let stem = trim_stem(&trim_stem(&stem).replace("..", "_")).to_owned();
        Self {
            stem,
            extension: extension.filter(|e| !e.is_empty()),
            asset,
        }
    }

    /// The library key for this name with the clash suffix `n` (`IMG_0001_2.jpg`;
    /// none for 0): `library/<user id>/<YYYY>/<YYYY-MM-DD>/<name>`, from the
    /// local capture date.
    #[must_use]
    pub fn library_key(&self, user: Id, date: Date, n: u32) -> Key {
        Key::from_trusted(format!(
            "library/{user}/{:04}/{:04}-{:02}-{:02}/{}",
            date.year(),
            date.year(),
            date.month(),
            date.day(),
            self.with_suffix(n)
        ))
    }

    /// The file name with the clash suffix `n`, cut to 255 bytes at a character
    /// boundary, keeping the suffix and the extension.
    fn with_suffix(&self, n: u32) -> String {
        let suffix = if n == 0 {
            String::new()
        } else {
            format!("_{n}")
        };
        let extension = self
            .extension
            .as_ref()
            .map_or_else(String::new, |e| format!(".{e}"));
        let budget = MAX_NAME_BYTES - suffix.len() - extension.len();
        let mut stem = trim_stem(cut(&self.stem, budget)).to_owned();
        if stem.is_empty() {
            stem = self.asset.to_string();
        }
        if is_reserved(&stem) {
            let first_dot = stem.find('.').unwrap_or(stem.len());
            stem.insert(first_dot, '_');
        }
        format!("{stem}{suffix}{extension}")
    }
}

/// Separators, control characters and `\ : * ? " < > |` become `_`.
fn replace_unportable(name: &str) -> String {
    name.chars()
        .map(|c| {
            if is_control_or_bidi(c)
                || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// No hidden files (leading dots) and nothing Windows would drop (trailing dots or spaces).
fn trim_stem(stem: &str) -> &str {
    stem.trim_start_matches('.').trim_end_matches(['.', ' '])
}

/// Windows reserves `CON`, `con.tar` and the like: the part before the first dot decides.
fn is_reserved(stem: &str) -> bool {
    let first = stem.split('.').next().unwrap_or_default().trim_end();
    let first = first.to_uppercase();
    RESERVED.iter().any(|reserved| *reserved == first)
}

/// The longest prefix of `text` within `max` bytes that ends on a character boundary.
fn cut(text: &str, max: usize) -> &str {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn portable(name: &str) -> String {
        PortableName::new(&stored_file_name(name), Id::from_bytes([1; 16])).with_suffix(0)
    }

    const ID: &str = "01010101-0101-0101-0101-010101010101";

    #[test]
    fn stored_names_are_nfc_without_control_or_bidi() {
        assert_eq!(stored_file_name("Jose\u{301}.jpg"), "José.jpg");
        assert_eq!(stored_file_name("a\u{1b}[31mb\r\n.jpg"), "a_[31mb__.jpg");
        assert_eq!(stored_file_name("photo\u{202E}gpj.exe"), "photo_gpj.exe");
        assert_eq!(stored_file_name("x\u{85}y"), "x_y", "C1 control");
    }

    #[test]
    fn portable_names_replace_what_other_systems_refuse() {
        assert_eq!(portable("IMG_0001.jpg"), "IMG_0001.jpg");
        assert_eq!(
            portable("a/b\\c:d*e?f\"g<h>i|j.jpg"),
            "a_b_c_d_e_f_g_h_i_j.jpg"
        );
        assert_eq!(portable("../../.bashrc"), "___.bashrc");
        assert_eq!(portable("a..b.jpg"), "a_b.jpg");
        assert_eq!(
            portable("Ñandú Día.JPG"),
            "Ñandú Día.JPG",
            "case and accents kept"
        );
    }

    #[test]
    fn portable_names_are_never_hidden_or_trailing_dotted() {
        assert_eq!(portable(".hidden.jpg"), "hidden.jpg");
        assert_eq!(portable("name. .jpg"), "name.jpg");
        assert_eq!(portable("photo.jpg. "), "photo.jpg");
        assert_eq!(portable("trailing "), "trailing");
    }

    #[test]
    fn empty_names_take_the_asset_id() {
        assert_eq!(portable("..."), ID);
        assert_eq!(portable(""), ID);
        assert_eq!(portable(".jpg"), format!("{ID}.jpg"));
        assert_eq!(portable("   .jpg"), format!("{ID}.jpg"));
    }

    #[test]
    fn windows_reserved_names_get_a_suffix() {
        assert_eq!(portable("CON.jpg"), "CON_.jpg");
        assert_eq!(portable("nul"), "nul_");
        assert_eq!(portable("com1.tar.gz"), "com1_.tar.gz");
        assert_eq!(portable("LPT³.png"), "LPT³_.png");
        assert_eq!(portable("CONSOLE.jpg"), "CONSOLE.jpg");
    }

    #[test]
    fn long_names_are_cut_keeping_suffix_and_extension() {
        let name = PortableName::new(&format!("{}.jpg", "é".repeat(200)), Id::generate());
        let cut = name.with_suffix(12);
        assert!(cut.len() <= 255, "{} bytes", cut.len());
        assert!(cut.ends_with("é_12.jpg"), "{cut}");

        // No real extension is that long: it is cut with the rest.
        let huge_extension = PortableName::new(&format!("a.{}", "x".repeat(300)), Id::generate());
        let first = huge_extension.with_suffix(0);
        let second = huge_extension.with_suffix(1);
        assert_eq!(first.len(), 255);
        assert!(second.len() <= 255 && second.ends_with("x_1"), "{second}");
    }

    #[test]
    fn every_suffix_gives_a_distinct_name() {
        let name = PortableName::new(&"é".repeat(400), Id::generate());
        let names: std::collections::HashSet<String> =
            (0..20).map(|n| name.with_suffix(n)).collect();
        assert_eq!(names.len(), 20);
        assert!(names.iter().all(|n| n.len() <= 255), "{names:?}");
    }

    #[test]
    fn cutting_never_leaves_an_empty_stem() {
        let id = Id::from_bytes([1; 16]);
        // Only spaces fit in the budget before the extension.
        let spaces = PortableName::new(&format!("{}a.jpg", " ".repeat(260)), id);
        assert_eq!(spaces.with_suffix(0), format!("{ID}.jpg"));
        let trailing_dot = PortableName::new("photo.jpg. ", id);
        assert_eq!(trailing_dot.with_suffix(1), "photo_1.jpg");
    }

    #[test]
    fn clash_suffixes_go_before_the_extension() {
        let name = PortableName::new("IMG_0001.jpg", Id::generate());
        assert_eq!(name.with_suffix(1), "IMG_0001_1.jpg");
        let bare = PortableName::new("README", Id::generate());
        assert_eq!(bare.with_suffix(2), "README_2");
    }

    #[test]
    fn library_keys_follow_the_layout() {
        let user = Id::from_bytes([1; 16]);
        let name = PortableName::new("IMG.jpg", Id::generate());
        let key = name.library_key(user, jiff::civil::date(1826, 3, 7), 2);
        assert_eq!(
            key.as_str(),
            format!("library/{ID}/1826/1826-03-07/IMG_2.jpg")
        );
    }
}
