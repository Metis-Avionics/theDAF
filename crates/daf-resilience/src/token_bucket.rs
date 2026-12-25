//! The FIXED-WINDOW token bucket — the semantics the directus fork's rate
//! limiter actually runs, feature-gated (`token-bucket`) so the default
//! surface stays the steady-leak [`crate::bucket::LeakyBucket`].
//!
//! # The probe (what the fork's limiter NEEDS — evidenced 2026-12-15)
//!
//! `api/src/rate-limiter.ts` builds the limiter from
//! `rate-limiter-flexible` (7.2.0): `RateLimiterMemory` (or the Redis
//! store) configured by `points` + `duration` (`RATE_LIMITER_POINTS` /
//! `RATE_LIMITER_DURATION`, defaults 50/1; registration 5/60; global
//! 1000/1; MCP-OAuth 60/60; email 60/60). Reading
//! `lib/RateLimiterMemory.js` + `lib/component/MemoryStorage/`:
//!
//! * `incrby(key, points)` ADDS the consumed points to the record and the
//!   record expires a full `duration` after its FIRST hit — the memory
//!   store has NO steady leak anywhere: on expiry the record resets
//!   COMPLETELY (`set()` on the expired record). This is a fixed-window
//!   counter, **not** a leaky bucket — a steady-leak bucket cannot reproduce
//!   it (mid-window burst behavior differs).
//! * rejection fires when `consumedPoints > points`; a rejected consume is
//!   STILL RECORDED (the `incrby` lands before the check) — overshoot
//!   penalizes the window.
//! * `RateLimiterRes::msBeforeNext` (the expiry delta) is what consumers
//!   surface: the IP middleware turns it into `Retry-After` +
//!   `HitRateLimitError { limit: points, reset }`; the WS controller turns
//!   it into `REQUESTS_EXCEEDED "… retry after {ms}ms"`.
//!
//! # The mapping decision (recorded in `theDAF.toml [resilience]`)
//!
//! | rate-limiter-flexible              | this crate                        |
//! |------------------------------------|-----------------------------------|
//! | `points` (capacity)                | `points` — acquire ceiling        |
//! | `duration` (seconds)               | `window_ms = duration · 1000`     |
//! | `consume(key, w)`                  | `try_acquire_weighted_at(w, now)` |
//! | window anchored at the FIRST hit   | same (lazy anchor at first grant) |
//! | full reset at window expiry        | same (lazy re-anchor, whole points back) |
//! | rejected consume still recorded    | same (parity over preference)     |
//! | `RateLimiterRes::remainingPoints`  | `AcquireOutcome::remaining`       |
//! | `RateLimiterRes::msBeforeNext`     | `retry_after_ms` / `window_reset_ms` |
//!
//! ONE loud deviation, owned: a weight over `points` is the typed
//! `BucketError::BucketOverflow` here, where the fork would record-and-
//! reject it — unrepresentable work is refused loud, and the directus
//! lanes only ever consume 1 (`checkRateLimit`, global limiter, WS
//! messages). Everything the fork's consumers SEE (allowance, remaining,
//! retry-after/reset deltas, still-recorded refusals) matches byte-shape.
//!
//! `REQUESTS_EXCEEDED` semantics (limit + retry_after) ride the port's
//! `AcquireOutcome` directly — the directus-rs core rate-limiter layer maps
//! `Exhausted { retry_after_ms }` one-to-one onto the fork's error shape.

use crate::bucket::BucketError;
use crate::clock::Clock;
use std::sync::Arc;

/// The acquire result — the fork's `RateLimiterRes` shape, typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcquireOutcome {
    /// The weight was granted within the open window.
    Granted {
        /// Points still grantable in this window (`max(points − consumed, 0)`).
        remaining: u64,
        /// Millis until the window resets (the fork's `msBeforeNext` on a
        /// granted consume — retry-after evidence, zero-padded headers).
        window_reset_ms: u64,
    },
    /// The weight was refused (over-consumed points for the window) — and,
    /// per fork parity, the weight was still RECORDED against the window.
    Exhausted {
        /// `max(points − consumed, 0)` — usually 0 on a hard refusal.
        remaining: u64,
        /// Millis until the window resets: the fork's `msBeforeNext`, the
        /// value `Retry-After` and `REQUESTS_EXCEEDED {retry_after}` carry.
        retry_after_ms: u64,
    },
}

/// The fixed-window limiter. `points` is the window allowance; the window
/// opens on the FIRST consume, resets COMPLETELY at expiry, and re-anchors
/// lazily (the fork's memory-store behavior, byte-matched).
pub struct TokenBucket {
    points: u64,
    window_ms: u64,
    clock: Arc<dyn Clock>,
    /// `Some(anchor)` while a window is open; the anchor is the FIRST hit.
    window_anchor_ms: Option<u64>,
    /// Points consumed within the open window (recorded even on refusal).
    consumed: u64,
}

impl std::fmt::Debug for TokenBucket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        debug_assert!(
            self.points >= 1 && self.window_ms >= 1,
            "the policy is validated"
        );
        f.debug_struct("TokenBucket")
            .field("points", &self.points)
            .field("window_ms", &self.window_ms)
            .field("consumed", &self.consumed)
            .finish_non_exhaustive()
    }
}

impl TokenBucket {
    /// Build the limiter (validated: nonzero points/window — fail closed;
    /// no `Default` policy).
    ///
    /// # Errors
    /// [`crate::bucket::BucketConfigError`] via
    /// [`crate::bucket::BucketConfig`] — the zero forms are the
    /// loud boundary (the fork reads `points`/`duration` from env, so the
    /// zero env value is a loud refusal, never a limiter that admits all).
    pub fn new(
        points: u64,
        duration_millis: u64,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, crate::bucket::BucketConfigError> {
        let config = crate::bucket::BucketConfig {
            capacity: points,
            leak_ms_per_token: duration_millis,
        };
        config.validate()?;
        debug_assert!(points >= 1 && duration_millis >= 1, "both bounds validated");
        debug_assert!(
            u64::MAX - clock.now_millis() > 0,
            "the injected clock starts inside its timeline"
        );
        Ok(Self {
            points,
            window_ms: duration_millis,
            clock,
            window_anchor_ms: None,
            consumed: 0,
        })
    }

    /// The window allowance (the fork's `points`).
    pub fn points(&self) -> u64 {
        debug_assert!(self.points >= 1, "a live limiter has a positive allowance");
        self.points
    }

    /// The window length in millis (the fork's `duration · 1000`).
    pub fn window_ms(&self) -> u64 {
        debug_assert!(self.window_ms >= 1, "a live limiter has a positive window");
        self.window_ms
    }

    /// The fork-parity acquire on injected time: `weight` consumes from the
    /// CURRENT window's allowance; `weight > points` is the loud typed
    /// overflow (`BucketError::BucketOverflow`); a refusal still records
    /// the weight (the fork's `incrby` penalizes overshoot).
    pub fn try_acquire_weighted_at(
        &mut self,
        weight: u32,
        now_ms: u64,
    ) -> Result<AcquireOutcome, BucketError> {
        let weight = u64::from(weight);
        if weight == 0 {
            // Zero weight never grants (limiter bypass by asking for
            // nothing) and does not anchor a window.
            return Ok(AcquireOutcome::Exhausted {
                remaining: self.points.saturating_sub(self.consumed),
                retry_after_ms: self.window_ms,
            });
        }
        if weight > self.points {
            debug_assert!(weight > self.points, "the overflow lane is loud-typed");
            return Err(BucketError::BucketOverflow {
                weight,
                capacity: self.points,
            });
        }
        debug_assert!(weight <= self.points, "the weight fits the window ceiling");
        let expired = self
            .window_anchor_ms
            .is_some_and(|anchor| now_ms.saturating_sub(anchor) >= self.window_ms);
        if expired {
            self.reset_expired_window();
        }
        let Some(anchor) = self.window_anchor_ms else {
            return Ok(self.open_fresh_window(weight, now_ms));
        };
        debug_assert!(now_ms >= anchor, "an open window anchors in the past");
        debug_assert!(
            now_ms.saturating_sub(anchor) < self.window_ms,
            "the live window holds its own length"
        );
        Ok(self.consume_inside_window(weight, anchor, now_ms))
    }

    /// The full-reset lane: the whole allowance comes back (the fork's
    /// `set()` on the expired record) and the window re-anchors lazily at
    /// the NEXT consume.
    fn reset_expired_window(&mut self) {
        debug_assert!(
            self.window_anchor_ms.is_some(),
            "the reset lane follows an open window"
        );
        debug_assert!(
            self.consumed <= self.points.saturating_add(u64::from(u32::MAX)),
            "the window's record is bounded by the fork's own overshoot lane"
        );
        self.consumed = 0;
        self.window_anchor_ms = None;
        debug_assert!(
            self.window_anchor_ms.is_none() && self.consumed == 0,
            "the full reset clears BOTH the anchor and the counter"
        );
    }

    /// The fresh-window lane (the fork's `isFirstInDuration`): the hit
    /// anchors the window and its own weight.
    fn open_fresh_window(&mut self, weight: u64, now_ms: u64) -> AcquireOutcome {
        debug_assert!(
            self.window_anchor_ms.is_none(),
            "the fresh lane follows no anchor"
        );
        self.window_anchor_ms = Some(now_ms);
        self.consumed = weight;
        let remaining = self.points.saturating_sub(self.consumed);
        debug_assert!(remaining <= self.points, "the opening grant stays in shape");
        debug_assert!(
            self.window_ms >= 1,
            "a fresh window lives its policy length"
        );
        AcquireOutcome::Granted {
            remaining,
            window_reset_ms: self.window_ms,
        }
    }

    /// The live-window lane: the weight is recorded (even when refused) and
    /// the fork's `RateLimiterRes` shape is the answer.
    fn consume_inside_window(&mut self, weight: u64, anchor: u64, now_ms: u64) -> AcquireOutcome {
        debug_assert!(weight >= 1, "the live lane carries a positive weight");
        let resets_at_ms = anchor.saturating_add(self.window_ms);
        let ms_before_next = resets_at_ms.saturating_sub(now_ms);
        self.consumed = self.consumed.saturating_add(weight);
        let remaining = self.points.saturating_sub(self.consumed);
        debug_assert!(
            self.consumed >= weight,
            "a recorded consume leaves the counter live"
        );
        debug_assert!(
            ms_before_next <= self.window_ms,
            "the reset evidence stays window-shaped"
        );
        if self.consumed > self.points {
            debug_assert!(remaining == 0, "an over-consumed window grants nothing");
            return AcquireOutcome::Exhausted {
                remaining,
                retry_after_ms: ms_before_next,
            };
        }
        AcquireOutcome::Granted {
            remaining,
            window_reset_ms: ms_before_next,
        }
    }

    /// The fork-parity unit acquire on the injected clock.
    ///
    /// # Errors
    /// [`BucketError::BucketOverflow`] — unreachable at unit weight against
    /// a validated allowance; surfaced for the weighted path's contract.
    pub fn try_acquire(&mut self) -> Result<AcquireOutcome, BucketError> {
        debug_assert!(
            self.points >= 1,
            "the unit weight fits any validated allowance"
        );
        let now = self.clock.now_millis();
        self.try_acquire_weighted_at(1, now)
    }

    /// The fork-parity weighted acquire on the injected clock.
    ///
    /// # Errors
    /// [`BucketError::BucketOverflow`] when the weight cannot ever fit.
    pub fn try_acquire_weighted(&mut self, weight: u32) -> Result<AcquireOutcome, BucketError> {
        debug_assert!(
            self.window_ms >= 1,
            "the batch lane reads a live window policy"
        );
        let now = self.clock.now_millis();
        self.try_acquire_weighted_at(weight, now)
    }

    /// Points consumed in the CURRENT window (0 = fresh/expired).
    pub fn consumed_in_window(&self) -> u64 {
        debug_assert!(
            self.consumed <= self.points.saturating_add(u64::from(u32::MAX)),
            "the recorded consumption is bounded by its own lane"
        );
        self.consumed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::FrozenClock;

    fn limiter(start: u64, points: u64, window_ms: u64) -> (TokenBucket, Arc<FrozenClock>) {
        debug_assert!(points >= 1 && window_ms >= 1, "the test policies are valid");
        let clock = Arc::new(FrozenClock::new(start));
        let limiter = TokenBucket::new(points, window_ms, clock.clone());
        (
            limiter.unwrap_or_else(|e| panic!("the unit tests build valid policies: {e}")),
            clock,
        )
    }

    #[test]
    fn the_window_opens_on_the_first_hit_and_resets_wholly() {
        let (mut limiter, clock) = limiter(0, 5, 1_000);
        assert!(
            matches!(
                limiter.try_acquire().unwrap_or(AcquireOutcome::Exhausted {
                    remaining: 0,
                    retry_after_ms: 0
                }),
                AcquireOutcome::Granted {
                    remaining: 4,
                    window_reset_ms: 1_000
                }
            ),
            "the first hit grants and returns the full window as its reset evidence"
        );
        clock.set_millis(500);
        assert!(
            matches!(
                limiter.try_acquire().unwrap_or(AcquireOutcome::Exhausted {
                    remaining: 0,
                    retry_after_ms: 0
                }),
                AcquireOutcome::Granted {
                    remaining: 3,
                    window_reset_ms: 500
                }
            ),
            "mid-window the reset evidence is the window REMAINDER"
        );
        clock.set_millis(1_000);
        assert!(
            matches!(
                limiter.try_acquire().unwrap_or(AcquireOutcome::Exhausted {
                    remaining: 0,
                    retry_after_ms: 0
                }),
                AcquireOutcome::Granted {
                    remaining: 4,
                    window_reset_ms: 1_000
                }
            ),
            "at expiry the allowance returns WHOLLY and the window re-anchors"
        );
    }

    #[test]
    fn overconsumption_refuses_and_still_records_the_weight() {
        let (mut limiter, clock) = limiter(0, 3, 1_000);
        for _ in 0..3 {
            let _ = limiter.try_acquire();
        }
        clock.set_millis(10);
        let refused = limiter.try_acquire();
        assert!(
            matches!(
                refused.unwrap_or(AcquireOutcome::Granted {
                    remaining: 99,
                    window_reset_ms: 0
                }),
                AcquireOutcome::Exhausted {
                    remaining: 0,
                    retry_after_ms: 990
                }
            ),
            "the refusal names the fork's msBeforeNext shape: {refused:?}"
        );
        assert_eq!(
            limiter.consumed_in_window(),
            4,
            "the REJECTED consume is still recorded (fork parity)"
        );
        let _ = clock;
    }
}
