//! Passwords: the rule for new ones, and argon2id hashing bounded by a
//! semaphore so a flood of sign-ins costs time, never memory.

use std::{sync::Arc, time::Duration};

use argon2::{
    Algorithm, Argon2, Params, Version,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use common::id::Id;
use http::StatusCode;
use tokio::sync::Semaphore;

use crate::{app::AppState, error::ApiError};

/// Shortest password, in code points (NIST SP 800-63B-4, single factor).
const MIN_CHARS: usize = 15;
/// Longest password, keeping argon2id's cost bounded.
const MAX_CHARS: usize = 128;

/// OWASP's argon2id parameters, fixed by the release: 19 MiB, t=2, p=1.
const MEMORY_KIB: u32 = 19 * 1024;
const ITERATIONS: u32 = 2;
const PARALLELISM: u32 = 1;

/// How long a request waits for a hashing slot before `429 auth.busy`, and
/// the `retry_after` it gets then.
const WAIT: Duration = Duration::from_secs(2);
const RETRY_AFTER_SECONDS: u64 = 2;

/// The hash a sign-in for an unknown or inactive user verifies against, so it
/// takes as long as a wrong password for a real one. Made with the release's
/// parameters from a random password nobody knows.
pub const DUMMY_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$9Ka3nCn2Sur51ETRQpTdfg$jCea1/eL1L05AfXq/n51LUMjkJGvF3iYrRPIzbs2zRg";

/// Checks a new password (setup, changes, users the owner creates or resets).
/// Passwords are never trimmed.
///
/// # Errors
///
/// `400 user.password_too_short` or `400 user.password_too_long`, naming `field`.
pub fn check_new(password: &str, field: &str) -> Result<(), ApiError> {
    let chars = password.chars().count();
    if chars < MIN_CHARS {
        Err(
            ApiError::bad_request("user.password_too_short", "The password is too short")
                .with_field(field),
        )
    } else if chars > MAX_CHARS {
        Err(
            ApiError::bad_request("user.password_too_long", "The password is too long")
                .with_field(field),
        )
    } else {
        Ok(())
    }
}

/// The outcome of checking a password against a stored hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verification {
    pub matches: bool,
    /// A new hash with the release's parameters, when the password matched a
    /// hash made with other ones; the caller stores it in the same request.
    pub rehash: Option<String>,
}

/// Stores the rehash the correct `password` brought, if any, and returns the
/// hash stored now, or `current` when the password was changed meanwhile. When
/// it cannot store it, the request goes on and the next one tries again.
///
/// # Errors
///
/// `429 auth.busy` or `500 server.internal`, when another hash was stored
/// meanwhile and the password could not be checked against it.
pub async fn store_rehash(
    state: &AppState,
    user_id: Id,
    current: String,
    password: &str,
    verification: Verification,
) -> Result<String, ApiError> {
    let Some(rehash) = verification.rehash else {
        return Ok(current);
    };
    match state
        .repository()
        .replace_password_hash(user_id, &current, &rehash)
        .await
    {
        Ok(true) => Ok(rehash),
        // Another request stored its own rehash first, or a new password.
        Ok(false) => {
            let user = state
                .repository()
                .credentials(user_id)
                .await
                .map_err(ApiError::internal)?;
            let Some(user) = user else {
                return Ok(current);
            };
            let verification = state.hasher().verify(&user.password_hash, password).await?;
            Ok(if verification.matches {
                user.password_hash
            } else {
                current
            })
        }
        Err(error) => {
            tracing::warn!(%error, "could not store a rehashed password");
            Ok(current)
        }
    }
}

/// Why hashing did not happen.
#[derive(Debug, thiserror::Error)]
pub enum HashError {
    /// Every hashing slot stayed taken for the whole wait.
    #[error("password hashing is saturated")]
    Busy,
    #[error("password hashing failed: {0}")]
    Internal(String),
}

impl From<HashError> for ApiError {
    fn from(error: HashError) -> Self {
        match error {
            HashError::Busy => ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "auth.busy",
                "Too many sign-ins at once; try again shortly",
            )
            .with_retry_after(RETRY_AFTER_SECONDS),
            HashError::Internal(message) => ApiError::internal(message),
        }
    }
}

/// Hashes and verifies passwords, at most one per slot at a time.
#[derive(Debug, Clone)]
pub struct Hasher {
    slots: Arc<Semaphore>,
    wait: Duration,
}

impl Default for Hasher {
    /// One slot per physical core.
    fn default() -> Self {
        Self::new(num_cpus::get_physical().max(1), WAIT)
    }
}

impl Hasher {
    /// A hasher with `slots` concurrent hashes, each request waiting at most `wait`.
    #[must_use]
    pub fn new(slots: usize, wait: Duration) -> Self {
        Self {
            slots: Arc::new(Semaphore::new(slots)),
            wait,
        }
    }

    /// Hashes a password with the release's parameters.
    ///
    /// # Errors
    ///
    /// [`HashError::Busy`] when no slot frees up in time.
    pub async fn hash(&self, password: &str) -> Result<String, HashError> {
        let password = password.to_owned();
        self.run(move || hash_now(&password)).await
    }

    /// Checks a password against a stored PHC hash, with that hash's own
    /// parameters, and rehashes it with the same slot when they are not the
    /// release's.
    ///
    /// # Errors
    ///
    /// [`HashError::Busy`] when no slot frees up in time; a stored hash that
    /// does not parse is [`HashError::Internal`].
    pub async fn verify(&self, stored: &str, password: &str) -> Result<Verification, HashError> {
        let stored = stored.to_owned();
        let password = password.to_owned();
        self.run(move || {
            let parsed = PasswordHash::new(&stored)
                .map_err(|error| HashError::Internal(error.to_string()))?;
            let matches = match Argon2::default().verify_password(password.as_bytes(), &parsed) {
                Ok(()) => true,
                Err(argon2::password_hash::Error::PasswordInvalid) => false,
                // A stored hash the release cannot check is a bug, not a wrong password.
                Err(error) => return Err(HashError::Internal(error.to_string())),
            };
            let rehash = if matches && !uses_release_parameters(&parsed) {
                Some(hash_now(&password)?)
            } else {
                None
            };
            Ok(Verification { matches, rehash })
        })
        .await
    }

    /// Runs CPU-heavy hashing on the blocking pool while holding a slot.
    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, HashError> + Send + 'static,
    ) -> Result<T, HashError> {
        let permit = tokio::time::timeout(self.wait, Arc::clone(&self.slots).acquire_owned())
            .await
            .map_err(|_| HashError::Busy)?
            .map_err(|error| HashError::Internal(error.to_string()))?;
        tokio::task::spawn_blocking(move || {
            let result = work();
            drop(permit);
            result
        })
        .await
        .map_err(|error| HashError::Internal(error.to_string()))?
    }
}

fn release_hasher() -> Argon2<'static> {
    let params = Params::new(MEMORY_KIB, ITERATIONS, PARALLELISM, None)
        .expect("the release's argon2id parameters are valid");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

fn hash_now(password: &str) -> Result<String, HashError> {
    release_hasher()
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|error| HashError::Internal(error.to_string()))
}

fn uses_release_parameters(hash: &PasswordHash) -> bool {
    hash.algorithm == Algorithm::Argon2id.ident()
        && hash.version == Some(Version::V0x13.into())
        && Params::try_from(hash).is_ok_and(|params| {
            params.m_cost() == MEMORY_KIB
                && params.t_cost() == ITERATIONS
                && params.p_cost() == PARALLELISM
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_passwords_are_15_to_128_code_points() {
        let code = |password: &str| check_new(password, "password").err().map(|e| e.code());
        assert_eq!(code(&"a".repeat(14)), Some("user.password_too_short"));
        assert_eq!(code(&"a".repeat(15)), None);
        assert_eq!(code(&"🔑".repeat(15)), None, "code points, not bytes");
        assert_eq!(code(&"a".repeat(128)), None);
        assert_eq!(code(&"a".repeat(129)), Some("user.password_too_long"));
        assert_eq!(code("              x"), None, "never trimmed");
    }

    #[tokio::test]
    async fn hashes_verify_and_carry_the_release_parameters() {
        let hasher = Hasher::new(1, WAIT);
        let hash = hasher.hash("correct horse battery").await.expect("hash");
        assert!(
            hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
            "{hash}"
        );
        let right = hasher
            .verify(&hash, "correct horse battery")
            .await
            .expect("verify");
        assert_eq!(
            right,
            Verification {
                matches: true,
                rehash: None
            }
        );
        let wrong = hasher
            .verify(&hash, "wrong horse battery")
            .await
            .expect("verify");
        assert!(!wrong.matches);
    }

    #[tokio::test]
    async fn a_hash_with_other_parameters_is_rehashed_on_a_match() {
        let old_params = Params::new(8 * 1024, 1, 1, None).expect("params");
        let old = Argon2::new(Algorithm::Argon2id, Version::V0x13, old_params)
            .hash_password(b"correct horse battery")
            .expect("hash")
            .to_string();
        let hasher = Hasher::new(1, WAIT);
        let verification = hasher
            .verify(&old, "correct horse battery")
            .await
            .expect("verify");
        assert!(verification.matches);
        let new = verification.rehash.expect("a rehash");
        assert!(new.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"), "{new}");
        let wrong = hasher.verify(&old, "wrong").await.expect("verify");
        assert_eq!(wrong.rehash, None, "never rehash a wrong password");
    }

    #[test]
    fn the_dummy_hash_uses_the_release_parameters() {
        let parsed = PasswordHash::new(DUMMY_HASH).expect("a PHC string");
        assert!(uses_release_parameters(&parsed));
    }

    #[tokio::test]
    async fn a_saturated_hasher_answers_busy() {
        let hasher = Hasher::new(1, Duration::from_millis(20));
        let _taken = Arc::clone(&hasher.slots)
            .acquire_owned()
            .await
            .expect("permit");
        let result = hasher.hash("correct horse battery").await;
        assert!(matches!(result, Err(HashError::Busy)), "{result:?}");
        let error = ApiError::from(HashError::Busy);
        assert_eq!(error.code(), "auth.busy");
        assert_eq!(error.status(), StatusCode::TOO_MANY_REQUESTS);
        let response = axum::response::IntoResponse::into_response(error);
        assert_eq!(response.headers()[http::header::RETRY_AFTER], "2");
    }

    #[tokio::test]
    async fn a_stored_hash_it_cannot_check_is_an_internal_error() {
        let hasher = Hasher::new(1, WAIT);
        let result = hasher
            .verify("$argon2id$v=16$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaA", "x")
            .await;
        assert!(matches!(result, Err(HashError::Internal(_))), "{result:?}");
        let garbage = hasher.verify("not a hash", "x").await;
        assert!(
            matches!(garbage, Err(HashError::Internal(_))),
            "{garbage:?}"
        );
    }
}
