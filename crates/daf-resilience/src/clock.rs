//! Injected clocks — determinism is a constructor argument, never ambient.
//!
//! Every primitive here reads time ONLY through a [`Clock`] it was built
//! with. Production callers inject [`MonotonicClock`] (millis since
//! construction — monotone, process-local); tests and loom models inject
//! [`FrozenClock`] and drive synthetic timelines step by step. No primitive
//! calls `SystemTime::now()` or `Instant::now()` behind the caller's back —
//! that is the injected-clock convention the worker pool already holds
//! (pool-time injected at each call), lifted into the primitives crate.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// A monotone millisecond supply. The timeline is the CALLER's (pool-ms,
/// unix-ms, synthetic steps): the primitives never re-anchor it.
///
/// Object-safe so [`crate::breaker::CircuitBreaker`] and
/// [`crate::bucket::LeakyBucket`] hold `Arc<dyn Clock>`.
pub trait Clock: Send + Sync {
    /// Current time in milliseconds on this clock's monotone timeline.
    fn now_millis(&self) -> u64;
}

/// Real monotonic time, measured in millis since the clock was constructed.
/// (Process-local — never a wall-clock claim. Consumers that need wall
/// semantics convert at their own boundary.)
#[derive(Debug, Clone)]
pub struct MonotonicClock {
    start: Instant,
}

impl MonotonicClock {
    /// A clock whose zero is this instant.
    pub fn new() -> Self {
        let start = Instant::now();
        debug_assert!(
            start.elapsed().as_millis() <= u64::MAX as u128,
            "a fresh clock reads zero-shaped time"
        );
        Self { start }
    }
}

impl Default for MonotonicClock {
    /// The real clock IS the ambient default for PRODUCTION callers (the
    /// policy configs stay Default-free; a clock is not policy).
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for MonotonicClock {
    fn now_millis(&self) -> u64 {
        // `Instant::elapsed` is monotone by platform guarantee; the u64
        // projection cannot overflow a lifetime of process uptime but is
        // saturating nonetheless — no panic path exists.
        let millis = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        debug_assert!(
            self.start <= Instant::now(),
            "the monotonic clock moves forward"
        );
        millis
    }
}

/// A frozen, caller-driven clock: tests, loom models, and deterministic
/// consumers SET the time; the primitives only read. First-class (not a
/// test-only secret) because determinism is part of this crate's contract.
#[derive(Debug)]
pub struct FrozenClock {
    millis: AtomicU64,
}

impl FrozenClock {
    /// A frozen clock pinned at `start_millis`.
    pub fn new(start_millis: u64) -> Self {
        debug_assert!(
            u64::MAX - start_millis > 0,
            "the frozen clock starts inside the u64 timeline"
        );
        Self {
            millis: AtomicU64::new(start_millis),
        }
    }

    /// Drive the timeline (tests/models only — production callers take
    /// [`MonotonicClock`]).
    pub fn set_millis(&self, millis: u64) {
        debug_assert!(
            millis >= self.millis.load(Ordering::SeqCst),
            "frozen time moves forward (monotone timelines only)"
        );
        self.millis.store(millis, Ordering::SeqCst);
    }

    /// Peek without the trait (for the models' assertions).
    pub fn peek_millis(&self) -> u64 {
        let seen = self.millis.load(Ordering::SeqCst);
        debug_assert!(
            u64::MAX - seen > 0,
            "the frozen clock stays inside the timeline"
        );
        seen
    }
}

impl Clock for FrozenClock {
    fn now_millis(&self) -> u64 {
        let now = self.millis.load(Ordering::SeqCst);
        debug_assert!(
            u64::MAX - now > 0,
            "the frozen clock stays inside the timeline"
        );
        now
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monotonic_clock_moves_forward_and_reads_zero_shaped_time() {
        let clock = MonotonicClock::new();
        let first = clock.now_millis();
        let second = clock.now_millis();
        assert!(second >= first, "monotone between reads");
        assert!(first < 60_000, "a fresh clock reads near zero");
    }

    #[test]
    fn frozen_clock_set_is_forward_only_and_peek_agrees_with_the_trait() {
        let clock = FrozenClock::new(0);
        assert_eq!(clock.now_millis(), 0, "fresh frozen clock reads its start");
        clock.set_millis(250);
        assert_eq!(clock.peek_millis(), 250, "peek and the trait agree");
        assert_eq!(clock.now_millis(), 250, "the trait reads the frozen time");
    }
}
