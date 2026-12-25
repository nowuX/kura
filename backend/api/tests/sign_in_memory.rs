//! The memory of the failed sign-ins (design/accounts.md#failed-sign-ins) at
//! its worst: full of locks on the longest names, each from its own IPv6 /48,
//! while keys expire and new ones take their place. It reads the memory of the
//! whole process, so this binary has one test and nothing runs beside it.

use std::{
    collections::VecDeque,
    fs,
    net::{IpAddr, Ipv6Addr},
    time::{Duration, Instant},
};

use api::{
    accounts::failed_sign_ins::{FailedSignIns, Refusal},
    names::{Name, USER},
};

/// The 100 MiB of the spec, less what the re-authentications take when full.
const MOST_KIB: u64 = (100 - 20) * 1024;
/// The spec's cap on keys.
const KEYS: usize = 38_000;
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

#[test]
fn a_full_table_leaves_room_for_the_re_authentications() {
    let limiter = FailedSignIns::default();
    let name = longest_name();
    let fail = |n: usize, now: Instant| -> Result<(), Refusal> {
        let name = format!("{name}{n:07}");
        limiter.begin(&name, client(n), now)?.failed(now);
        Ok(())
    };
    let before = peak_kib();
    let mut now = Instant::now();
    let mut next = 0;
    let mut live: VecDeque<usize> = VecDeque::new();
    let mut most = 0;
    // The table turns over once after it fills.
    let waves = KEYS / WAVE;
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
    let grown = peak_kib() - before;
    assert_eq!(most, KEYS, "it filled up");
    assert!(grown < MOST_KIB, "{grown} KiB, with {next} keys in all");
}
