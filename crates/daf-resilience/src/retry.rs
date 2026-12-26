//! The bounded retry authority: exponential backoff, attempt budgets,
//! consumer-supplied deadlines, deterministic jitter, and the failure
//! classification trait — ONE authority for retry semantics in the DAF.
//!
//! # Contract
//!
//! * `RetryPolicy { base_millis, factor, cap_millis, max_attempts,
//!   deadline_unix_seconds }` — policy-sized, NO `Default`; `validate()`
//!   fails every bad shape closed and typed (base 0, factor 0, cap < base,
//!   zero attempts).
//! * `backoff_millis(attempt)` — the delay AFTER the 1-based consumed
//!   attempt: `base · factor^(attempt−1)`, saturating at every step
//!   (overflow-checked: the delay is bounded by the cap, never a panic,
//!   never an unbounded wait).
//! * `decide(failed_attempts, now)` — the retry ladder's answer:
//!   `Retry { delay_millis } | Exhausted | DeadlineExceeded`. The DEADLINE
//!   is a hard stop BEFORE the budget (a NIS2/CER horizon the consumer
//!   supplies — the policy never invents one).
//! * Jitter is deterministic: seeded `SplitMix64` is the suite's
//!   ONLY-randomness convention (golden vectors pinned; non-cryptographic
//!   by design, loudly documented); `jittered_delay` adds at most +50%.
//! * `RetryClass` — failures classify to `Transient | Terminal |
//!   DeadlineExceeded`. Transient feeds retries AND breakers; the other two
//!   are payload/horizon faults: they stop the ladder and never feed a
//!   breaker (the worker rule, held here so nothing re-learns it).

/// The classic doubling factor (=2) — the shape the worker ladder ran
/// before the primitives moved in; daf-messaging sizes its policy with it.
pub const EXPONENTIAL_FACTOR: u64 = 2;

/// The bounded retry policy. NO `Default` — the budget, the ceiling and the
/// horizon are operator decisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Backoff base in millis (the delay after the FIRST consumed attempt).
    pub base_millis: u64,
    /// Per-attempt multiplier (≥ 1; `EXPONENTIAL_FACTOR` = classic doubling;
    /// 1 = flat spacing).
    pub factor: u64,
    /// The backoff ceiling in millis (a hard bound — every delay honors it).
    pub cap_millis: u64,
    /// The attempt budget (≥ 1): the Nth consumed attempt may retry while
    /// `failed_attempts < max_attempts`.
    pub max_attempts: u8,
    /// Consumer-supplied hard stop (unix seconds). `None` = unbounded
    /// ladder within the attempt budget; `Some(h)` = the ladder STOPS the
    /// moment `now ≥ h` (never invents a delay past the horizon).
    pub deadline_unix_seconds: Option<u64>,
}

/// Policy failures — field-named, loud, fail closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RetryPolicyError {
    #[error("retry base {base_millis}ms: must be at least 1 (a zero base is not a backoff)")]
    /// A zero base was attempted; the bound is >= 1 ms.
    BaseMillis {
        /// The rejected base value.
        base_millis: u64,
    },
    #[error("retry factor {factor}: must be at least 1 (1 = flat spacing, 2 = doubling)")]
    /// A zero factor was attempted; the bound is >= 1.
    Factor {
        /// The rejected factor value.
        factor: u64,
    },
    #[error(
        "retry cap {cap_millis}ms below its base {base_millis}ms: the cap is a ceiling, not a floor"
    )]
    /// The retry cap sits below its base — the ceiling must dominate the floor.
    CapBelowBase {
        /// The ceiling the policy declared.
        cap_millis: u64,
        /// The base it fails to sit above.
        base_millis: u64,
    },
    #[error(
        "retry max_attempts {max_attempts}: must be at least 1 (a zero budget dead-letters everything — name it, don't default it)"
    )]
    /// A zero attempt budget was attempted; the bound is >= 1.
    NoAttempts {
        /// The rejected budget value.
        max_attempts: u8,
    },
}

impl RetryPolicy {
    /// Validate every bound (fail closed; callers may construct the struct
    /// from an already-validated consumer policy — the belt is `validate`).
    ///
    /// # Errors
    /// [`RetryPolicyError`] naming the violated bound.
    pub fn validate(&self) -> Result<(), RetryPolicyError> {
        if self.base_millis == 0 {
            return Err(RetryPolicyError::BaseMillis {
                base_millis: self.base_millis,
            });
        }
        if self.factor == 0 {
            return Err(RetryPolicyError::Factor {
                factor: self.factor,
            });
        }
        if self.cap_millis < self.base_millis {
            return Err(RetryPolicyError::CapBelowBase {
                cap_millis: self.cap_millis,
                base_millis: self.base_millis,
            });
        }
        if self.max_attempts == 0 {
            return Err(RetryPolicyError::NoAttempts {
                max_attempts: self.max_attempts,
            });
        }
        debug_assert!(
            self.cap_millis >= self.base_millis && self.max_attempts >= 1,
            "the bounds validated above"
        );
        Ok(())
    }

    /// The backoff after the 1-based consumed `attempt` — bounded,
    /// overflow-checked, saturating at every step (no panic path, no
    /// unbounded wait; the cap is a hard ceiling).
    pub fn backoff_millis(&self, attempt: u8) -> u64 {
        // An invalid policy or a zero attempt never yields a zero delay
        // (immediate-retry hammering): the delay saturates instead.
        if attempt == 0 || self.validate().is_err() {
            return u64::MAX;
        }
        let grown = match self
            .factor
            .checked_pow(u32::from(attempt.saturating_sub(1)))
        {
            Some(pow) => self.base_millis.saturating_mul(pow),
            None => u64::MAX,
        };
        let capped = grown.min(self.cap_millis);
        debug_assert!(
            capped <= self.cap_millis,
            "the cap is a hard ceiling on every delay"
        );
        capped
    }

    /// The deterministic-jittered backoff: `jittered_delay` over the pure
    /// backoff, then re-capped (even jittered, the ceiling holds). Same
    /// seed → same delays, always.
    pub fn backoff_jittered(&self, attempt: u8, rng: &mut SplitMix64) -> u64 {
        debug_assert!(attempt >= 1, "backoff follows a CONSUMED attempt (1-based)");
        let delay = self.backoff_millis(attempt);
        let jittered = jittered_delay(delay, rng);
        let capped = jittered.min(self.cap_millis);
        debug_assert!(capped <= self.cap_millis, "even jittered, the cap holds");
        capped
    }

    /// The ladder's answer after `failed_attempts` consumed attempts (≥ 1),
    /// with `now_unix_seconds` driving the consumer-supplied horizon.
    /// Deadline FIRST (the horizon is a hard stop), then the attempt budget,
    /// then the delay for the NEXT attempt.
    pub fn decide(&self, failed_attempts: u8, now_unix_seconds: u64) -> RetryDecision {
        // Invalid policy / zero consumed attempts: exhausted, never a
        // retry the policy never authorised.
        if failed_attempts == 0 || self.validate().is_err() {
            return RetryDecision::Exhausted;
        }
        if let Some(horizon) = self.deadline_unix_seconds
            && now_unix_seconds >= horizon
        {
            debug_assert!(
                now_unix_seconds >= horizon,
                "the horizon is a hard stop, honored as one"
            );
            return RetryDecision::DeadlineExceeded;
        }
        if failed_attempts >= self.max_attempts {
            debug_assert!(
                self.max_attempts >= 1,
                "a validated budget cannot be exhausted at zero"
            );
            return RetryDecision::Exhausted;
        }
        let delay_millis = self.backoff_millis(failed_attempts);
        RetryDecision::Retry { delay_millis }
    }
}

/// The retry ladder's answer. `Retry` carries the NEXT attempt's delay;
/// `Exhausted` and `DeadlineExceeded` leave the ladder (consumer semantics:
/// the worker dead-letters, an agent reports).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryDecision {
    /// Retry now allowed; wait `delay_millis` before the next attempt.
    Retry {
        /// The computed backoff delay for the next attempt, in millis.
        delay_millis: u64,
    },
    /// The attempt budget is spent (no deadline needed — the budget spoke).
    Exhausted,
    /// The consumer-supplied horizon passed (a hard stop, never a delay).
    DeadlineExceeded,
}

/// How a failure classifies. The ONE taxonomy retries and breakers key on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureClass {
    /// Retryable: a transient downstream condition (bounded backoff,
    /// attempt budget) — and the ONLY class a breaker consumes.
    Transient,
    /// Permanent: retrying can never succeed (payload fault). Stops the
    /// ladder; NEVER feeds a breaker.
    Terminal,
    /// The consumer-supplied horizon passed. Stops the ladder; NEVER feeds
    /// a breaker.
    DeadlineExceeded,
}

impl RetryClass for FailureClass {
    fn failure_class(&self) -> FailureClass {
        debug_assert!(
            matches!(
                self,
                FailureClass::Transient | FailureClass::Terminal | FailureClass::DeadlineExceeded
            ),
            "the identity classification covers every variant"
        );
        *self
    }
}

/// The classification trait: consumers map THEIR failure types through this
/// (the worker's `JobFailure` does; breaker and ladder decisions consume
/// the class — payload faults never feed breakers as a consequence of the
/// taxonomy, not of a per-consumer rule).
pub trait RetryClass {
    /// This failure's class (the ladder/breaker decision authority).
    fn failure_class(&self) -> FailureClass;
}

/// The suite's ONLY randomness: a seeded SplitMix64. Deterministic per seed
/// (golden vectors pinned in the tests) and NON-cryptographic by design —
/// jitter spacing is not a secret; do not use it where a CSPRNG is required.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    /// The stream for `seed` — same seed, same sequence, forever.
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Next 64-bit draw.
    pub fn next_u64(&mut self) -> u64 {
        let before = self.state;
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        let out = z ^ (z >> 31);
        debug_assert!(self.state != before, "the state advanced every draw");
        out
    }

    /// Next draw in `0..bound` (0 when `bound` is 0). Modulo-biased by
    /// design (spacing jitter, not sampling) — documented, not hidden.
    pub fn next_below(&mut self, bound: u64) -> u64 {
        if bound == 0 {
            debug_assert!(bound == 0, "the zero-bound no-op is documented");
            return 0;
        }
        let below = self.next_u64() % bound;
        debug_assert!(below < bound, "the bound holds on every draw");
        below
    }
}

/// Deterministic bounded jitter: at most +50% on the computed delay, drawn
/// from the seeded stream (same seed → same delays — the determinism
/// convention). Never SHORTENS a delay.
pub fn jittered_delay(delay_millis: u64, rng: &mut SplitMix64) -> u64 {
    let spread = delay_millis / 2;
    let extra = rng.next_below(spread);
    let jittered = delay_millis.saturating_add(extra);
    debug_assert!(
        jittered >= delay_millis && jittered <= delay_millis.saturating_add(spread),
        "jitter only lengthens, by at most half"
    );
    jittered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitting_the_stream_matches_golden_vectors() {
        let mut seed_zero = SplitMix64::new(0);
        assert_eq!(
            seed_zero.next_u64(),
            0xe220_a839_7b1d_cdaf,
            "the seed-0 stream's first draw is pinned"
        );
        assert_eq!(
            seed_zero.next_u64(),
            0x6e78_9e6a_a1b9_65f4,
            "the seed-0 stream's second draw is pinned"
        );
        let mut seed_forty_two = SplitMix64::new(42);
        assert_eq!(
            seed_forty_two.next_u64(),
            0xbdd7_3226_2feb_6e95,
            "the seed-42 stream's first draw is pinned"
        );
    }

    #[test]
    fn the_worker_shape_doubles_and_caps_byte_identically() {
        let mut policy = RetryPolicy {
            base_millis: 50,
            factor: EXPONENTIAL_FACTOR,
            cap_millis: 100,
            max_attempts: 5,
            deadline_unix_seconds: None,
        };
        assert_eq!(policy.backoff_millis(1), 50, "attempt one waits base");
        assert_eq!(policy.backoff_millis(2), 100, "attempt two waits doubled");
        assert_eq!(
            policy.backoff_millis(200),
            100,
            "the cap is a hard ceiling past overflow"
        );
        policy.factor = 1;
        assert_eq!(
            policy.backoff_millis(4),
            50,
            "a flat factor never grows the delay"
        );
    }
}
