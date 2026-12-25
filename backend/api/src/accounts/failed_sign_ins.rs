//! Failed sign-in protection (design/accounts.md#failed-sign-ins): growing
//! waits and then locks per user name and client network, a limit per
//! network whatever the names, and one check at a time per key. Everything
//! lives in memory, so a flood of sign-ins writes nothing, and the answer is
//! known before any password hashing. [`super::reauthentication`] counts its
//! wrong passwords with the same table, per user instead of per name.

use std::{
    collections::{HashMap, HashSet, VecDeque, hash_map::Entry},
    net::{IpAddr, Ipv4Addr},
    sync::Mutex,
    time::{Duration, Instant},
};

use common::id::Id;
use http::StatusCode;

use crate::error::ApiError;

/// The waits after the first and the second failure of a key.
const WAITS: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(30)];
/// The third failure locks the key this long; each further lock doubles.
const FIRST_LOCK: Duration = Duration::from_mins(15);
const LONGEST_LOCK: Duration = Duration::from_hours(1);
/// A key is forgotten this long after its last wait or lock ends.
const FORGET_AFTER: Duration = Duration::from_hours(1);

/// Failures from one network, whatever the names, are counted over this
/// window; reaching the network's limit blocks it for [`NETWORK_BLOCK`].
const NETWORK_WINDOW: Duration = Duration::from_mins(15);
const NETWORK_BLOCK: Duration = Duration::from_mins(15);
/// Failures per window: per IPv4 address or IPv6 `/64` (the client's "IP"),
/// and per IPv6 `/56` and `/48`, since one attacker easily holds a `/48`.
const IP_LIMIT: usize = 10;
const SLASH_56_LIMIT: usize = 50;
const SLASH_48_LIMIT: usize = 200;

/// Keys per IP: above the 40 an hour the per-IP limit lets in.
const KEYS_PER_IP: usize = 64;
/// Keys in total.
const KEYS_TOTAL: usize = 38_000;
/// Networks one key counts in at most: an IPv6 `/64`, its `/56` and its `/48`.
const NETWORKS_PER_KEY: usize = 3;
/// What a refused new key is told when its IP or the table is full.
const FULL_RETRY: Duration = Duration::from_secs(60);
/// What a second attempt for a key already being checked is told, or one whose
/// network could reach its limit with the checks still running.
pub(super) const PARALLEL_RETRY: Duration = Duration::from_secs(1);
/// Expired entries are also swept at most this often while the table has room.
const SWEEP_EVERY: Duration = Duration::from_secs(60);
/// Two locks from one IP within this window are logged as a warning, once per window.
const SEVERAL_LOCKS_WINDOW: Duration = Duration::from_hours(1);

/// Why an attempt is refused before any password check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// `429 auth.too_many_attempts`: the key is waiting, its network is
    /// blocked, it is being checked already, or there is no room for it.
    Wait(Duration),
    /// `429 auth.locked`: the key is locked.
    Locked(Duration),
}

impl From<Refusal> for ApiError {
    fn from(refusal: Refusal) -> Self {
        let (code, message, remaining) = match refusal {
            Refusal::Wait(remaining) => (
                "auth.too_many_attempts",
                "Too many wrong passwords; try again later",
                remaining,
            ),
            Refusal::Locked(remaining) => (
                "auth.locked",
                "Locked after too many wrong passwords from this network",
                remaining,
            ),
        };
        ApiError::new(StatusCode::TOO_MANY_REQUESTS, code, message)
            .with_retry_after(whole_seconds(remaining))
    }
}

/// Seconds to wait, rounded up and at least one.
fn whole_seconds(duration: Duration) -> u64 {
    let seconds = duration.as_secs() + u64::from(duration.subsec_nanos() > 0);
    seconds.max(1)
}

/// The failed sign-ins of the running instance.
#[derive(Debug)]
pub struct FailedSignIns {
    table: Mutex<Table>,
}

impl Default for FailedSignIns {
    fn default() -> Self {
        Self::with_caps(KEYS_PER_IP, KEYS_TOTAL)
    }
}

impl FailedSignIns {
    fn with_caps(keys_per_ip: usize, keys_total: usize) -> Self {
        Self {
            table: Mutex::new(Table::new(keys_per_ip, keys_total)),
        }
    }

    /// Starts a password check for `name_key` (the folded name as typed)
    /// from `client`, unless the key or the client's network must wait.
    ///
    /// # Errors
    ///
    /// The [`Refusal`] to answer, with nothing counted.
    pub fn begin(
        &self,
        name_key: &str,
        client: IpAddr,
        now: Instant,
    ) -> Result<Attempt<'_>, Refusal> {
        let key = Key::new(Subject::Name(name_key.to_owned()), client);
        self.lock().begin(&key, now)?;
        Ok(Attempt {
            failed_sign_ins: self,
            key,
            client,
            finished: false,
        })
    }

    /// The names of `name_keys` locked now from at least one network. A mere
    /// wait is not a lock.
    #[must_use]
    pub fn locked_among<'a>(&self, name_keys: &HashSet<&'a str>, now: Instant) -> HashSet<&'a str> {
        // One pass over the table, whatever the number of names.
        self.lock()
            .keys
            .iter()
            .filter(|(_, state)| state.is_locked(now))
            .filter_map(|(key, _)| match &key.subject {
                Subject::Name(name) => name_keys.get(name.as_str()).copied(),
                Subject::User(_) => None,
            })
            .collect()
    }

    /// Clears every wait and lock of `name_key`, from any network. What the
    /// networks themselves count, whatever the names, stays.
    pub fn unlock(&self, name_key: &str) {
        let mut table = self.lock();
        let keys: Vec<Key> = table
            .keys
            .keys()
            .filter(|key| matches!(&key.subject, Subject::Name(name) if name == name_key))
            .cloned()
            .collect();
        for key in keys {
            table.reset(&key);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Table> {
        self.table.lock().expect("lock poisoned")
    }
}

/// A password check in progress; its key takes no other attempt meanwhile.
/// Dropped without an outcome (hashing was busy or failed), it counts nothing.
#[derive(Debug)]
pub struct Attempt<'a> {
    failed_sign_ins: &'a FailedSignIns,
    key: Key,
    client: IpAddr,
    finished: bool,
}

impl Attempt<'_> {
    /// The password was wrong, or the user cannot sign in: counts a failure.
    pub fn failed(mut self, now: Instant) {
        self.finished = true;
        let mut table = self.failed_sign_ins.lock();
        if let Some(lock) = table.fail(&self.key, self.client, now)
            && let Subject::Name(name) = &self.key.subject
        {
            let minutes = lock.as_secs() / 60;
            tracing::warn!(%name, client = %self.client, minutes, "sign-in locked");
            table.note_lock(name, self.client, now);
        }
    }

    /// The password was right: the key starts over.
    pub fn succeeded(mut self) {
        self.finished = true;
        self.failed_sign_ins.lock().succeed(&self.key);
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        if !self.finished
            && let Ok(mut table) = self.failed_sign_ins.table.lock()
        {
            table.abandon(&self.key);
        }
    }
}

/// Whose password is being checked.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Subject {
    /// A sign-in: a user name as typed, folded, whether or not it exists.
    Name(String),
    /// A re-authentication: the user who made the request.
    User(Id),
}

/// A subject from one IP: what waits and locks.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Key {
    subject: Subject,
    ip: Network,
}

impl Key {
    pub(super) fn new(subject: Subject, client: IpAddr) -> Self {
        Self {
            subject,
            ip: ip_network(client),
        }
    }

    /// `network` as this key counts in it: with every name for a sign-in,
    /// apart for each user for a re-authentication.
    fn scoped(&self, network: Network) -> ScopedNetwork {
        let user = match self.subject {
            Subject::Name(_) => None,
            Subject::User(user) => Some(user),
        };
        ScopedNetwork { user, network }
    }

    /// Every network limit the key's failures count in. A re-authentication
    /// has none for its IP, which its own waits and locks already cover.
    fn limits(&self) -> Vec<(ScopedNetwork, usize)> {
        let mut limits = Vec::with_capacity(NETWORKS_PER_KEY);
        if matches!(self.subject, Subject::Name(_)) {
            limits.push((self.scoped(self.ip), IP_LIMIT));
        }
        if let Network::V6 { prefix, .. } = self.ip {
            limits.push((self.scoped(Network::v6(prefix, 56)), SLASH_56_LIMIT));
            limits.push((self.scoped(Network::v6(prefix, 48)), SLASH_48_LIMIT));
        }
        limits
    }
}

/// A network, and the only user it is counted for, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ScopedNetwork {
    user: Option<Id>,
    network: Network,
}

/// An IPv4 address, or an IPv6 prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Network {
    V4(Ipv4Addr),
    V6 { prefix: u128, len: u8 },
}

impl Network {
    fn v6(bits: u128, len: u8) -> Self {
        let mask = u128::MAX << (128 - u32::from(len));
        Self::V6 {
            prefix: bits & mask,
            len,
        }
    }
}

/// The client's "IP": its IPv4 address, or its IPv6 `/64`.
fn ip_network(client: IpAddr) -> Network {
    match client.to_canonical() {
        IpAddr::V4(address) => Network::V4(address),
        IpAddr::V6(address) => Network::v6(address.to_bits(), 64),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Wait,
    Lock,
}

#[derive(Debug, Clone, Copy)]
struct Block {
    until: Instant,
    kind: BlockKind,
}

/// One key's failures.
#[derive(Debug, Default)]
struct KeyState {
    /// Failures before its first lock.
    failures: usize,
    /// Locks so far; once locked, every failure locks again.
    locks: u32,
    /// The current or last wait or lock.
    block: Option<Block>,
    /// A password check is running for it.
    checking: bool,
}

impl KeyState {
    /// When it is forgotten: an hour after its last wait or lock ends.
    fn expires_at(&self) -> Option<Instant> {
        self.block.map(|block| block.until + FORGET_AFTER)
    }

    fn is_expired(&self, now: Instant) -> bool {
        !self.checking && self.expires_at().is_none_or(|at| now >= at)
    }

    fn is_locked(&self, now: Instant) -> bool {
        self.block
            .is_some_and(|block| block.kind == BlockKind::Lock && now < block.until)
    }

    /// Counts a failure at `now` and returns the wait or lock it brings.
    fn fail(&mut self, now: Instant) -> Block {
        let block = if self.locks == 0 && self.failures < WAITS.len() {
            let wait = WAITS[self.failures];
            self.failures += 1;
            Block {
                until: now + wait,
                kind: BlockKind::Wait,
            }
        } else {
            let lock = FIRST_LOCK
                .checked_mul(2_u32.saturating_pow(self.locks))
                .map_or(LONGEST_LOCK, |lock| lock.min(LONGEST_LOCK));
            self.locks = self.locks.saturating_add(1);
            Block {
                until: now + lock,
                kind: BlockKind::Lock,
            }
        };
        self.block = Some(block);
        block
    }
}

/// One network's recent failures: of every name, or of one user.
#[derive(Debug, Default)]
struct NetworkState {
    /// Failures within the window, oldest first, at most the limit.
    failures: VecDeque<Instant>,
    blocked_until: Option<Instant>,
    /// Keys from it in the table (only for an IP).
    keys: usize,
    /// Password checks running that its limit counts.
    checking: usize,
    /// The names it locked recently, and when (only for an IP).
    locked_names: Vec<(String, Instant)>,
    /// When it was last warned about for locking several names.
    warned_at: Option<Instant>,
}

impl NetworkState {
    /// When nothing about it matters any more; `None` while its keys or checks
    /// hold it, and when it has nothing with a time.
    fn expires_at(&self) -> Option<Instant> {
        if self.is_held() {
            return None;
        }
        [
            self.blocked_until,
            self.failures.back().map(|at| *at + NETWORK_WINDOW),
            self.locked_names
                .iter()
                .map(|(_, at)| *at + SEVERAL_LOCKS_WINDOW)
                .max(),
            self.warned_at.map(|at| at + SEVERAL_LOCKS_WINDOW),
        ]
        .into_iter()
        .flatten()
        .max()
    }

    fn is_held(&self) -> bool {
        self.keys > 0 || self.checking > 0
    }

    fn is_expired(&self, now: Instant) -> bool {
        !self.is_held() && self.expires_at().is_none_or(|at| now >= at)
    }

    /// Whether the checks running would reach `limit` if they all failed.
    fn could_reach(&self, limit: usize, now: Instant) -> bool {
        let recent = self
            .failures
            .iter()
            .filter(|at| now < **at + NETWORK_WINDOW)
            .count();
        recent + self.checking >= limit
    }

    fn blocked(&self, now: Instant) -> Option<Duration> {
        self.blocked_until
            .and_then(|until| until.checked_duration_since(now))
            .filter(|remaining| !remaining.is_zero())
    }

    /// Counts a failure; returns whether it blocked the network.
    fn fail(&mut self, now: Instant, limit: usize) -> bool {
        while self
            .failures
            .front()
            .is_some_and(|at| now >= *at + NETWORK_WINDOW)
        {
            self.failures.pop_front();
        }
        self.failures.push_back(now);
        if self.failures.len() < limit {
            return false;
        }
        self.failures.clear();
        self.blocked_until = Some(now + NETWORK_BLOCK);
        true
    }
}

/// The waits, locks and blocks of one kind of password check.
#[derive(Debug)]
pub(super) struct Table {
    keys: HashMap<Key, KeyState>,
    networks: HashMap<ScopedNetwork, NetworkState>,
    keys_per_ip: usize,
    keys_total: usize,
    last_sweep: Option<Instant>,
    /// The earliest time an entry may have expired, so a full table only
    /// sweeps when that can free something.
    next_expiry: Option<Instant>,
}

impl Table {
    pub(super) fn new(keys_per_ip: usize, keys_total: usize) -> Self {
        Self {
            keys: HashMap::new(),
            networks: HashMap::new(),
            keys_per_ip,
            keys_total,
            last_sweep: None,
            next_expiry: None,
        }
    }

    /// Starts a check for `key`, or says why it must wait. It ends with
    /// [`Self::fail`], [`Self::succeed`] or [`Self::abandon`].
    pub(super) fn begin(&mut self, key: &Key, now: Instant) -> Result<(), Refusal> {
        let full = self.keys.len() >= self.keys_total;
        let sweep_due = self.last_sweep.is_none_or(|at| now >= at + SWEEP_EVERY);
        if (full || sweep_due) && self.next_expiry.is_some_and(|at| now >= at) {
            self.sweep(now);
        }

        if let Some(state) = self.keys.get(key)
            && !state.is_expired(now)
        {
            if state.checking {
                return Err(Refusal::Wait(PARALLEL_RETRY));
            }
            if let Some(block) = state.block
                && let Some(remaining) = block.until.checked_duration_since(now)
                && !remaining.is_zero()
            {
                return Err(match block.kind {
                    BlockKind::Wait => Refusal::Wait(remaining),
                    BlockKind::Lock => Refusal::Locked(remaining),
                });
            }
        }
        let limits = key.limits();
        let blocked = limits
            .iter()
            .filter_map(|(network, _)| self.networks.get(network)?.blocked(now))
            .max();
        if let Some(remaining) = blocked {
            return Err(Refusal::Wait(remaining));
        }
        // Checks at once from one network cannot buy guesses past its limit.
        if limits.iter().any(|(network, limit)| {
            self.networks
                .get(network)
                .is_some_and(|state| state.could_reach(*limit, now))
        }) {
            return Err(Refusal::Wait(PARALLEL_RETRY));
        }

        let ip = key.scoped(key.ip);
        if let Some(state) = self.keys.get_mut(key) {
            if state.is_expired(now) {
                *state = KeyState::default();
            }
            state.checking = true;
        } else {
            if !self.has_room(ip, now) {
                return Err(Refusal::Wait(FULL_RETRY));
            }
            self.keys.insert(
                key.clone(),
                KeyState {
                    checking: true,
                    ..KeyState::default()
                },
            );
            self.networks.entry(ip).or_default().keys += 1;
        }
        for (network, _) in limits {
            self.networks.entry(network).or_default().checking += 1;
        }
        Ok(())
    }

    /// Whether a new key from `ip` fits, sweeping expired entries first when
    /// it does not.
    fn has_room(&mut self, ip: ScopedNetwork, now: Instant) -> bool {
        let fits = |table: &Self| {
            table.keys.len() < table.keys_total
                // Networks outlive the keys a right password clears.
                && table.networks.len() < table.keys_total.saturating_mul(NETWORKS_PER_KEY)
                && table
                    .networks
                    .get(&ip)
                    .is_none_or(|network| network.keys < table.keys_per_ip)
        };
        if fits(self) {
            return true;
        }
        if self.next_expiry.is_some_and(|at| now >= at) {
            self.sweep(now);
        }
        fits(self)
    }

    /// Counts a failure; returns how long it locked the key, if it did.
    pub(super) fn fail(&mut self, key: &Key, client: IpAddr, now: Instant) -> Option<Duration> {
        self.end_check(key);
        let state = self.keys.get_mut(key)?;
        let block = state.fail(now);
        let expires_at = state.expires_at();
        self.note_expiry(expires_at);

        for (scoped, limit) in key.limits() {
            let state = self.networks.entry(scoped).or_default();
            if state.fail(now, limit) {
                let ScopedNetwork { user, network } = scoped;
                let user = user.map(tracing::field::display);
                tracing::warn!(user, %client, ?network, "too many wrong passwords from this network; blocked");
            }
            let expires_at = state.expires_at();
            self.note_expiry(expires_at);
        }
        (block.kind == BlockKind::Lock).then(|| block.until - now)
    }

    /// Logs a warning when the client's IP has locked several names within the
    /// window, at most once per window.
    fn note_lock(&mut self, name: &str, client: IpAddr, now: Instant) {
        let ip = ScopedNetwork {
            user: None,
            network: ip_network(client),
        };
        let network = self.networks.entry(ip).or_default();
        network
            .locked_names
            .retain(|(locked, at)| now < *at + SEVERAL_LOCKS_WINDOW && locked != name);
        network.locked_names.push((name.to_owned(), now));
        let warned_recently = network
            .warned_at
            .is_some_and(|at| now < at + SEVERAL_LOCKS_WINDOW);
        if network.locked_names.len() >= 2 && !warned_recently {
            network.warned_at = Some(now);
            let names = network.locked_names.len();
            tracing::warn!(%client, names, "one IP locked several user names within an hour");
        }
    }

    /// The password was right: the key starts over.
    pub(super) fn succeed(&mut self, key: &Key) {
        self.end_check(key);
        self.remove(key);
    }

    /// The key's check is over, whatever its outcome.
    fn end_check(&mut self, key: &Key) {
        if let Some(state) = self.keys.get_mut(key) {
            state.checking = false;
        }
        for (network, _) in key.limits() {
            if let Some(state) = self.networks.get_mut(&network) {
                state.checking = state.checking.saturating_sub(1);
            }
        }
    }

    /// Starts the key over. One being checked stays, so that it still takes no
    /// other check, and its failure counts as the first.
    fn reset(&mut self, key: &Key) {
        match self.keys.get_mut(key) {
            Some(state) if state.checking => {
                *state = KeyState {
                    checking: true,
                    ..KeyState::default()
                };
            }
            _ => self.remove(key),
        }
    }

    /// A check that ended without an outcome: a key it created leaves again.
    pub(super) fn abandon(&mut self, key: &Key) {
        self.end_check(key);
        match self.keys.get(key) {
            Some(state) if state.block.is_some() => self.release_networks(key),
            _ => self.remove(key),
        }
    }

    fn remove(&mut self, key: &Key) {
        if self.keys.remove(key).is_some()
            && let Some(ip) = self.networks.get_mut(&key.scoped(key.ip))
        {
            ip.keys = ip.keys.saturating_sub(1);
        }
        self.release_networks(key);
    }

    /// The networks `key` counts in leave the table when nothing else is known
    /// of them, since no expiry would ever sweep them.
    fn release_networks(&mut self, key: &Key) {
        let ip = key.scoped(key.ip);
        for network in key
            .limits()
            .into_iter()
            .map(|(network, _)| network)
            .chain([ip])
        {
            if let Entry::Occupied(entry) = self.networks.entry(network) {
                let state = entry.get();
                let expires_at = state.expires_at();
                if !state.is_held() && expires_at.is_none() {
                    entry.remove();
                }
                self.note_expiry(expires_at);
            }
        }
    }

    fn note_expiry(&mut self, at: Option<Instant>) {
        if let Some(at) = at {
            self.next_expiry = Some(self.next_expiry.map_or(at, |next| next.min(at)));
        }
    }

    /// Removes every expired key and network.
    fn sweep(&mut self, now: Instant) {
        self.last_sweep = Some(now);
        let Self { keys, networks, .. } = self;
        keys.retain(|key, state| {
            let keep = !state.is_expired(now);
            if !keep && let Entry::Occupied(mut network) = networks.entry(key.scoped(key.ip)) {
                network.get_mut().keys = network.get().keys.saturating_sub(1);
            }
            keep
        });
        networks.retain(|_, network| !network.is_expired(now));
        self.next_expiry = self
            .keys
            .values()
            .filter_map(KeyState::expires_at)
            .chain(self.networks.values().filter_map(NetworkState::expires_at))
            .min();
    }
}

#[cfg(test)]
mod tests {
    use std::{io, sync::Arc};

    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("an address")
    }

    const HOME: &str = "203.0.113.7";

    /// Fails once for `name` from `client` at `now`, which must be allowed.
    fn fail(limiter: &FailedSignIns, name: &str, client: &str, now: Instant) {
        limiter
            .begin(name, ip(client), now)
            .unwrap_or_else(|refusal| panic!("{name} from {client} refused: {refusal:?}"))
            .failed(now);
    }

    fn refusal(limiter: &FailedSignIns, name: &str, client: &str, now: Instant) -> Refusal {
        limiter
            .begin(name, ip(client), now)
            .err()
            .unwrap_or_else(|| panic!("{name} from {client} was allowed"))
    }

    fn secs(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    #[test]
    fn failures_wait_5_s_then_30_s_then_lock_for_15_minutes() {
        let limiter = FailedSignIns::default();
        let t0 = Instant::now();
        fail(&limiter, "ana", HOME, t0);
        assert_eq!(refusal(&limiter, "ana", HOME, t0), Refusal::Wait(secs(5)));
        assert_eq!(
            refusal(&limiter, "ana", HOME, t0 + secs(4)),
            Refusal::Wait(secs(1)),
            "the wait counts from the failure"
        );
        let t1 = t0 + secs(5);
        fail(&limiter, "ana", HOME, t1);
        assert_eq!(refusal(&limiter, "ana", HOME, t1), Refusal::Wait(secs(30)));
        let t2 = t1 + secs(30);
        fail(&limiter, "ana", HOME, t2);
        assert_eq!(
            refusal(&limiter, "ana", HOME, t2),
            Refusal::Locked(secs(15 * 60))
        );
        limiter
            .begin("ana", ip(HOME), t2 + secs(15 * 60))
            .expect("the lock is over");
    }

    #[test]
    fn after_a_lock_each_failure_locks_again_for_twice_as_long_up_to_an_hour() {
        let limiter = FailedSignIns::default();
        let mut now = Instant::now();
        for wait in [5, 30] {
            fail(&limiter, "ana", HOME, now);
            now += secs(wait);
        }
        for minutes in [15, 30, 60, 60] {
            fail(&limiter, "ana", HOME, now);
            assert_eq!(
                refusal(&limiter, "ana", HOME, now),
                Refusal::Locked(secs(minutes * 60)),
                "a lock of {minutes} minutes"
            );
            now += secs(minutes * 60);
        }
    }

    #[test]
    fn a_key_is_forgotten_an_hour_after_its_last_wait_or_lock_ends() {
        let limiter = FailedSignIns::default();
        let mut now = Instant::now();
        for wait in [5, 30, 15 * 60] {
            fail(&limiter, "ana", HOME, now);
            now += secs(wait);
        }
        // Just under an hour after the lock ended: still remembered.
        fail(&limiter, "ana", HOME, now + secs(59 * 60));
        let lock = refusal(&limiter, "ana", HOME, now + secs(59 * 60));
        assert_eq!(lock, Refusal::Locked(secs(30 * 60)), "the lock doubled");

        let later = now + secs(59 * 60) + secs(30 * 60) + FORGET_AFTER;
        fail(&limiter, "ana", HOME, later);
        assert_eq!(
            refusal(&limiter, "ana", HOME, later),
            Refusal::Wait(secs(5)),
            "forgotten: the first failure again"
        );
    }

    #[test]
    fn a_correct_password_resets_the_key() {
        let limiter = FailedSignIns::default();
        let t0 = Instant::now();
        fail(&limiter, "ana", HOME, t0);
        let t1 = t0 + secs(5);
        limiter
            .begin("ana", ip(HOME), t1)
            .expect("the wait is over")
            .succeeded();
        fail(&limiter, "ana", HOME, t1);
        assert_eq!(refusal(&limiter, "ana", HOME, t1), Refusal::Wait(secs(5)));
    }

    #[test]
    fn a_name_is_locked_while_any_of_its_keys_is() {
        let limiter = FailedSignIns::default();
        let names = HashSet::from(["ana", "bea", "eva"]);
        let locked = |now| {
            let mut locked: Vec<&str> = limiter.locked_among(&names, now).into_iter().collect();
            locked.sort_unstable();
            locked
        };
        let t0 = Instant::now();
        // "zoe" is locked too, but nobody asks for it.
        for name in ["ana", "zoe"] {
            fail(&limiter, name, HOME, t0);
            fail(&limiter, name, HOME, t0 + secs(5));
        }
        fail(&limiter, "bea", HOME, t0);
        fail(&limiter, "ana", "198.51.100.1", t0);
        assert_eq!(locked(t0 + secs(5)), [""; 0], "waits are not locks");
        let t1 = t0 + secs(35);
        for name in ["ana", "zoe"] {
            fail(&limiter, name, HOME, t1);
        }
        assert_eq!(locked(t1), ["ana"], "from one of its two networks");
        assert_eq!(locked(t1 + secs(15 * 60 - 1)), ["ana"]);
        assert_eq!(locked(t1 + secs(15 * 60)), [""; 0], "the lock is over");
    }

    #[test]
    fn unlocking_starts_every_key_of_the_name_over() {
        let limiter = FailedSignIns::default();
        let t0 = Instant::now();
        let mut now = t0;
        for wait in [5, 30, 0] {
            fail(&limiter, "ana", HOME, now);
            now += secs(wait);
        }
        fail(&limiter, "ana", "198.51.100.1", now);
        fail(&limiter, "bea", HOME, now);
        limiter.unlock("ana");
        for client in [HOME, "198.51.100.1"] {
            fail(&limiter, "ana", client, now);
            assert_eq!(
                refusal(&limiter, "ana", client, now),
                Refusal::Wait(secs(5)),
                "the first failure again from {client}"
            );
        }
        assert_eq!(
            refusal(&limiter, "bea", HOME, now),
            Refusal::Wait(secs(5)),
            "another name still waits"
        );
        limiter.unlock("nobody");
    }

    #[test]
    fn unlocking_during_a_check_still_allows_no_other() {
        let limiter = FailedSignIns::default();
        let now = Instant::now();
        fail(&limiter, "ana", HOME, now);
        let later = now + secs(5);
        let attempt = limiter
            .begin("ana", ip(HOME), later)
            .expect("the wait is over");
        limiter.unlock("ana");
        assert_eq!(
            refusal(&limiter, "ana", HOME, later),
            Refusal::Wait(PARALLEL_RETRY)
        );
        attempt.failed(later);
        assert_eq!(
            refusal(&limiter, "ana", HOME, later),
            Refusal::Wait(secs(5)),
            "its failure is the first"
        );
    }

    #[test]
    fn unlocking_a_name_leaves_its_networks_blocked() {
        let limiter = FailedSignIns::default();
        let now = Instant::now();
        for n in 0..IP_LIMIT {
            fail(&limiter, &format!("user {n}"), HOME, now);
        }
        limiter.unlock("user 0");
        assert_eq!(
            refusal(&limiter, "user 0", HOME, now),
            Refusal::Wait(NETWORK_BLOCK)
        );
    }

    #[test]
    fn keys_are_per_name_and_ip() {
        let limiter = FailedSignIns::default();
        let now = Instant::now();
        fail(&limiter, "ana", HOME, now);
        limiter.begin("bea", ip(HOME), now).expect("another name");
        limiter
            .begin("ana", ip("198.51.100.1"), now)
            .expect("another IP");
    }

    #[test]
    fn an_ipv6_slash_64_is_one_ip() {
        let limiter = FailedSignIns::default();
        let now = Instant::now();
        fail(&limiter, "ana", "2001:db8:1:2::1", now);
        assert_eq!(
            refusal(&limiter, "ana", "2001:db8:1:2:ffff::9", now),
            Refusal::Wait(secs(5))
        );
        limiter
            .begin("ana", ip("2001:db8:1:3::1"), now)
            .expect("another /64");
    }

    #[test]
    fn mapped_ipv4_is_the_same_ip() {
        let limiter = FailedSignIns::default();
        let now = Instant::now();
        fail(&limiter, "ana", HOME, now);
        assert_eq!(
            refusal(&limiter, "ana", "::ffff:203.0.113.7", now),
            Refusal::Wait(secs(5))
        );
    }

    #[test]
    fn a_parallel_attempt_for_the_same_key_waits_a_second() {
        let limiter = FailedSignIns::default();
        let now = Instant::now();
        let attempt = limiter.begin("ana", ip(HOME), now).expect("first");
        assert_eq!(refusal(&limiter, "ana", HOME, now), Refusal::Wait(secs(1)));
        drop(attempt);
        limiter
            .begin("ana", ip(HOME), now)
            .expect("an attempt with no outcome counts nothing");
    }

    #[test]
    fn ten_failures_from_one_ip_block_it_whatever_the_names() {
        let limiter = FailedSignIns::default();
        let now = Instant::now();
        for n in 0..IP_LIMIT {
            fail(&limiter, &format!("name{n}"), HOME, now);
        }
        assert_eq!(
            refusal(&limiter, "someone else", HOME, now),
            Refusal::Wait(secs(15 * 60))
        );
        limiter
            .begin("someone else", ip("198.51.100.1"), now)
            .expect("other IPs go on");
        limiter
            .begin("someone else", ip(HOME), now + secs(15 * 60))
            .expect("the block ends");
    }

    #[test]
    fn checks_at_once_cannot_pass_the_limit_of_their_network() {
        // One key per /64, so only the wider limits count them together.
        let slash_64 = |n: usize| format!("2001:db8:0:{n:x}::1");
        let cases: [(usize, &dyn Fn(usize) -> String); 2] = [
            (IP_LIMIT, &|_| HOME.to_owned()),
            (SLASH_56_LIMIT, &slash_64),
        ];
        for (limit, client) in cases {
            let limiter = FailedSignIns::default();
            let now = Instant::now();
            let mut checks: Vec<Attempt<'_>> = (0..limit)
                .map(|n| {
                    limiter
                        .begin(&format!("name{n}"), ip(&client(n)), now)
                        .expect("under the limit")
                })
                .collect();
            assert_eq!(
                refusal(&limiter, "one more", &client(limit), now),
                Refusal::Wait(PARALLEL_RETRY)
            );
            checks.pop().expect("a check").succeeded();
            drop(checks.pop());
            let room = [0, 1].map(|n| {
                limiter
                    .begin(&format!("more{n}"), ip(&client(limit)), now)
                    .expect("two ended without a failure")
            });
            for check in checks.into_iter().chain(room) {
                check.failed(now);
            }
            assert_eq!(
                refusal(&limiter, "one more", &client(limit), now),
                Refusal::Wait(NETWORK_BLOCK),
                "all {limit} failed"
            );
        }
    }

    #[test]
    fn failures_older_than_15_minutes_leave_the_ip_count() {
        let limiter = FailedSignIns::default();
        let now = Instant::now();
        for n in 0..IP_LIMIT - 1 {
            fail(&limiter, &format!("name{n}"), HOME, now);
        }
        let later = now + secs(15 * 60);
        fail(&limiter, "late", HOME, later);
        limiter
            .begin("someone else", ip(HOME), later)
            .expect("only one failure in the window");
    }

    /// Fails `total` times with a new name each time, `IP_LIMIT - 1` from
    /// each `/64` that `slash_64` names for its index, so no `/64` blocks.
    fn fail_spread(limiter: &FailedSignIns, total: usize, slash_64: impl Fn(usize) -> String) {
        let now = Instant::now();
        for n in 0..total {
            fail(
                limiter,
                &format!("name{n}"),
                &slash_64(n / (IP_LIMIT - 1)),
                now,
            );
        }
    }

    #[test]
    fn an_ipv6_slash_56_counts_its_slash_64s_together() {
        let limiter = FailedSignIns::default();
        fail_spread(&limiter, SLASH_56_LIMIT, |k| format!("2001:db8:0:{k:x}::1"));
        let now = Instant::now();
        assert!(
            matches!(
                refusal(&limiter, "x", "2001:db8:0:ff::1", now),
                Refusal::Wait(_)
            ),
            "another /64 of the same /56 is blocked"
        );
        limiter
            .begin("x", ip("2001:db8:0:100::1"), now)
            .expect("another /56");
    }

    #[test]
    fn an_ipv6_slash_48_counts_its_slash_56s_together() {
        let limiter = FailedSignIns::default();
        // Five /64s per /56, so no /56 reaches its limit either.
        fail_spread(&limiter, SLASH_48_LIMIT, |k| {
            format!("2001:db8:7:{:x}::1", (k / 5) * 256 + k % 5)
        });
        let now = Instant::now();
        assert!(
            matches!(
                refusal(&limiter, "x", "2001:db8:7:ff00::1", now),
                Refusal::Wait(_)
            ),
            "another /56 of the same /48 is blocked"
        );
        limiter
            .begin("x", ip("2001:db8:8::1"), now)
            .expect("another /48");
    }

    #[test]
    fn a_full_ip_refuses_new_keys_until_one_expires() {
        let limiter = FailedSignIns::with_caps(2, 100);
        let now = Instant::now();
        fail(&limiter, "a", HOME, now);
        fail(&limiter, "b", HOME, now);
        assert_eq!(refusal(&limiter, "c", HOME, now), Refusal::Wait(secs(60)));
        limiter
            .begin("c", ip("198.51.100.1"), now)
            .expect("another IP has room");
        let expired = now + secs(5) + FORGET_AFTER;
        limiter
            .begin("c", ip(HOME), expired)
            .expect("expired keys go first");
    }

    #[test]
    fn a_full_table_never_drops_a_live_lock() {
        let limiter = FailedSignIns::with_caps(64, 2);
        let mut now = Instant::now();
        for wait in [5, 30] {
            fail(&limiter, "ana", HOME, now);
            now += secs(wait);
        }
        fail(&limiter, "ana", HOME, now);
        fail(&limiter, "bea", "198.51.100.1", now);
        assert_eq!(
            refusal(&limiter, "new", "198.51.100.2", now),
            Refusal::Wait(secs(60))
        );
        assert_eq!(
            refusal(&limiter, "ana", HOME, now),
            Refusal::Locked(secs(15 * 60)),
            "the lock stays"
        );
        // bea's wait ended an hour ago: room again, and ana still locked.
        let later = now + secs(5) + FORGET_AFTER;
        limiter
            .begin("new", ip("198.51.100.2"), later)
            .expect("bea expired");
    }

    #[test]
    fn a_full_table_looks_for_expired_entries_only_when_there_may_be_some() {
        let limiter = FailedSignIns::with_caps(64, 1);
        let now = Instant::now();
        fail(&limiter, "ana", "2001:db8::1", now);
        // Its networks forgot the failure long ago; the key is still there.
        let later = now + NETWORK_WINDOW + secs(60);
        for _ in 0..2 {
            assert_eq!(
                refusal(&limiter, "bea", HOME, later),
                Refusal::Wait(FULL_RETRY)
            );
        }
        let table = limiter.lock();
        assert_eq!(table.networks.len(), 1, "only the one with the key");
        assert_eq!(
            table.next_expiry,
            Some(now + WAITS[0] + FORGET_AFTER),
            "nothing to look for until the key expires"
        );
    }

    #[test]
    fn networks_left_by_right_passwords_fill_the_table_too() {
        let limiter = FailedSignIns::with_caps(64, 2);
        let now = Instant::now();
        // A wrong password and then the right one, each time from elsewhere.
        for n in 1..=2 {
            let client = format!("2001:db8:{n}::1");
            fail(&limiter, "ana", &client, now);
            limiter
                .begin("ana", ip(&client), now + WAITS[0])
                .expect("the wait is over")
                .succeeded();
        }
        assert!(limiter.lock().keys.is_empty(), "no key is left");
        assert_eq!(
            refusal(&limiter, "ana", "2001:db8:3::1", now + WAITS[0]),
            Refusal::Wait(FULL_RETRY)
        );
        limiter
            .begin("ana", ip("2001:db8:3::1"), now + NETWORK_WINDOW)
            .expect("their failures expired");
    }

    #[test]
    fn an_attempt_without_an_outcome_leaves_no_key() {
        let limiter = FailedSignIns::with_caps(1, 1);
        let now = Instant::now();
        drop(limiter.begin("ana", ip(HOME), now).expect("room"));
        limiter
            .begin("bea", ip(HOME), now)
            .expect("ana's attempt left nothing")
            .succeeded();
        assert!(
            limiter.lock().networks.is_empty(),
            "nothing is kept of the IP"
        );
        limiter.begin("cid", ip(HOME), now).expect("nor bea's");
    }

    /// A log kept in memory.
    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Log {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().expect("lock poisoned").write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// What `work` logs, one line per event.
    fn logged(work: impl FnOnce()) -> Vec<String> {
        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, work);
        let bytes = log.0.lock().expect("lock poisoned");
        String::from_utf8_lossy(&bytes)
            .lines()
            .map(ToOwned::to_owned)
            .collect()
    }

    #[test]
    fn each_lock_is_logged_with_its_name_and_ip() {
        let limiter = FailedSignIns::default();
        let now = Instant::now();
        let lines = logged(|| {
            fail(&limiter, "ana", HOME, now);
            fail(&limiter, "ana", HOME, now + secs(5));
        });
        assert_eq!(lines, [""; 0], "a wait is not a lock");
        let lines = logged(|| fail(&limiter, "ana", HOME, now + secs(35)));
        let [line] = lines.as_slice() else {
            panic!("one line: {lines:?}");
        };
        for part in [
            "WARN",
            "sign-in locked",
            "name=ana",
            "client=203.0.113.7",
            "minutes=15",
        ] {
            assert!(line.contains(part), "{part}: {line}");
        }
    }

    #[test]
    fn an_ip_that_locks_several_names_is_logged_once_an_hour() {
        const WARNING: &str = "one IP locked several user names";
        let limiter = FailedSignIns::default();
        // Locks `name` 35 s after `start`.
        let lock = |name: &str, client: &str, start: Instant| -> usize {
            let lines = logged(|| {
                for after in [0, 5, 35] {
                    fail(&limiter, name, client, start + secs(after));
                }
            });
            lines.iter().filter(|line| line.contains(WARNING)).count()
        };
        let t0 = Instant::now();
        assert_eq!(lock("ana", HOME, t0), 0, "one name");
        assert_eq!(lock("eva", "198.51.100.1", t0), 0, "from another IP");
        assert_eq!(lock("bea", HOME, t0 + secs(20 * 60)), 1, "two names");
        assert_eq!(lock("cid", HOME, t0 + secs(40 * 60)), 0, "warned already");
        assert_eq!(
            lock("dan", HOME, t0 + secs(80 * 60)),
            1,
            "an hour after the last warning"
        );
        assert_eq!(
            lock("fay", HOME, t0 + secs(300 * 60)),
            0,
            "the others were over an hour ago"
        );
    }

    #[test]
    fn retry_after_is_whole_seconds_rounded_up() {
        assert_eq!(whole_seconds(Duration::from_millis(1)), 1);
        assert_eq!(whole_seconds(Duration::from_millis(4001)), 5);
        assert_eq!(whole_seconds(secs(900)), 900);
        assert_eq!(whole_seconds(Duration::ZERO), 1);
    }
}
