//! Helpers for feature-gated (`bench-timing`) microsecond stage timings.
//!
//! When enabled, `api` and `codec` emit three structured events under
//! `target: "bench"` designed to correlate with Immich's native telemetry:
//! - `bench.upload`: `receive_us`, `metadata_us`, `commit_us`, `db_insert_us`, `total_us`
//! - `bench.job`: `ffprobe_us`, `ffmpeg_us`, `frame_write_us` (videos),
//!   `spawn_overhead_us`, `metadata_us`, `preview_decode_us`,
//!   `preview_encode_us`, `thumb_encode_us`, `thumbhash_us`, `deliver_us`,
//!   `total_us`
//! - `bench.result`: `store_derived_us`, `db_complete_us`, `total_us`
//!
//! Intentionally omitted Kura v0.2.0 stages (kept out of the compact metric
//! set): `admit_us`, `dup_check_us`, `events_us`, `auth_us`, `multipart_us`,
//! `reserve_us`, separate `writer_wait_us`, separate `vips_init_us` (folded into
//! `spawn_overhead_us`), separate `thumb_resize_us` (folded into
//! `thumb_encode_us`), and sub-splits `staging_fsync_us` / `commit_readdir_us`.
//!
//! Policy: extend this instrumentation only on explicit user request. When
//! editing a function that already uses [`Bench`], do not add new stages,
//! categories or events on your own, and do not structure production code
//! assuming it will be benchmarked.

#[cfg(not(feature = "bench-timing"))]
use std::marker::PhantomData;
use std::{
    fmt::{self, Write},
    future::Future,
    ops::IndexMut,
    time::Instant,
};

/// Whether `bench-timing` is on in this crate. Crates that depend on `common`
/// check this instead of their own feature, so a build that turns on only
/// `common`'s, through feature unification, still times every stage.
pub const ENABLED: bool = cfg!(feature = "bench-timing");

/// Stage identifier for a fixed-size stack-allocated [`Bench`] collector.
pub trait Stage: Copy + Send {
    /// Fixed-size array of microsecond counters for this pipeline's stages.
    type Slots: Default + IndexMut<usize, Output = u64> + Send + Copy;

    /// Maps this stage variant to its slot index in `Slots`.
    fn index(self) -> usize;
}

/// Single-slot placeholder stage for public wrappers that delegate to a
/// benchmark-aware internal helper without exposing timings.
#[derive(Clone, Copy, Debug)]
pub struct NoopStage;

impl Stage for NoopStage {
    type Slots = [u64; 1];

    fn index(self) -> usize {
        0
    }
}

/// Scoped microsecond accumulator that collapses to a zero-sized type when
/// `bench-timing` is disabled.
pub struct Bench<S: Stage> {
    #[cfg(feature = "bench-timing")]
    started: Instant,
    #[cfg(feature = "bench-timing")]
    slots: S::Slots,
    #[cfg(not(feature = "bench-timing"))]
    _stage: PhantomData<S>,
}

impl<S: Stage> fmt::Debug for Bench<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Bench").finish_non_exhaustive()
    }
}

impl<S: Stage> Bench<S> {
    /// Starts a pipeline benchmark scope (no-op when `bench-timing` is off).
    #[must_use]
    #[expect(
        clippy::inline_always,
        reason = "eliminates call and Instant setup when bench-timing is disabled"
    )]
    #[inline(always)]
    pub fn start() -> Self {
        #[cfg(feature = "bench-timing")]
        {
            Self {
                started: Instant::now(),
                slots: S::Slots::default(),
            }
        }
        #[cfg(not(feature = "bench-timing"))]
        {
            Self {
                _stage: PhantomData,
            }
        }
    }

    /// Creates a scope pre-populated with deserialized stage `slots`
    /// (zero-sized no-op when `bench-timing` is disabled).
    #[must_use]
    #[expect(
        clippy::inline_always,
        reason = "eliminates slot initialization when bench-timing is disabled"
    )]
    #[inline(always)]
    pub fn from_slots(slots: S::Slots) -> Self {
        #[cfg(feature = "bench-timing")]
        {
            Self {
                started: Instant::now(),
                slots,
            }
        }
        #[cfg(not(feature = "bench-timing"))]
        {
            let _ = slots;
            Self {
                _stage: PhantomData,
            }
        }
    }

    /// Accumulates `us` microseconds into `stage` (no-op when disabled).
    #[expect(
        clippy::inline_always,
        reason = "eliminates slot accumulation when bench-timing is disabled"
    )]
    #[inline(always)]
    pub fn add(&mut self, stage: S, us: u64) {
        #[cfg(feature = "bench-timing")]
        {
            let slot = &mut self.slots[stage.index()];
            *slot = slot.saturating_add(us);
        }
        #[cfg(not(feature = "bench-timing"))]
        {
            let _ = (stage, us);
        }
    }

    /// Measures synchronous closure `f` into `stage` (runs `f()` directly when disabled).
    #[expect(
        clippy::inline_always,
        reason = "zero-overhead pass-through to `f()` when bench-timing is disabled"
    )]
    #[inline(always)]
    pub fn measure<T>(&mut self, stage: S, f: impl FnOnce() -> T) -> T {
        #[cfg(feature = "bench-timing")]
        {
            let started = Instant::now();
            let out = f();
            self.add(stage, elapsed_us(started));
            out
        }
        #[cfg(not(feature = "bench-timing"))]
        {
            let _ = stage;
            f()
        }
    }

    /// Passes `fut` straight through when `bench-timing` is disabled.
    #[cfg(not(feature = "bench-timing"))]
    #[expect(
        clippy::inline_always,
        reason = "zero-overhead pass-through future when bench-timing is disabled"
    )]
    #[inline(always)]
    pub fn measure_async<F: Future>(
        &mut self,
        _stage: S,
        fut: F,
    ) -> impl Future<Output = F::Output> + use<'_, S, F> {
        fut
    }

    /// Measures `fut` across its `.await` and accumulates elapsed microseconds into `stage`.
    #[cfg(feature = "bench-timing")]
    pub async fn measure_async<F: Future>(&mut self, stage: S, fut: F) -> F::Output {
        let started = Instant::now();
        let out = fut.await;
        self.add(stage, elapsed_us(started));
        out
    }

    /// Passes accumulated stage slots to `f` when `bench-timing` is enabled;
    /// dead-code eliminated when disabled.
    #[expect(
        clippy::inline_always,
        reason = "ensures slot inspection closures are dead-code eliminated when disabled"
    )]
    #[inline(always)]
    pub fn with_slots(&self, f: impl FnOnce(&S::Slots)) {
        #[cfg(feature = "bench-timing")]
        {
            f(&self.slots);
        }
        #[cfg(not(feature = "bench-timing"))]
        {
            let _ = f;
        }
    }

    /// Passes accumulated stage slots and total elapsed microseconds to `f`
    /// when `bench-timing` is enabled; dead-code eliminated when disabled.
    #[expect(
        clippy::inline_always,
        reason = "ensures emission closures and arguments are dead-code eliminated when disabled"
    )]
    #[inline(always)]
    pub fn emit_with(&self, f: impl FnOnce(&S::Slots, u64)) {
        #[cfg(feature = "bench-timing")]
        {
            f(&self.slots, elapsed_us(self.started));
        }
        #[cfg(not(feature = "bench-timing"))]
        {
            let _ = f;
        }
    }
}

/// Returns elapsed microseconds since `started`, saturating at `u64::MAX`.
#[must_use]
pub fn elapsed_us(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// Formats the first 8 bytes of a `BLAKE3` hash as 16 lowercase hex characters
/// for correlating `bench.*` log entries.
#[must_use]
pub fn short_hash(hash: &[u8; 32]) -> String {
    let mut hex = String::with_capacity(16);
    for byte in &hash[..8] {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[derive(Clone, Copy, Debug)]
    enum TestStage {
        First,
        Split,
    }

    impl Stage for TestStage {
        type Slots = [u64; 2];

        fn index(self) -> usize {
            match self {
                Self::First => 0,
                Self::Split => 1,
            }
        }
    }

    #[test]
    fn short_hash_formats_first_eight_bytes_as_lowercase_hex() {
        let mut hash = [0xab_u8; 32];
        hash[0] = 0x01;
        hash[1] = 0x23;
        hash[2] = 0x45;
        hash[3] = 0x67;
        hash[4] = 0x89;
        hash[5] = 0xab;
        hash[6] = 0xcd;
        hash[7] = 0xef;

        assert_eq!(
            short_hash(&hash),
            "0123456789abcdef",
            "formats the first eight bytes as lowercase hex"
        );
    }

    #[test]
    fn elapsed_us_is_monotonic() {
        let started = Instant::now();
        std::thread::sleep(Duration::from_millis(1));
        let first = elapsed_us(started);
        std::thread::sleep(Duration::from_millis(1));
        let second = elapsed_us(started);
        assert!(
            second >= first && first > 0,
            "elapsed microseconds should advance monotonically: first={first}, second={second}"
        );
    }

    #[cfg(not(feature = "bench-timing"))]
    #[test]
    fn bench_is_zero_sized_when_disabled() {
        assert_eq!(
            std::mem::size_of::<Bench<TestStage>>(),
            0,
            "Bench must occupy zero bytes when bench-timing is disabled"
        );
        let mut bench = Bench::<TestStage>::start();
        bench.add(TestStage::First, 10);
        let sum = bench.measure(TestStage::First, || 20) + bench.measure(TestStage::Split, || 22);
        assert_eq!(sum, 42, "disabled measure must execute closures directly");
    }

    #[cfg(feature = "bench-timing")]
    #[test]
    fn bench_records_and_accumulates_slots_when_enabled() {
        let mut bench = Bench::<TestStage>::from_slots([10, 20]);
        bench.add(TestStage::First, 5);
        bench.measure(TestStage::Split, || {
            std::thread::sleep(Duration::from_millis(2));
        });
        bench.measure(TestStage::Split, || {
            std::thread::sleep(Duration::from_millis(2));
        });

        let mut observed_slots = None;
        bench.with_slots(|slots| observed_slots = Some(*slots));
        let slots = observed_slots.expect("with_slots must invoke closure when enabled");
        assert_eq!(slots[0], 15, "pre-populated slot must accumulate add()");
        assert!(
            slots[1] >= 3_500,
            "split stage must accumulate both sleeps, got {}",
            slots[1]
        );

        let mut emitted = None;
        bench.emit_with(|s, total| emitted = Some((*s, total)));
        let (emitted_slots, total_us) =
            emitted.expect("emit_with must invoke closure when enabled");
        assert_eq!(
            emitted_slots, slots,
            "emit_with slots must match with_slots"
        );
        assert!(
            total_us.saturating_add(10 + 20 + 5) >= slots[0].saturating_add(slots[1]),
            "total_us ({total_us}) should cover measured sleeps ({})",
            slots[1]
        );
    }
}
