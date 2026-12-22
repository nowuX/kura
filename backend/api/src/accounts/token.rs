//! Token secrets and the session cookie. A token (session or API key) is a
//! 256-bit random secret; only its BLAKE3 hash is stored, so a stolen database
//! yields no usable token.

use std::fmt;

use common::config::PublicUrl;
use http::{HeaderMap, HeaderValue, header};

/// Cookie name over HTTPS: `__Host-` makes the browser require `Secure`,
/// `Path=/` and no `Domain`, so a sibling subdomain cannot plant one.
const SECURE_COOKIE: &str = "__Host-kura_session";
/// Cookie name over plain HTTP, where `Secure` and the prefix cannot work.
const PLAIN_COOKIE: &str = "kura_session";
/// The cookie outlives any session (400 days, the most browsers keep); the
/// server's expiry decides when a session ends.
const COOKIE_MAX_AGE_SECONDS: u64 = 400 * 24 * 60 * 60;

/// A token secret: 32 random bytes, written as 64 lowercase hex digits.
/// `Debug` never shows it.
#[derive(PartialEq, Eq)]
pub struct Secret([u8; 32]);

impl Secret {
    /// A new random secret from the operating system's generator.
    ///
    /// # Panics
    ///
    /// If the operating system has no randomness to give, which would make
    /// every token guessable.
    #[must_use]
    pub fn generate() -> Self {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).expect("the operating system provides random bytes");
        Self(bytes)
    }

    /// Reads a secret as a client sends it; anything else is `None`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() != 64 {
            return None;
        }
        let mut bytes = [0; 32];
        let (pairs, _) = text.as_bytes().as_chunks::<2>();
        for (byte, &[high, low]) in bytes.iter_mut().zip(pairs) {
            *byte = (hex_value(high)? << 4) | hex_value(low)?;
        }
        Some(Self(bytes))
    }

    /// The text given to the client, once.
    #[must_use]
    pub fn expose(&self) -> String {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        self.0
            .iter()
            .flat_map(|byte| [byte >> 4, byte & 0x0F])
            .map(|nibble| char::from(DIGITS[usize::from(nibble)]))
            .collect()
    }

    /// What the database stores and looks up.
    #[must_use]
    pub fn hash(&self) -> [u8; 32] {
        *blake3::hash(&self.0).as_bytes()
    }
}

/// Serializes a secret as the text given to the client, for the one answer
/// that shows it.
///
/// # Errors
///
/// Any error of the serializer.
pub fn serialize_exposed<S: serde::Serializer>(
    secret: &Secret,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&secret.expose())
}

/// The value of one hexadecimal digit, either case.
fn hex_value(digit: u8) -> Option<u8> {
    char::from(digit)
        .to_digit(16)
        .and_then(|value| u8::try_from(value).ok())
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// The session cookie's name for this instance.
#[must_use]
pub fn cookie_name(public_url: &PublicUrl) -> &'static str {
    if public_url.is_https() {
        SECURE_COOKIE
    } else {
        PLAIN_COOKIE
    }
}

/// `Set-Cookie` for a new session: `HttpOnly`, `SameSite=Lax`, `Path=/`, no
/// `Domain`, and `Secure` over HTTPS.
#[must_use]
pub fn session_cookie(public_url: &PublicUrl, secret: &Secret) -> HeaderValue {
    cookie(public_url, &secret.expose(), COOKIE_MAX_AGE_SECONDS)
}

/// `Set-Cookie` that removes the session cookie.
#[must_use]
pub fn clearing_cookie(public_url: &PublicUrl) -> HeaderValue {
    cookie(public_url, "", 0)
}

fn cookie(public_url: &PublicUrl, value: &str, max_age: u64) -> HeaderValue {
    let secure = if public_url.is_https() {
        "; Secure"
    } else {
        ""
    };
    let text = format!(
        "{}={value}; Max-Age={max_age}; Path=/; HttpOnly; SameSite=Lax{secure}",
        cookie_name(public_url)
    );
    HeaderValue::from_str(&text).expect("a cookie built from hex digits is a valid header")
}

/// The session cookie's value, if the request carries one.
#[must_use]
pub fn session_from_cookies<'a>(headers: &'a HeaderMap, public_url: &PublicUrl) -> Option<&'a str> {
    let name = cookie_name(public_url);
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| {
            let (key, value) = pair.trim().split_once('=')?;
            (key == name).then_some(value)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> PublicUrl {
        PublicUrl::parse(text).expect("valid public_url")
    }

    #[test]
    fn secrets_round_trip_as_hex() {
        let secret = Secret::generate();
        let text = secret.expose();
        assert_eq!(text.len(), 64);
        assert!(
            text.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        assert_eq!(Secret::parse(&text).map(|s| s.hash()), Some(secret.hash()));
        assert_ne!(Secret::generate(), secret, "random");
        assert_eq!(Secret::parse(&text), Some(secret));
    }

    #[test]
    fn malformed_secrets_are_refused() {
        let valid = Secret::generate().expose();
        for text in [
            "",
            &valid[1..],
            &format!("{valid}0"),
            &format!("{}g", &valid[1..]),
            &format!("{}é", &valid[2..]),
        ] {
            assert_eq!(Secret::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn debug_never_shows_the_secret() {
        let secret = Secret::generate();
        assert!(!format!("{secret:?}").contains(&secret.expose()));
    }

    #[test]
    fn cookies_follow_the_scheme() {
        let secret = Secret::generate();
        let https = session_cookie(&url("https://photos.example.com"), &secret);
        let https = https.to_str().expect("text");
        assert!(https.starts_with("__Host-kura_session="), "{https}");
        assert!(
            https.contains("; Secure")
                && https.contains("; HttpOnly")
                && https.contains("; SameSite=Lax")
        );
        assert!(
            https.contains("; Path=/") && !https.contains("Domain"),
            "{https}"
        );
        let http = session_cookie(&url("http://localhost:8080"), &secret);
        let http = http.to_str().expect("text");
        assert!(
            http.starts_with("kura_session=") && !http.contains("Secure"),
            "{http}"
        );
        let cleared = clearing_cookie(&url("https://photos.example.com"));
        assert!(cleared.to_str().expect("text").contains("Max-Age=0"));
    }

    #[test]
    fn the_session_is_read_from_the_cookie_header() {
        let public_url = url("https://photos.example.com");
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("theme=dark; __Host-kura_session=abc; x=y"),
        );
        assert_eq!(session_from_cookies(&headers, &public_url), Some("abc"));
        assert_eq!(
            session_from_cookies(&headers, &url("http://localhost")),
            None,
            "other name"
        );
    }
}
