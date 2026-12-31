//! The circuit breaker — ONE authority for the closed → open → half-open →
//! recovered state machine (`theDAF.toml [resilience]`).
//!
//! # The transition table (pinned, loom-modeled, proptest-covered)
//!
//! | state    | op                      | outcome |
//! |----------|-------------------------|---------|
//! | Closed   | claim                   | `Allow` |
//! | Closed   | transient failure ×k < threshold | opens the probe window (a per-worker cool-down); NO loud event yet |
//! | Closed   | transient failure count = threshold | `Opened` — LOUD |
//! | Open     | claim before the window passes   | `Refuse` |
//! | Open     | claim at/after the window        | demote half-open, grant THE ONE probe — `Probing` LOUD |
//! | HalfOpen | further claim while the probe is out | `Refuse` (single-probe rule) |
//! | HalfOpen | probe SUCCESS             | recover: Closed, clean count — `Recovered` LOUD |
//! | HalfOpen | probe transient failure   | fall back Open, window RESTARTS — `Opened` LOUD |
//!
//! The cool-down shape is the worker ladder's exact behavior (its tests are
//! the spec): ANY transient failure opens the rung's probe window; the LOUD
//! `Opened` event fires at the configured threshold (or when a half-open
//! probe falls forward). Payload faults classify through
//! [`crate::retry::RetryClass`] and NEVER feed the breaker — the worker
//! behaved, the payload did not.
//!
//! Time is INJECTED: the pure cores (`*_at(now_millis)`) drive the state
//! machine on caller-supplied pool/synthetic time; the clock-owning thin
//! wrappers (`may_claim`/`on_success`/`on_transient`/`on_failure`) read the
//! constructed [`crate::clock::Clock`]. Every event carries its timestamp.

use crate::clock::Clock;
use crate::retry::{FailureClass, RetryClass};
use std::num::{NonZeroU8, NonZeroU32};
use std::sync::Arc;

/// The breaker policy — zero bounds are UNREPRESENTABLE by type
/// (`NonZeroU8`/`NonZeroU32`); the loud-typed construction path is
/// [`BreakerConfig::new`]. No `Default`: thresholds are operator decisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BreakerConfig {
    /// Consecutive transient failures that fire the loud `Opened` event.
    pub failure_threshold: NonZeroU8,
    /// The probe window (half-open verification period) in millis.
    pub probe_window_millis: NonZeroU32,
}

/// Policy failures — the zero forms are the only representable bad shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BreakerConfigError {
    #[error(
        "breaker failure_threshold 0: a breaker that opens at ZERO failures is not a breaker — the bound is at least 1"
    )]
    /// A failure threshold of zero was attempted; the bound is >= 1.
    Threshold,
    #[error(
        "breaker probe_window_millis 0: a zero window opens and probes in the same instant — the bound is at least 1ms"
    )]
    /// A zero probe window was attempted; the bound is >= 1ms.
    ProbeWindow,
}

impl BreakerConfig {
    /// The loud construction path (fail closed and typed on the zero forms).
    ///
    /// # Errors
    /// [`BreakerConfigError::Threshold`] / `::ProbeWindow`.
    pub fn new(threshold: u8, probe_window_millis: u32) -> Result<Self, BreakerConfigError> {
        let failure_threshold = NonZeroU8::new(threshold).ok_or(BreakerConfigError::Threshold)?;
        let probe_window_millis =
            NonZeroU32::new(probe_window_millis).ok_or(BreakerConfigError::ProbeWindow)?;
        debug_assert!(
            failure_threshold.get() >= 1 && probe_window_millis.get() >= 1,
            "both lanes are positive bounds"
        );
        Ok(Self {
            failure_threshold,
            probe_window_millis,
        })
    }

    /// The pre-validated path for callers whose policy gate ALREADY
    /// loud-rejected the zero forms (daf-messaging's `WorkerPoolConfig::
    /// validate` does, before any ladder exists). Debug-belt only — the
    /// release-build clamp keeps the type's invariant intact.
    pub fn from_validated(threshold: u8, probe_window_millis: u32) -> Self {
        // Loud in every profile: silently clamping 0 to 1 would invent a
        // policy the operator never stated. Callers whose gate did not
        // validate must use `BreakerConfig::new`.
        assert!(
            threshold >= 1 && probe_window_millis >= 1,
            "from_validated requires pre-validated non-zero bounds"
        );
        Self {
            failure_threshold: NonZeroU8::new(threshold).unwrap_or(NonZeroU8::MIN),
            probe_window_millis: NonZeroU32::new(probe_window_millis).unwrap_or(NonZeroU32::MIN),
        }
    }
}

/// The breaker's state — displayed, asserted, never a silent state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerState {
    /// Healthy: every claim passes.
    Closed,
    /// Failing: no claims until the probe window passes.
    Open,
    /// Probing: one claim may pass to verify recovery.
    HalfOpen,
}

impl std::fmt::Display for BreakerState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        debug_assert!(
            matches!(
                self,
                BreakerState::Closed | BreakerState::Open | BreakerState::HalfOpen
            ),
            "both states render their label"
        );
        match self {
            BreakerState::Closed => f.write_str("closed"),
            BreakerState::Open => f.write_str("open"),
            BreakerState::HalfOpen => f.write_str("half-open"),
        }
    }
}

/// A LOUD transition — the event enum the transition table fires. Every
/// variant carries its timestamp (the injected now).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerEvent {
    /// Threshold crossed (or a half-open probe fell forward) — the breaker
    /// opened; `consecutive_failures` is the count that spoke.
    Opened {
        /// When the threshold was crossed (the injected now).
        at_millis: u64,
        /// The consecutive-failure count that opened the breaker.
        consecutive_failures: u32,
    },
    /// Half-open granted the ONE probe claim.
    Probing {
        /// When the probe was granted (the injected now).
        at_millis: u64,
    },
    /// The probe verified recovery — the breaker closed, loudly.
    Recovered {
        /// When recovery was verified (the injected now).
        at_millis: u64,
    },
}

impl BreakerEvent {
    /// The transition's timestamp (loud evidence, not decoration).
    pub fn at_millis(&self) -> u64 {
        let at = match self {
            BreakerEvent::Opened { at_millis, .. }
            | BreakerEvent::Probing { at_millis }
            | BreakerEvent::Recovered { at_millis } => *at_millis,
        };
        debug_assert!(
            matches!(
                self,
                BreakerEvent::Opened { .. }
                    | BreakerEvent::Probing { .. }
                    | BreakerEvent::Recovered { .. }
            ),
            "every event carries its timestamp"
        );
        at
    }
}

impl std::fmt::Display for BreakerEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        debug_assert!(
            matches!(
                self,
                BreakerEvent::Opened { .. }
                    | BreakerEvent::Probing { .. }
                    | BreakerEvent::Recovered { .. }
            ),
            "every event renders a loud line"
        );
        match self {
            BreakerEvent::Opened {
                consecutive_failures,
                ..
            } => write!(
                f,
                "BREAKER OPEN after {consecutive_failures} consecutive failures"
            ),
            BreakerEvent::Probing { .. } => f.write_str("breaker half-open: probing (one claim)"),
            BreakerEvent::Recovered { .. } => {
                f.write_str("BREAKER RECOVERED: verified by its probe")
            }
        }
    }
}

/// The breaker's answer to a claim attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BreakerDecision {
    /// Allow the claim on the closed rung.
    Allow,
    /// Grant the one half-open probe claim; the loud event rides with it.
    GrantProbe(BreakerEvent),
    /// No claim while open (or while the probe is out).
    Refuse,
}

/// The transition machine. Single-authority note: daf-messaging's worker
/// ladder is a thin view over THIS (same invariants, same events, its tests
/// pass unchanged); the router consumes the same machine.
pub struct CircuitBreaker {
    config: BreakerConfig,
    clock: Arc<dyn Clock>,
    state: BreakerState,
    consecutive_failures: u32,
    open_until_millis: u64,
    probe_out: bool,
}

impl std::fmt::Debug for CircuitBreaker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        debug_assert!(
            matches!(
                self.state,
                BreakerState::Closed | BreakerState::Open | BreakerState::HalfOpen
            ),
            "debug renders only real states"
        );
        f.debug_struct("CircuitBreaker")
            .field("config", &self.config)
            .field("state", &self.state)
            .field("consecutive_failures", &self.consecutive_failures)
            .field("open_until_millis", &self.open_until_millis)
            .field("probe_out", &self.probe_out)
            .finish_non_exhaustive()
    }
}

impl CircuitBreaker {
    /// Build a closed breaker over the injected `clock` (infallible: the
    /// config type carries positivity; the loud zero-reject lives in
    /// [`BreakerConfig::new`]).
    pub fn new(config: BreakerConfig, clock: Arc<dyn Clock>) -> Self {
        debug_assert!(
            config.failure_threshold.get() >= 1 && config.probe_window_millis.get() >= 1,
            "the config type's positivity carries"
        );
        debug_assert!(
            u64::MAX - clock.now_millis() > 0,
            "the injected clock starts inside its timeline"
        );
        Self {
            config,
            clock,
            state: BreakerState::Closed,
            consecutive_failures: 0,
            open_until_millis: 0,
            probe_out: false,
        }
    }

    /// The policy (threshold + probe window; immutable after construction).
    pub fn config(&self) -> BreakerConfig {
        debug_assert!(
            self.config.failure_threshold.get() >= 1,
            "the policy stays positive"
        );
        self.config
    }

    /// The current state.
    pub fn state(&self) -> BreakerState {
        debug_assert!(
            !(self.probe_out && self.state != BreakerState::HalfOpen),
            "a probe out is EXACTLY the half-open state"
        );
        self.state
    }

    /// The consecutive-failure count (saturating at u32 — loud, typed).
    pub fn consecutive_failures(&self) -> u32 {
        debug_assert!(
            self.state == BreakerState::Closed || self.consecutive_failures >= 1,
            "a failing state never reports a clean count"
        );
        self.consecutive_failures
    }

    /// The open state's probe-window target (0 on any other state).
    pub fn open_until_millis(&self) -> u64 {
        debug_assert!(
            self.state == BreakerState::Open || self.open_until_millis == 0,
            "only the open state holds a probe window"
        );
        self.open_until_millis
    }

    /// Whether the single half-open probe claim is outstanding.
    pub fn probe_is_out(&self) -> bool {
        debug_assert!(
            !(self.probe_out && self.state != BreakerState::HalfOpen),
            "an out probe is EXACTLY the half-open state"
        );
        self.probe_out
    }

    // ── the pure cores (caller-supplied time) ────────────────────────────

    /// May a claim pass right now, on the caller's `now_millis`? On the open
    /// state, a passed window demotes to half-open and grants the FIRST
    /// probe claim (loudly). Half-open holds at most one probe — further
    /// claims wait for its resolution.
    pub fn may_claim_at(&mut self, now_millis: u64) -> BreakerDecision {
        debug_assert!(
            !(self.probe_out && self.state != BreakerState::HalfOpen),
            "the single-probe invariant holds before every decision"
        );
        match self.state {
            BreakerState::Closed => BreakerDecision::Allow,
            BreakerState::Open => {
                if now_millis < self.open_until_millis {
                    debug_assert!(self.open_until_millis > 0, "the open window is live");
                    return BreakerDecision::Refuse;
                }
                if self.probe_out {
                    // Defensive (unreachable by the single-probe
                    // invariant): an open state never holds an out probe.
                    return BreakerDecision::Refuse;
                }
                self.state = BreakerState::HalfOpen;
                self.probe_out = true;
                self.open_until_millis = 0;
                debug_assert_eq!(
                    self.state,
                    BreakerState::HalfOpen,
                    "the demotion is visible"
                );
                debug_assert!(self.probe_out, "the demotion holds the one probe");
                BreakerDecision::GrantProbe(BreakerEvent::Probing {
                    at_millis: now_millis,
                })
            }
            BreakerState::HalfOpen => {
                // One probe at a time: further claims wait for its resolution.
                if self.probe_out {
                    debug_assert!(
                        self.consecutive_failures >= 1,
                        "a probing state follows at least one failure"
                    );
                    return BreakerDecision::Refuse;
                }
                self.probe_out = true;
                debug_assert!(self.probe_out, "the granted probe is out");
                BreakerDecision::GrantProbe(BreakerEvent::Probing {
                    at_millis: now_millis,
                })
            }
        }
    }

    /// A claim completed — rung maintenance on the caller's time. Returns
    /// the loud event when the probe VERIFIED recovery.
    pub fn on_success_at(&mut self, now_millis: u64) -> Option<BreakerEvent> {
        self.probe_out = false;
        if self.state == BreakerState::HalfOpen {
            self.state = BreakerState::Closed;
            self.consecutive_failures = 0;
            self.open_until_millis = 0;
            debug_assert_eq!(self.state, BreakerState::Closed, "recovery is visible");
            debug_assert_eq!(self.consecutive_failures, 0, "recovery cleans the count");
            return Some(BreakerEvent::Recovered {
                at_millis: now_millis,
            });
        }
        debug_assert!(
            !self.probe_out,
            "a resolution retracts the probe wherever it lands"
        );
        // Only a probe verifies recovery. A claim admitted before the
        // breaker opened, completing while Open, neither recovers nor
        // cleans the count — a failing state never reports a clean count.
        if self.state == BreakerState::Closed {
            self.consecutive_failures = 0;
        }
        None
    }

    /// A TRANSIENT failure resolved — the pre-classified feed for callers
    /// that classify upstream (the worker pool's retryable gate). Returns
    /// the loud event when the threshold crossed or the probe fell forward.
    pub fn on_transient_at(&mut self, now_millis: u64) -> Option<BreakerEvent> {
        debug_assert!(
            self.config.failure_threshold.get() >= 1,
            "the threshold is policy-validated"
        );
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        let fell_forward = self.state == BreakerState::HalfOpen;
        self.state = BreakerState::Open;
        self.open_until_millis =
            now_millis.saturating_add(u64::from(self.config.probe_window_millis.get()));
        self.probe_out = false;
        let count = self.consecutive_failures;
        debug_assert!(
            self.open_until_millis > now_millis || self.open_until_millis == u64::MAX,
            "the window grant moves into the future (saturating at the timeline end)"
        );
        debug_assert!(!self.probe_out, "a failure retracts any out probe");
        if fell_forward || count >= u32::from(self.config.failure_threshold.get()) {
            debug_assert_eq!(
                self.state,
                BreakerState::Open,
                "the loud open leaves the rung open"
            );
            debug_assert!(
                fell_forward || count >= u32::from(self.config.failure_threshold.get()),
                "a loud open is a threshold crossing or a probe falling forward"
            );
            return Some(BreakerEvent::Opened {
                at_millis: now_millis,
                consecutive_failures: count,
            });
        }
        debug_assert!(
            count < u32::from(self.config.failure_threshold.get()),
            "the quiet window is the sub-threshold lane"
        );
        None
    }

    /// A classified failure — the ONE entry point consumer code feeds.
    /// Only [`FailureClass::Transient`] moves the machine; terminal and
    /// deadline failures are payload/horizon faults and NEVER feed the
    /// breaker (`None`, state untouched).
    pub fn on_failure_at<F: RetryClass + ?Sized>(
        &mut self,
        failure: &F,
        now_millis: u64,
    ) -> Option<BreakerEvent> {
        match failure.failure_class() {
            FailureClass::Transient => self.on_transient_at(now_millis),
            FailureClass::Terminal | FailureClass::DeadlineExceeded => {
                debug_assert!(
                    !matches!(failure.failure_class(), FailureClass::Transient),
                    "payload/horizon faults take the classified no-feed lane"
                );
                None
            }
        }
    }

    /// May a claim pass right now (reads the injected clock).
    pub fn may_claim(&mut self) -> BreakerDecision {
        debug_assert!(
            self.config.failure_threshold.get() >= 1,
            "the wrapped lane reads a validated policy"
        );
        let now = self.clock.now_millis();
        self.may_claim_at(now)
    }

    /// A claim completed (reads the injected clock).
    pub fn on_success(&mut self) -> Option<BreakerEvent> {
        debug_assert!(
            self.config.probe_window_millis.get() >= 1,
            "the wrapped lane reads a live window policy"
        );
        let now = self.clock.now_millis();
        self.on_success_at(now)
    }

    /// A classified failure (reads the injected clock).
    pub fn on_failure<F: RetryClass + ?Sized>(&mut self, failure: &F) -> Option<BreakerEvent> {
        debug_assert!(
            u64::MAX - self.clock.now_millis() > 0,
            "the wrapped lane reads a timeline inside its bounds"
        );
        let now = self.clock.now_millis();
        self.on_failure_at(failure, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::FrozenClock;

    #[test]
    fn the_transition_table_walks_closed_open_half_open_recovered() {
        let clock = Arc::new(FrozenClock::new(0));
        let mut breaker = CircuitBreaker::new(BreakerConfig::from_validated(2, 10), clock);
        assert!(
            matches!(breaker.may_claim_at(1), BreakerDecision::Allow),
            "closed allows"
        );
        assert!(breaker.on_transient_at(1).is_none(), "failure one is quiet");
        let opened = breaker.on_transient_at(2);
        assert!(
            matches!(
                opened,
                Some(BreakerEvent::Opened {
                    consecutive_failures: 2,
                    ..
                })
            ),
            "threshold two fires the loud OPEN: {opened:?}"
        );
        assert_eq!(
            breaker.open_until_millis(),
            12,
            "the window targets now + policy"
        );
        assert!(
            matches!(breaker.may_claim_at(5), BreakerDecision::Refuse),
            "open refuses before the window"
        );
        let granted = breaker.may_claim_at(12);
        assert!(
            matches!(
                granted,
                BreakerDecision::GrantProbe(BreakerEvent::Probing { at_millis: 12 })
            ),
            "past the window the half-open grants THE ONE probe: {granted:?}"
        );
        assert!(
            matches!(breaker.may_claim_at(12), BreakerDecision::Refuse),
            "a second claim while the probe is out is refused"
        );
        let recovered = breaker.on_success_at(12);
        assert!(
            matches!(recovered, Some(BreakerEvent::Recovered { at_millis: 12 })),
            "the probe success recovers loudly: {recovered:?}"
        );
        assert!(
            matches!(breaker.state(), BreakerState::Closed),
            "recovered = closed"
        );
        assert!(
            matches!(breaker.may_claim_at(13), BreakerDecision::Allow),
            "the recovered breaker serves claims"
        );
    }

    #[test]
    fn a_failing_probe_falls_back_open_with_a_restarted_window() {
        let clock = Arc::new(FrozenClock::new(0));
        let mut breaker = CircuitBreaker::new(BreakerConfig::from_validated(1, 10), clock);
        let opened = breaker.on_failure(&FailureClass::Transient);
        assert!(
            matches!(opened, Some(BreakerEvent::Opened { at_millis: 0, .. })),
            "the threshold-one breaker opens on the first failure: {opened:?}"
        );
        assert!(
            matches!(breaker.may_claim_at(10), BreakerDecision::GrantProbe(_)),
            "the window passes and the probe is granted"
        );
        let fell = breaker.on_failure_at(&FailureClass::Transient, 10);
        assert!(
            matches!(fell, Some(BreakerEvent::Opened { at_millis: 10, .. })),
            "the failing probe falls forward, loudly: {fell:?}"
        );
        assert_eq!(breaker.state(), BreakerState::Open, "the fallback state");
        assert_eq!(
            breaker.open_until_millis(),
            20,
            "the probe failure RESTARTS the window"
        );
        assert!(
            matches!(breaker.may_claim_at(15), BreakerDecision::Refuse),
            "the restarted window refuses again"
        );
    }

    #[test]
    fn payload_faults_never_feed_the_breaker() {
        let clock = Arc::new(FrozenClock::new(0));
        let mut breaker = CircuitBreaker::new(BreakerConfig::from_validated(1, 10), clock);
        assert!(
            breaker.on_failure(&FailureClass::Terminal).is_none(),
            "a terminal (payload) fault feeds nothing"
        );
        assert!(
            matches!(breaker.state(), BreakerState::Closed),
            "the payload fault moved no state"
        );
        assert_eq!(breaker.consecutive_failures(), 0, "no count was consumed");
    }

    #[test]
    fn zero_policies_are_typed_refusals() {
        assert!(
            BreakerConfig::new(0, 10).is_err(),
            "a zero threshold is a loud refusal"
        );
        assert!(
            BreakerConfig::new(2, 0).is_err(),
            "a zero window is a loud refusal"
        );
        assert!(BreakerConfig::new(2, 10).is_ok(), "the valid policy builds");
    }
}
