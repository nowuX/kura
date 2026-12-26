//! Re-authentication (design/accounts.md#roles-and-re-authentication): the
//! current password asked for by the actions that would turn a stolen session
//! into wider access. Wrong ones wait and lock per user and client network,
//! apart from sign-ins, and five in a row revoke the token that sent them.

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

use common::id::Id;
use http::StatusCode;

use super::{
    auth::{Auth, now_ms, unauthorized},
    failed_sign_ins::{Key, PARALLEL_RETRY, Refusal, Subject, Table},
    password::store_rehash,
};
use crate::{
    access::Refused,
    app::AppState,
    error::{ApiError, run_to_end},
};

/// Wrong passwords in a row that revoke the token that sent them.
const WRONG_PER_TOKEN: u32 = 5;
/// Users and IPs with waits or locks, in total.
const KEYS_TOTAL: usize = 10_000;

/// Checks the acting user's current password, before a re-authenticated
/// action, and returns the stored hash it matches. Its waits and locks answer
/// before any password hashing.
///
/// # Errors
///
/// `401` when the token stopped being valid since the request was
/// authenticated, `403 auth.wrong_password` (the fifth in a row also revokes
/// the token), `429 auth.too_many_attempts`, `auth.locked` or `auth.busy`, or
/// `500 server.internal`.
pub async fn check_password(
    state: &AppState,
    auth: Auth,
    client: IpAddr,
    current_password: &str,
) -> Result<String, Refused> {
    // To the end even if the client goes away, so it always counts.
    let current_password = current_password.to_owned();
    run_to_end(check(state.clone(), auth, client, current_password)).await
}

async fn check(
    state: AppState,
    auth: Auth,
    client: IpAddr,
    current_password: String,
) -> Result<String, Refused> {
    let attempt = state
        .reauthentications()
        .begin(auth.user_id, auth.token_id, client, Instant::now())
        .map_err(ApiError::from)?;
    // Requests may be authenticated long before their body arrives: ones held
    // back must not buy guesses once the token is revoked.
    let valid = state
        .repository()
        .is_token_valid(auth.token_id, auth.user_id, now_ms())
        .await
        .map_err(ApiError::internal)?;
    if !valid {
        let response = unauthorized(auth.transport, state.public_url());
        return Err(Refused::Unauthorized(Box::new(response)));
    }
    let user = state
        .repository()
        .credentials(auth.user_id)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::internal("an authenticated user has no row"))?;
    let verification = state
        .hasher()
        .verify(&user.password_hash, &current_password)
        .await
        .map_err(ApiError::from)?;
    if verification.matches {
        attempt.succeeded();
        let stored = store_rehash(
            &state,
            auth.user_id,
            user.password_hash,
            &current_password,
            verification,
        );
        return Ok(stored.await?);
    }

    let failure = attempt.failed(Instant::now());
    if let Some(lock) = failure.locked_for {
        let minutes = lock.as_secs() / 60;
        tracing::warn!(name = %user.name, %client, minutes, "re-authentication locked");
    }
    if failure.revoke_token {
        let deleted = state
            .repository()
            .delete_token(auth.user_id, auth.token_id)
            .await;
        if let Err(error) = deleted {
            state.reauthentications().token_kept(auth.token_id);
            return Err(ApiError::internal(error).into());
        }
        state.tokens_ended(&[auth.token_id]);
        tracing::warn!(
            name = %user.name,
            %client,
            token = %auth.token_id,
            "a token was revoked after {WRONG_PER_TOKEN} wrong passwords in a row"
        );
    }
    Err(wrong_password().into())
}

/// `403 auth.wrong_password`.
#[must_use]
pub fn wrong_password() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "auth.wrong_password",
        "The current password is wrong",
    )
    .with_field("current_password")
}

/// The wrong passwords of re-authenticated actions in the running instance.
#[derive(Debug)]
pub struct Reauthentications {
    counts: Mutex<Counts>,
}

#[derive(Debug)]
struct Counts {
    /// The waits and locks, per user and IP.
    table: Table,
    /// Only the tokens being checked or with wrong passwords. Each leaves with
    /// a correct one or when it is revoked; one that expires stays until `api`
    /// restarts, a few bytes for each session that ended on a wrong password.
    tokens: HashMap<Id, TokenState>,
}

#[derive(Debug, Default)]
struct TokenState {
    /// Wrong passwords in a row.
    wrong: u32,
    /// A password check is running for it, or it is being revoked.
    checking: bool,
}

impl Default for Reauthentications {
    fn default() -> Self {
        Self::with_cap(KEYS_TOTAL)
    }
}

impl Reauthentications {
    fn with_cap(keys_total: usize) -> Self {
        Self {
            counts: Mutex::new(Counts {
                // An IP has one key per user, so only the total is capped.
                table: Table::new(usize::MAX, keys_total),
                tokens: HashMap::new(),
            }),
        }
    }

    /// Starts a password check for `user_id`, asked for by `token_id` from
    /// `client`, unless either is being checked already or must wait.
    ///
    /// # Errors
    ///
    /// The [`Refusal`] to answer, with nothing counted.
    pub fn begin(
        &self,
        user_id: Id,
        token_id: Id,
        client: IpAddr,
        now: Instant,
    ) -> Result<Attempt<'_>, Refusal> {
        let key = Key::new(Subject::User(user_id), client);
        let mut counts = self.lock();
        if counts
            .tokens
            .get(&token_id)
            .is_some_and(|token| token.checking)
        {
            return Err(Refusal::Wait(PARALLEL_RETRY));
        }
        counts.table.begin(&key, now)?;
        counts.tokens.entry(token_id).or_default().checking = true;
        Ok(Attempt {
            reauthentications: self,
            key,
            token_id,
            client,
            finished: false,
        })
    }

    /// Drops the count of a token that no longer exists.
    pub(crate) fn token_ended(&self, token_id: Id) {
        self.lock().tokens.remove(&token_id);
    }

    /// A token that could not be revoked takes checks again; its next wrong
    /// password asks for it again.
    fn token_kept(&self, token_id: Id) {
        if let Some(token) = self.lock().tokens.get_mut(&token_id) {
            token.checking = false;
        }
    }

    fn lock(&self) -> MutexGuard<'_, Counts> {
        self.counts.lock().expect("lock poisoned")
    }
}

/// What a wrong password brings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failure {
    /// It locked the user's re-authentication from that IP this long.
    pub locked_for: Option<Duration>,
    /// It was the fifth in a row for its token, which takes no other check
    /// until it is revoked.
    pub revoke_token: bool,
}

/// A password check in progress; its user and IP, and its token, take no other
/// meanwhile. Dropped without an outcome (hashing was busy or failed), it
/// counts nothing.
#[derive(Debug)]
pub struct Attempt<'a> {
    reauthentications: &'a Reauthentications,
    key: Key,
    token_id: Id,
    client: IpAddr,
    finished: bool,
}

impl Attempt<'_> {
    /// The password was wrong: counts it for the user and IP, and the token.
    #[must_use]
    pub fn failed(mut self, now: Instant) -> Failure {
        self.finished = true;
        let mut counts = self.reauthentications.lock();
        let locked_for = counts.table.fail(&self.key, self.client, now);
        // A token that ended meanwhile has nothing left to count.
        let revoke_token = counts.tokens.get_mut(&self.token_id).is_some_and(|token| {
            token.wrong = token.wrong.saturating_add(1);
            token.checking = token.wrong >= WRONG_PER_TOKEN;
            token.checking
        });
        Failure {
            locked_for,
            revoke_token,
        }
    }

    /// The password was right: the user and IP, and the token, start over.
    pub fn succeeded(mut self) {
        self.finished = true;
        let mut counts = self.reauthentications.lock();
        counts.table.succeed(&self.key);
        counts.tokens.remove(&self.token_id);
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let Ok(mut counts) = self.reauthentications.counts.lock() else {
            return;
        };
        counts.table.abandon(&self.key);
        if let Some(token) = counts.tokens.get_mut(&self.token_id) {
            token.checking = false;
            if token.wrong == 0 {
                counts.tokens.remove(&self.token_id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "203.0.113.7";

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("an address")
    }

    fn secs(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    /// One wrong password, which must be allowed.
    fn fail(
        limiter: &Reauthentications,
        user: Id,
        token: Id,
        client: &str,
        now: Instant,
    ) -> Failure {
        limiter
            .begin(user, token, ip(client), now)
            .unwrap_or_else(|refusal| panic!("{client} refused: {refusal:?}"))
            .failed(now)
    }

    fn refusal(limiter: &Reauthentications, user: Id, client: &str, now: Instant) -> Refusal {
        limiter
            .begin(user, Id::generate(), ip(client), now)
            .err()
            .unwrap_or_else(|| panic!("{client} was allowed"))
    }

    #[test]
    fn wrong_passwords_wait_then_lock_whatever_the_token() {
        let limiter = Reauthentications::default();
        let user = Id::generate();
        let mut now = Instant::now();
        for wait in [5, 30] {
            let failure = fail(&limiter, user, Id::generate(), HOME, now);
            assert_eq!(failure.locked_for, None);
            assert_eq!(
                refusal(&limiter, user, HOME, now),
                Refusal::Wait(secs(wait))
            );
            now += secs(wait);
        }
        let failure = fail(&limiter, user, Id::generate(), HOME, now);
        assert_eq!(failure.locked_for, Some(secs(15 * 60)));
        assert_eq!(
            refusal(&limiter, user, HOME, now),
            Refusal::Locked(secs(15 * 60)),
            "a fresh session does not reset it"
        );
        limiter
            .begin(user, Id::generate(), ip("198.51.100.1"), now)
            .expect("another IP");
    }

    #[test]
    fn a_correct_password_resets_the_key_and_the_token() {
        let limiter = Reauthentications::default();
        let (user, token) = (Id::generate(), Id::generate());
        let now = Instant::now();
        for n in 1..WRONG_PER_TOKEN {
            let failure = fail(&limiter, user, token, &format!("192.0.2.{n}"), now);
            assert!(!failure.revoke_token, "wrong password {n}");
        }
        limiter
            .begin(user, token, ip("192.0.2.1"), now + secs(5))
            .expect("the wait is over")
            .succeeded();
        for n in 1..WRONG_PER_TOKEN {
            let failure = fail(&limiter, user, token, &format!("198.51.100.{n}"), now);
            assert!(!failure.revoke_token, "wrong password {n} after the reset");
        }
        fail(&limiter, user, Id::generate(), "192.0.2.1", now + secs(5));
        assert_eq!(
            refusal(&limiter, user, "192.0.2.1", now + secs(5)),
            Refusal::Wait(secs(5)),
            "the first failure of that IP again"
        );
    }

    #[test]
    fn the_fifth_wrong_password_in_a_row_revokes_the_token_from_any_ip() {
        let limiter = Reauthentications::default();
        let (user, token) = (Id::generate(), Id::generate());
        let now = Instant::now();
        let revoked: Vec<bool> = (1..=5)
            .map(|n| fail(&limiter, user, token, &format!("192.0.2.{n}"), now).revoke_token)
            .collect();
        assert_eq!(revoked, [false, false, false, false, true]);
        assert_eq!(
            limiter
                .begin(user, token, ip("192.0.2.6"), now)
                .expect_err("while it is revoked"),
            Refusal::Wait(secs(1))
        );
        limiter.token_kept(token);
        assert!(
            fail(&limiter, user, token, "192.0.2.6", now).revoke_token,
            "asked for again when it could not be revoked"
        );
        limiter.token_ended(token);
        assert!(limiter.lock().tokens.is_empty(), "nothing is kept of it");
    }

    #[test]
    fn one_check_at_a_time_per_token_and_per_user_and_ip() {
        let limiter = Reauthentications::default();
        let (user, token) = (Id::generate(), Id::generate());
        let now = Instant::now();
        let attempt = limiter.begin(user, token, ip(HOME), now).expect("first");
        assert_eq!(
            limiter
                .begin(user, token, ip("198.51.100.1"), now)
                .expect_err("the same token from another IP"),
            Refusal::Wait(secs(1))
        );
        assert_eq!(
            refusal(&limiter, user, HOME, now),
            Refusal::Wait(secs(1)),
            "another token from the same IP"
        );
        drop(attempt);
        assert!(limiter.lock().tokens.is_empty(), "it left nothing");
        limiter
            .begin(user, token, ip(HOME), now)
            .expect("an attempt with no outcome counts nothing");
    }

    #[test]
    fn a_dropped_check_keeps_the_tokens_count() {
        let limiter = Reauthentications::default();
        let (user, token) = (Id::generate(), Id::generate());
        let now = Instant::now();
        for n in 1..WRONG_PER_TOKEN {
            fail(&limiter, user, token, &format!("192.0.2.{n}"), now);
        }
        drop(limiter.begin(user, token, ip(HOME), now).expect("allowed"));
        assert!(fail(&limiter, user, token, HOME, now).revoke_token);
    }

    #[test]
    fn a_token_that_ends_during_its_check_leaves_no_count() {
        let limiter = Reauthentications::default();
        let (user, token) = (Id::generate(), Id::generate());
        let now = Instant::now();
        let attempt = limiter.begin(user, token, ip(HOME), now).expect("allowed");
        limiter.token_ended(token);
        assert!(!attempt.failed(now).revoke_token);
        assert!(limiter.lock().tokens.is_empty());
    }

    #[test]
    fn no_user_can_block_another_behind_the_same_ip() {
        let limiter = Reauthentications::default();
        let now = Instant::now();
        // Past the 10 per IP and the 50 per /56 that would block sign-ins.
        for client in [HOME, "2001:db8:1:2::1"] {
            for _ in 0..60 {
                fail(&limiter, Id::generate(), Id::generate(), client, now);
            }
            limiter
                .begin(Id::generate(), Id::generate(), ip(client), now)
                .unwrap_or_else(|refusal| panic!("{client}: {refusal:?}"));
        }
    }

    #[test]
    fn ipv6_blocks_are_counted_per_user() {
        let limiter = Reauthentications::default();
        let user = Id::generate();
        let now = Instant::now();
        for n in 0..50 {
            let client = format!("2001:db8:0:{n:x}::1");
            fail(&limiter, user, Id::generate(), &client, now);
        }
        assert_eq!(
            refusal(&limiter, user, "2001:db8:0:ff::1", now),
            Refusal::Wait(secs(15 * 60)),
            "another /64 of the same /56"
        );
        limiter
            .begin(user, Id::generate(), ip("2001:db8:0:100::1"), now)
            .expect("another /56");
        limiter
            .begin(Id::generate(), Id::generate(), ip("2001:db8:0:ff::1"), now)
            .expect("another user");
        // Three more /56s bring the /48 to its 200.
        for n in 0..150 {
            let client = format!("2001:db8:0:{:x}::1", 0x100 * (n / 50 + 1) + n % 50);
            fail(&limiter, user, Id::generate(), &client, now);
        }
        assert_eq!(
            refusal(&limiter, user, "2001:db8:0:ff00::1", now),
            Refusal::Wait(secs(15 * 60)),
            "another /56 of the same /48"
        );
        limiter
            .begin(user, Id::generate(), ip("2001:db8:1::1"), now)
            .expect("another /48");
    }

    #[test]
    fn a_full_table_refuses_new_keys_and_keeps_live_waits() {
        let limiter = Reauthentications::with_cap(1);
        let user = Id::generate();
        let now = Instant::now();
        fail(&limiter, user, Id::generate(), HOME, now);
        assert_eq!(
            refusal(&limiter, Id::generate(), HOME, now),
            Refusal::Wait(secs(60))
        );
        assert_eq!(refusal(&limiter, user, HOME, now), Refusal::Wait(secs(5)));
        assert_eq!(limiter.lock().tokens.len(), 1, "a refusal leaves no token");
        limiter
            .begin(Id::generate(), Id::generate(), ip(HOME), now + secs(3605))
            .expect("the expired one goes first");
    }
}
