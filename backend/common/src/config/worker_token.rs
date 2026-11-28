use std::{fmt, fs, path::Path};

use super::{ConfigError, value};

/// Minimum length of a worker token: 32 random bytes written as hex, as
/// `openssl rand -hex 32` generates them.
const MIN_HEX_DIGITS: usize = 64;

/// The shared secret a worker kind uses on the worker API. `Debug` never
/// shows it.
/// It has no `==`: the worker API compares tokens in constant time.
#[derive(Clone)]
pub struct WorkerToken(String);

impl WorkerToken {
    /// Reads a token from `path`, the value of the config key `key`. Leading
    /// and trailing whitespace (the newline `openssl` writes) is ignored.
    ///
    /// # Errors
    ///
    /// Names `key` when the path is empty, the file cannot be read or its content is not at
    /// least 64 hexadecimal digits.
    pub fn read(key: &str, path: &Path) -> Result<Self, ConfigError> {
        value::path(key, path)?;
        let content = fs::read_to_string(path).map_err(|error| {
            ConfigError::invalid(key, format!("cannot read {}: {error}", path.display()))
        })?;
        Self::parse(key, content.trim())
    }

    fn parse(key: &str, token: &str) -> Result<Self, ConfigError> {
        if token.len() >= MIN_HEX_DIGITS && token.bytes().all(|b| b.is_ascii_hexdigit()) {
            Ok(Self(token.to_owned()))
        } else {
            Err(ConfigError::invalid(
                key,
                format!(
                    "the token must be at least {MIN_HEX_DIGITS} hexadecimal digits \
                     (generate one with `openssl rand -hex 32`)"
                ),
            ))
        }
    }

    /// The secret itself, to send or compare.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for WorkerToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WorkerToken(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = "0123456789abcdefABCDEF0123456789abcdef0123456789abcdef0123456789";

    #[test]
    fn accepts_64_hex_digits_or_more() {
        assert_eq!(VALID.len(), 64);
        assert!(WorkerToken::parse("k", VALID).is_ok(), "64 digits");
        assert!(
            WorkerToken::parse("k", &format!("{VALID}00")).is_ok(),
            "66 digits"
        );
    }

    #[test]
    fn refuses_short_or_non_hex_tokens() {
        for token in [
            "",
            &VALID[1..],
            &format!("{}g", &VALID[1..]),
            &format!("{VALID} x"),
        ] {
            let error = WorkerToken::parse("workers.codec.token_file", token).expect_err("invalid");
            assert!(
                error.to_string().starts_with("workers.codec.token_file: "),
                "input {token:?}: {error}"
            );
        }
    }

    #[test]
    fn debug_never_shows_the_secret() {
        let token = WorkerToken::parse("k", VALID).expect("valid token");
        assert!(
            !format!("{token:?}").contains(VALID),
            "token leaked in Debug"
        );
    }
}
