//! The per-worker circuit breaker — closed → open → half-open → recovered,
//! the router rung-ladder philosophy applied to job workers.
//!
//! **Single authority (the user directive):** the transition machine lives
//! in `daf_resilience::breaker::CircuitBreaker` (`theDAF.toml
//! [resilience]`); this ladder is the worker's LOUD VIEW of it — it maps
//! the resilience `BreakerEvent`s onto the worker's `WorkerEvent`s (with
//! the worker name attached) and injects pool-time at each op. The
//! worker's own tests (`worker_pool.rs` breaker proofs) are the
//! byte-identity spec; the transition table itself is proven (and
//! loom-modeled) over the shared machine in `daf-resilience`. A threshold
//! of consecutive transient failures opens the breaker; the open rung
//! grants no claims until the probe window passes; half-open grants
//! exactly one probe claim; the probe's success recovers the worker
//! loudly, its failure falls back to open (window restarts).
//!
//! Only TRANSIENT failures (and attempt timeouts) feed the ladder — a
//! terminal job failure is a payload fault, recorded loudly but not a
//! reason to stop the worker. The classification is the resilience
//! `RetryClass` taxonomy (`worker/failure.rs` impls it for `JobFailure`);
//! payload faults never feed the ladder — same rule, one authority.

use super::events::WorkerEvent;
use daf_resilience::{
    BreakerConfig, BreakerDecision as CircuitDecision, BreakerEvent, BreakerState, CircuitBreaker,
    MonotonicClock,
};
use std::sync::Arc;

/// The ladder rung (displayed, asserted, never a silent state) — the
/// worker's name for daf-resilience's [`BreakerState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerRung {
    /// Healthy: every claim passes.
    Closed,
    /// Failing: no claims until the probe window passes.
    Open,
    /// Probing: one claim may pass to verify recovery.
    HalfOpen,
}

impl From<BreakerState> for BreakerRung {
    fn from(state: BreakerState) -> Self {
        debug_assert!(
            matches!(
                state,
                BreakerState::Closed | BreakerState::Open | BreakerState::HalfOpen
            ),
            "the rung mirror covers every breaker state"
        );
        match state {
            BreakerState::Closed => BreakerRung::Closed,
            BreakerState::Open => BreakerRung::Open,
            BreakerState::HalfOpen => BreakerRung::HalfOpen,
        }
    }
}

impl std::fmt::Display for BreakerRung {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        debug_assert!(
            matches!(
                self,
                BreakerRung::Closed | BreakerRung::Open | BreakerRung::HalfOpen
            ),
            "both rungs render their label"
        );
        match self {
            BreakerRung::Closed => f.write_str("closed"),
            BreakerRung::Open => f.write_str("open"),
            BreakerRung::HalfOpen => f.write_str("half-open"),
        }
    }
}

/// The breaker's answer to a claim attempt.
#[derive(Debug, Clone, PartialEq)]
pub enum LadderDecision {
    /// Allow the claim on the closed rung.
    Allow,
    /// Grant the one half-open probe claim; the event rides with it.
    GrantProbe {
        /// The loud transition this grant carries to the pool's event ledger.
        event: WorkerEvent,
    },
    /// No claim while open (or while the probe is out).
    Refuse,
}

/// One worker's ladder — a thin, loud view over the shared
/// [`CircuitBreaker`] (one machine, worker-named events, pool-injected
/// time).
#[derive(Debug)]
pub struct BreakerLadder {
    breaker: CircuitBreaker,
    /// The pool's time continuity: the success path carries no time of its
    /// own, so the recovery event rides the last injected pool-ms.
    last_armed_ms: u64,
}

impl BreakerLadder {
    /// A closed ladder over the pool's validated breaker bounds — the pool
    /// policy gate (`WorkerPoolConfig::validate`) loudly rejected the zero
    /// forms before any ladder was built; this constructor debug-belts the
    /// same bound and serves the direct (test/loom) construction lane.
    pub fn new(threshold: u8, probe_millis: u32) -> Self {
        debug_assert!(
            threshold >= 1 && probe_millis >= 1,
            "the pool policy gate validated the breaker bounds"
        );
        let breaker = CircuitBreaker::new(
            BreakerConfig::from_validated(threshold, probe_millis),
            Arc::new(MonotonicClock::new()),
        );
        debug_assert!(
            matches!(breaker.state(), BreakerState::Closed),
            "ladders start closed"
        );
        debug_assert_eq!(
            breaker.consecutive_failures(),
            0,
            "ladders start with a clean count"
        );
        Self {
            breaker,
            last_armed_ms: 0,
        }
    }

    /// The current rung.
    pub fn rung(&self) -> BreakerRung {
        let rung = BreakerRung::from(self.breaker.state());
        debug_assert!(
            matches!(
                rung,
                BreakerRung::Closed | BreakerRung::Open | BreakerRung::HalfOpen
            ),
            "the rung never leaves the ladder"
        );
        rung
    }

    /// The consecutive-failure count at the event boundary (u32 loud in the
    /// machine; the worker's event field is u8 and the policy cap ≤ 255 —
    /// the map saturates, the pool never reaches that).
    pub fn consecutive_failures(&self) -> u8 {
        let count = self.breaker.consecutive_failures();
        debug_assert!(
            matches!(
                self.breaker.state(),
                BreakerState::Closed | BreakerState::Open | BreakerState::HalfOpen
            ),
            "the count is read from a real rung"
        );
        u8::try_from(count).unwrap_or(u8::MAX)
    }

    /// The open rung's probe-window target (0 on any other rung).
    pub fn window_ms(&self) -> u64 {
        let window = self.breaker.open_until_millis();
        debug_assert!(
            self.breaker.state() == BreakerState::Open || window == 0,
            "only the open rung holds a probe window"
        );
        window
    }

    /// Whether a half-open probe claim is outstanding.
    pub fn probe_is_out(&self) -> bool {
        let out = self.breaker.probe_is_out();
        debug_assert!(
            !(out && self.breaker.state() != BreakerState::HalfOpen),
            "an out probe is exactly the half-open rung"
        );
        out
    }

    /// May a claim pass the breaker right now? On the open rung, a passed
    /// probe window demotes to half-open and grants the FIRST probe claim.
    pub fn may_claim(&mut self, worker: &str, now_ms: u64) -> LadderDecision {
        debug_assert!(!worker.is_empty(), "the ladder names its worker");
        debug_assert!(
            matches!(
                self.breaker.state(),
                BreakerState::Closed | BreakerState::Open | BreakerState::HalfOpen
            ),
            "the decision reads a real rung"
        );
        self.last_armed_ms = now_ms;
        match self.breaker.may_claim_at(now_ms) {
            CircuitDecision::Allow => LadderDecision::Allow,
            CircuitDecision::GrantProbe(event) => LadderDecision::GrantProbe {
                event: Self::map_event(&event, worker),
            },
            CircuitDecision::Refuse => LadderDecision::Refuse,
        }
    }

    /// A claimed job completed — rung maintenance. Returns the loud event
    /// when the probe verified recovery.
    pub fn success(&mut self, worker: &str) -> Option<WorkerEvent> {
        debug_assert!(!worker.is_empty(), "the ladder names its worker");
        let recovered = self.breaker.on_success_at(self.last_armed_ms).map(|event| {
            debug_assert!(
                matches!(event, BreakerEvent::Recovered { .. }),
                "a success event is the recovery"
            );
            Self::map_event(&event, worker)
        });
        // A probe/closed success cleans the count; a stale success while
        // Open neither recovers nor cleans it (only a probe verifies).
        debug_assert!(
            self.breaker.state() != BreakerState::Closed
                || self.breaker.consecutive_failures() == 0,
            "a closed rung after success reports a clean count"
        );
        recovered
    }

    /// A transient failure resolved — rung maintenance with the pool's
    /// validated breaker bounds riding along (parity-belted). Returns the
    /// loud event when the threshold crossed or the probe failed.
    pub fn failure(
        &mut self,
        worker: &str,
        now_ms: u64,
        threshold: u8,
        probe_millis: u32,
    ) -> Option<WorkerEvent> {
        debug_assert!(!worker.is_empty(), "the ladder names its worker");
        debug_assert!(threshold >= 1, "the threshold is policy-validated");
        debug_assert!(probe_millis >= 1, "the probe window is policy-validated");
        // The per-call bounds ARE the constructed policy (the pool passes
        // the same validated numbers it built the ladder with).
        let config = self.breaker.config();
        debug_assert_eq!(
            threshold,
            config.failure_threshold.get(),
            "the pool passes the policy it built the ladder with"
        );
        debug_assert_eq!(
            probe_millis,
            config.probe_window_millis.get(),
            "the probe window parity"
        );
        // The pool has ALREADY classified this failure as retryable before
        // the ladder sees it — the machine's transient lane is the only
        // entry (payload faults never feed: `worker/failure.rs` maps the
        // taxonomy; `fail()` asserts the lanes agree).
        self.last_armed_ms = now_ms;
        let opened = self
            .breaker
            .on_transient_at(now_ms)
            .map(|event| Self::map_event(&event, worker));
        debug_assert!(
            matches!(self.breaker.state(), BreakerState::Open),
            "a transient failure leaves the rung open"
        );
        debug_assert!(
            !self.breaker.probe_is_out(),
            "the failure retracted any probe"
        );
        opened
    }

    /// The loud mapping: a resilience event becomes the worker's event with
    /// the worker name attached (the timestamps ride the resilience event
    /// enum — the machine's stamps; the worker's event shape carries none —
    /// the pool log is the worker's loudness).
    fn map_event(event: &BreakerEvent, worker: &str) -> WorkerEvent {
        debug_assert!(!worker.is_empty(), "the mapping names its worker");
        debug_assert!(
            matches!(
                event,
                BreakerEvent::Opened { .. }
                    | BreakerEvent::Probing { .. }
                    | BreakerEvent::Recovered { .. }
            ),
            "the mapping covers every machine event"
        );
        let name = worker.to_string();
        match *event {
            BreakerEvent::Opened {
                consecutive_failures,
                ..
            } => {
                debug_assert!(
                    consecutive_failures >= 1,
                    "an opened event carries its count"
                );
                WorkerEvent::BreakerOpened {
                    worker: name,
                    consecutive_failures: u8::try_from(consecutive_failures).unwrap_or(u8::MAX),
                }
            }
            BreakerEvent::Probing { .. } => WorkerEvent::BreakerProbing { worker: name },
            BreakerEvent::Recovered { .. } => WorkerEvent::BreakerRecovered { worker: name },
        }
    }
}
