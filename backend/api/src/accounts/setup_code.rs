//! The one-time setup code: printed to the log while the instance has no
//! users, so only someone with access to the server can claim it.

use std::fmt;

/// 128 random bits, written as 32 lowercase hex digits. `Debug` never shows it.
pub struct SetupCode([u8; 16]);

impl SetupCode {
    /// A new random code.
    ///
    /// # Panics
    ///
    /// If the operating system has no randomness to give.
    #[must_use]
    pub fn generate() -> Self {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).expect("the operating system provides random bytes");
        Self(bytes)
    }

    /// The code as printed in the log.
    #[must_use]
    pub fn expose(&self) -> String {
        hex(&self.0)
    }

    /// Whether `input` is this code, compared in constant time. Surrounding
    /// spaces and the case of the letters do not matter.
    #[must_use]
    pub fn matches(&self, input: &str) -> bool {
        let input = input.trim().to_ascii_lowercase();
        let expected = self.expose();
        input.len() == expected.len()
            && input
                .bytes()
                .zip(expected.bytes())
                .fold(0_u8, |difference, (a, b)| {
                    difference | std::hint::black_box(a ^ b)
                })
                == 0
    }
}

impl fmt::Debug for SetupCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SetupCode(<redacted>)")
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0x0F])
        .map(|nibble| char::from(DIGITS[usize::from(nibble)]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_matches_itself_in_any_case() {
        let code = SetupCode::generate();
        let text = code.expose();
        assert_eq!(text.len(), 32);
        assert!(code.matches(&text));
        assert!(code.matches(&format!("  {}\n", text.to_uppercase())));
    }

    #[test]
    fn anything_else_does_not_match() {
        let code = SetupCode::generate();
        let text = code.expose();
        for input in [
            "",
            &text[1..],
            &format!("{text}0"),
            &SetupCode::generate().expose(),
        ] {
            assert!(!code.matches(input), "{input:?}");
        }
    }

    #[test]
    fn debug_never_shows_the_code() {
        let code = SetupCode::generate();
        assert!(!format!("{code:?}").contains(&code.expose()));
    }
}
