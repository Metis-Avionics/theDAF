//! The leaky bucket — ONE authority for steady-state rate semantics in the
//! DAF (`theDAF.toml [resilience]`).
//!
//! # Semantics (pinned here, proptest-proven in `tests/bucket.rs`)
//!
//! * The bucket tracks a USAGE LEVEL `level ∈ [0, capacity]`. A fresh bucket
//!   starts EMPTY (`level == 0`), so the full **burst = capacity** is
//!   immediately grantable; the **steady-state leak** drains level at
//!   exactly one token of usage per `leak_ms_per_token` milliseconds under
//!   the injected clock.
//! * Acquiring `weight` is granted iff `level + weight ≤ capacity` and
//!   records it; a drained bucket answers `Ok(false)` and consumes NOTHING
//!   (a refusal is not a charge).
//! * Between acquires, `level` is a NON-INCREASING function of time alone
//!   under a monotone clock (the monotone-leak invariant that is
//!   proptest-verified), and the grantable allowance
//!   `capacity - level` its mirror. The allowance is never negative (type)
//!   and never exceeds capacity (the settle invariant).
//! * Integer-exact: the leak carries its fractional token in an anchor, so
//!   sub-token progress is never lost (no floats, no drift).
//! * `weight > capacity` is unrepresentable work: it is refused LOUD and
//!   TYPED as [`BucketError::BucketOverflow`] — nothing consumed, nothing
//!   pending.
//! * The config fields are unsigned: a NEGATIVE capacity/rate cannot be
//!   written; the ZERO form is the loud boundary
//!   (`BucketConfigError::Capacity` / `::LeakRate` — there is no `Default`
//!   policy; sizing is an operator decision).
//!
//! Async glue stays with the consumers (`try_acquire`, `acquire_at`, and
//! `available` read the injected clock synchronously; a tokio caller wraps
//! them in its own runtime).

use crate::clock::Clock;
use std::sync::Arc;

/// One-authority doc marker (crates that need rate semantics depend on this
/// one; none reimplement it — machine-checked by `theDAF.toml`).
pub const BUCKET_ERROR_ONE_AUTHORITY: &str = "daf-resilience::bucket::LeakyBucket";

/// The bucket policy — sized by the operator. NO `Default`: a zero
/// capacity or a zero leak is a loud typed refusal, not an ambient bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BucketConfig {
    /// The burst ceiling (= the bucket size). `validate()` rejects 0.
    pub capacity: u64,
    /// Steady leak: one token of usage per this many millis (a leak rate of
    /// `1000 / leak_ms_per_token` tokens/second). `validate()` rejects 0.
    pub leak_ms_per_token: u64,
}

/// Policy failures — field-named, loud.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BucketConfigError {
    #[error(
        "bucket capacity {capacity}: must be at least 1 (a zero bucket rejects everything — name that as a decision, not a default)"
    )]
    /// A zero-capacity bucket was attempted; the bound is >= 1.
    Capacity {
        /// The rejected capacity value.
        capacity: u64,
    },
    #[error(
        "bucket leak {leak_ms_per_token}ms/token: must be at least 1 (a zero leak never drains — divide by zero is not a rate)"
    )]
    /// A zero leak rate was attempted; the bound is >= 1 ms/token.
    LeakRate {
        /// The rejected leak rate, in ms per token.
        leak_ms_per_token: u64,
    },
}

impl BucketConfig {
    /// Validate the policy (fail closed — the only path to a live bucket).
    ///
    /// # Errors
    /// [`BucketConfigError`] naming the bad field.
    pub fn validate(&self) -> Result<(), BucketConfigError> {
        if self.capacity == 0 {
            return Err(BucketConfigError::Capacity { capacity: 0 });
        }
        if self.leak_ms_per_token == 0 {
            return Err(BucketConfigError::LeakRate {
                leak_ms_per_token: 0,
            });
        }
        debug_assert!(
            self.capacity >= 1 && self.leak_ms_per_token >= 1,
            "both bounds validated above"
        );
        Ok(())
    }
}

/// Acquisition failures. The overflow variant is the loud-typed rejection
/// the invariants pin (`weight > capacity` is never silently clipped).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BucketError {
    #[error(
        "acquire of {weight} tokens is over the bucket capacity {capacity} — unrepresentable work, rejected loud"
    )]
    /// An acquire whose weight exceeds the capacity outright — unrepresentable
    /// work for any leaky bucket, rejected loud rather than clamped.
    BucketOverflow {
        /// The weight the caller tried to acquire.
        weight: u64,
        /// The bucket capacity it cannot fit into, ever.
        capacity: u64,
    },
}

/// The leaky bucket. `clock` is INJECTED — the bucket never reads ambient
/// time; the caller's timeline (pool-ms, unix-ms, synthetic steps) is the
/// bucket's timeline.
pub struct LeakyBucket {
    capacity: u64,
    leak_ms_per_token: u64,
    clock: Arc<dyn Clock>,
    /// Recorded usage level ∈ [0, capacity]: the allowance is capacity −
    /// level. The leak drains this downward; acquires raise it.
    level: u64,
    /// The leak anchor: lags `now` by the UNleaked fraction, so the integer
    /// leak is exact (the fraction survives across calls — no drift).
    last_ms: u64,
}

impl std::fmt::Debug for LeakyBucket {
    /// Loud-but-shape-only debug: the bucket's semantics, not a clock dump.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        debug_assert!(
            self.capacity >= 1 && self.leak_ms_per_token >= 1,
            "the policy fields are validated invariants"
        );
        f.debug_struct("LeakyBucket")
            .field("capacity", &self.capacity)
            .field("leak_ms_per_token", &self.leak_ms_per_token)
            .field("level", &self.level)
            .field("last_ms", &self.last_ms)
            .finish_non_exhaustive()
    }
}

impl LeakyBucket {
    /// Build a validated bucket over the injected `clock` (fresh = empty;
    /// the full burst is available).
    ///
    /// # Errors
    /// [`BucketConfigError`] — the policy is a decision, never a default.
    pub fn new(config: BucketConfig, clock: Arc<dyn Clock>) -> Result<Self, BucketConfigError> {
        config.validate()?;
        debug_assert!(config.capacity >= 1, "the validated burst is grantable");
        debug_assert!(config.leak_ms_per_token >= 1, "the validated leak drains");
        debug_assert!(
            u64::MAX - clock.now_millis() > 0,
            "the injected clock starts inside its timeline"
        );
        Ok(Self {
            capacity: config.capacity,
            leak_ms_per_token: config.leak_ms_per_token,
            last_ms: clock.now_millis(),
            clock,
            level: 0,
        })
    }

    /// The burst ceiling (the policy's capacity).
    pub fn capacity(&self) -> u64 {
        debug_assert!(self.capacity >= 1, "a live bucket has a positive capacity");
        self.capacity
    }

    /// The steady-leak interval (one token of usage per this many millis).
    pub fn leak_ms_per_token(&self) -> u64 {
        debug_assert!(self.leak_ms_per_token >= 1, "a live bucket drains");
        self.leak_ms_per_token
    }

    /// Settle the leak to `now_ms` — the ONLY place time mutates state.
    /// Whole tokens drain; the fractional remainder stays in the anchor.
    fn settle_at(&mut self, now_ms: u64) {
        debug_assert!(
            now_ms >= self.last_ms,
            "the injected clock is monotone (saturating math shields release builds)"
        );
        let elapsed = now_ms.saturating_sub(self.last_ms);
        let drained = elapsed / self.leak_ms_per_token;
        let anchored = drained.saturating_mul(self.leak_ms_per_token);
        self.level = self.level.saturating_sub(drained);
        self.last_ms = self.last_ms.saturating_add(anchored);
        debug_assert!(
            self.level <= self.capacity,
            "time alone never grows the usage level"
        );
    }

    /// Try to acquire `weight` tokens at `now_ms` — the pure core op:
    /// `Ok(true)` granted, `Ok(false)` drained (nothing consumed),
    /// `Err(BucketError::BucketOverflow)` when `weight > capacity` (loud,
    /// typed, nothing consumed).
    pub fn try_acquire_at(&mut self, weight: u32, now_ms: u64) -> Result<bool, BucketError> {
        let weight = u64::from(weight);
        if weight == 0 {
            // Zero weight is refused, never granted: a caller that
            // computed weight 0 from a request must not bypass the
            // limiter by asking for nothing.
            return Ok(false);
        }
        debug_assert!(weight >= 1, "the unit lane starts at one token");
        if weight > self.capacity {
            debug_assert!(
                weight > self.capacity,
                "the overflow lane is loud-typed, never clipped"
            );
            return Err(BucketError::BucketOverflow {
                weight,
                capacity: self.capacity,
            });
        }
        self.settle_at(now_ms);
        let would = self.level.saturating_add(weight);
        if would > self.capacity {
            debug_assert!(
                self.level <= self.capacity,
                "the level never leaves the bucket before a refusal"
            );
            return Ok(false);
        }
        self.level = would;
        debug_assert!(self.level <= self.capacity, "a grant stays within capacity");
        Ok(true)
    }

    /// The unit acquire on the injected clock (the common limiter call).
    ///
    /// # Errors
    /// [`BucketError::BucketOverflow`] — never fires at unit weight against
    /// a validated capacity, surfaced for the batch path's contract.
    pub fn try_acquire(&mut self) -> Result<bool, BucketError> {
        debug_assert!(
            self.capacity >= 1,
            "the unit weight fits any validated capacity"
        );
        let now = self.clock.now_millis();
        self.try_acquire_at(1, now)
    }

    /// The batch acquire: the weights ride together as one grant (a batch
    /// of 3 on a drained 2-token bucket is refused as a WHOLE).
    ///
    /// # Errors
    /// [`BucketError::BucketOverflow`] when the weight cannot ever fit.
    pub fn acquire_at(&mut self, weight: u32) -> Result<bool, BucketError> {
        debug_assert!(
            self.leak_ms_per_token >= 1,
            "the batch lane reads a live bucket"
        );
        let now = self.clock.now_millis();
        self.try_acquire_at(weight, now)
    }

    /// The grantable allowance at `now_ms` (leaks to `now` first). Never
    /// negative (type) and never over capacity (the settle invariant).
    pub fn available_at(&mut self, now_ms: u64) -> u64 {
        self.settle_at(now_ms);
        let available = self.capacity.saturating_sub(self.level);
        debug_assert!(
            available <= self.capacity,
            "the allowance never exceeds capacity"
        );
        available
    }

    /// The grantable allowance on the injected clock (leaks first).
    pub fn available(&mut self) -> u64 {
        debug_assert!(self.capacity >= 1, "the wrapped lane reads a live bucket");
        let now = self.clock.now_millis();
        self.available_at(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::FrozenClock;
    use std::sync::Arc;

    fn bucket(
        capacity: u64,
        leak_ms_per_token: u64,
        start: u64,
    ) -> (LeakyBucket, Arc<FrozenClock>) {
        debug_assert!(
            capacity >= 1 && leak_ms_per_token >= 1,
            "the test policies are valid"
        );
        let clock = Arc::new(FrozenClock::new(start));
        let bucket = LeakyBucket::new(
            BucketConfig {
                capacity,
                leak_ms_per_token,
            },
            Arc::clone(&clock) as Arc<dyn Clock>,
        );
        (
            bucket.unwrap_or_else(|e| panic!("the unit tests build valid policies: {e}")),
            clock,
        )
    }

    #[test]
    fn empty_bucket_grants_a_full_burst_then_drains_and_refills_steadily() {
        let (mut bucket, clock) = bucket(10, 100, 0);
        assert_eq!(
            bucket.available(),
            10,
            "a fresh bucket holds the full burst"
        );
        assert!(
            bucket.acquire_at(10).unwrap_or(false),
            "burst = capacity: the burst grants as ONE batch"
        );
        assert_eq!(bucket.available(), 0, "the burst consumed the allowance");
        // A refusal consumes nothing, even against a drained bucket.
        assert!(
            !bucket.try_acquire_at(1, 0).unwrap_or(true),
            "drained refuses"
        );
        assert_eq!(bucket.available(), 0, "the refusal charged nothing");
        clock.set_millis(99);
        assert_eq!(bucket.available(), 0, "sub-token time drains nothing yet");
        clock.set_millis(100);
        assert_eq!(
            bucket.available(),
            1,
            "the steady leak returned exactly one token per interval"
        );
        clock.set_millis(150);
        assert_eq!(
            bucket.available(),
            1,
            "the integer anchor keeps the sub-token fraction exact"
        );
        clock.set_millis(200);
        assert_eq!(
            bucket.available(),
            2,
            "the next whole token arrives at two intervals"
        );
    }
}
