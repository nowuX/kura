//! The memory of the failed sign-ins and re-authentications
//! (design/accounts.md#failed-sign-ins) at its worst: both tables full of
//! locks, on the longest names and each from its own IPv6 /48, while keys
//! expire and new ones take their place. It reads the memory of the whole
//! process, so this binary has one test and nothing runs beside it.

use std::{
    collections::VecDeque,
    fs,
    net::{IpAddr, Ipv6Addr},
    time::{Duration, Instant},
};

use api::{
    accounts::{
        failed_sign_ins::{FailedSignIns, Refusal},
        reauthentication::Reauthentications,
    },
    names::{Name, USER},
};
use common::id::Id;

/// The spec's bound on both tables.
const MOST_KIB: u64 = 100 * 1024;
/// The spec's caps on keys.
const SIGN_INS: usize = 38_000;
const RE_AUTHENTICATIONS: usize = 10_000;
/// Keys that start together, so that they expire together too.
const WAVE: usize = 2_000;
/// What a key lives: its waits, its first lock, and an hour more.
const KEY_LIFE: Duration = Duration::from_secs(5 + 30 + 15 * 60 + 60 * 60);

/// The most memory the process has held at once, in KiB.
fn peak_kib() -> u64 {
    fs::read_to_string("/proc/self/status")
        .expect("read the process's status")
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:")?.trim().strip_suffix(" kB"))
        .and_then(|kib| kib.parse().ok())
        .expect("VmHWM in KiB")
}

/// The key of 57 characters that each fold to the most bytes one can, 5. With
/// a number of 7 digits after it, the longest name a user can have.
fn longest_name() -> String {
    let name = Name::parse(&"\u{1FB7}".repeat(57), &USER, "user").expect("valid");
    assert_eq!(name.key.len(), 57 * 5, "{}", name.key);
    name.key
}

fn client(n: usize) -> IpAddr {
    let network = 0x2001_0000_0000 + u128::try_from(n).expect("a small number");
    IpAddr::V6(Ipv6Addr::from_bits(network << 80))
}

/// Fills a table of `keys` with locks and then turns it over once. `fail`
/// counts a failure of the key of that number, which is a new one at first.
fn fill_and_turn_over(keys: usize, fail: impl Fn(usize, Instant) -> Result<(), Refusal>) {
    let mut now = Instant::now();
    let mut next = 0;
    let mut live: VecDeque<usize> = VecDeque::new();
    let mut most = 0;
    let waves = keys / WAVE;
    for wave in 0..2 * waves {
        if wave >= waves {
            live.pop_front();
        }
        let mut at = now;
        let mut taken = 0;
        while taken < WAVE + 1 {
            match fail(next, at) {
                Ok(()) => (next, taken) = (next + 1, taken + 1),
                Err(refusal) => {
                    assert_eq!(refusal, Refusal::Wait(Duration::from_secs(60)), "full");
                    break;
                }
            }
        }
        for wait in [5, 30] {
            at += Duration::from_secs(wait);
            for n in next - taken..next {
                fail(n, at).expect("the wait is over");
            }
        }
        live.push_back(taken);
        most = most.max(live.iter().sum());
        now += KEY_LIFE / u32::try_from(waves).expect("a few waves");
    }
    assert_eq!(most, keys, "it filled up");
}

#[test]
fn both_tables_full_stay_within_their_bound() {
    let before = peak_kib();
    // First, so that it cannot reuse what the bigger table frees as it grows.
    let re_authentications = Reauthentications::default();
    let users: Vec<Id> = (0..3 * RE_AUTHENTICATIONS)
        .map(|_| Id::generate())
        .collect();
    fill_and_turn_over(RE_AUTHENTICATIONS, |n, now| {
        // Each from another session, none of which ends.
        let failure = re_authentications
            .begin(users[n], Id::generate(), client(n), now)?
            .failed(now);
        assert!(!failure.revoke_token, "each token's first");
        Ok(())
    });
    let of_re_authentications = peak_kib() - before;

    let sign_ins = FailedSignIns::default();
    let name = longest_name();
    fill_and_turn_over(SIGN_INS, |n, now| {
        let name = format!("{name}{n:07}");
        sign_ins.begin(&name, client(n), now)?.failed(now);
        Ok(())
    });
    let of_both = peak_kib() - before;
    println!("re-authentications: {of_re_authentications} KiB; both: {of_both} KiB");
    assert!(of_both < MOST_KIB, "{of_both} KiB");
    // Neither was freed before the last reading.
    drop((sign_ins, re_authentications));
}
