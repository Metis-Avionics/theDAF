//! The per-worker circuit breaker — closed → open → half-open → recovered,
//! the router rung-ladder philosophy applied to job workers: a threshold of
//! consecutive transient failures opens the breaker; the open rung grants no
//! claims until the probe window passes; half-open grants exactly one probe
//! claim; the probe's success recovers the worker loudly, its failure falls
//! back to open (window restarts).
//!
//! Only TRANSIENT failures (and attempt timeouts) feed the ladder — a
//! terminal job failure is a payload fault, recorded loudly but not a reason
//! to stop the worker.

use super::events::WorkerEvent;

/// The ladder rung (displayed, asserted, never a silent state).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerRung {
    /// Healthy: every claim passes.
    Closed,
    /// Failing: no claims until the probe window passes.
    Open,
    /// Probing: one claim may pass to verify recovery.
    HalfOpen,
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
    GrantProbe { event: WorkerEvent },
    /// No claim while open (or while the probe is out).
    Refuse,
}

/// One worker's ladder.
#[derive(Debug, Clone)]
pub struct BreakerLadder {
    rung: BreakerRung,
    consecutive_failures: u8,
    open_until_ms: u64,
    probe_in_flight: bool,
}

impl BreakerLadder {
    /// A closed ladder with a clean failure count.
    pub fn new() -> Self {
        let fresh = Self {
            rung: BreakerRung::Closed,
            consecutive_failures: 0,
            open_until_ms: 0,
            probe_in_flight: false,
        };
        debug_assert_eq!(fresh.rung, BreakerRung::Closed, "ladders start closed");
        debug_assert_eq!(
            fresh.consecutive_failures, 0,
            "ladders start with a clean count"
        );
        fresh
    }
    /// The current rung.
    pub fn rung(&self) -> BreakerRung {
        debug_assert!(
            matches!(
                self.rung,
                BreakerRung::Closed | BreakerRung::Open | BreakerRung::HalfOpen
            ),
            "the rung never leaves the ladder"
        );
        self.rung
    }
    /// The consecutive-failure count on the closed rung.
    pub fn consecutive_failures(&self) -> u8 {
        debug_assert!(
            self.rung == BreakerRung::Closed || self.consecutive_failures >= 1,
            "a failing rung never reports a clean count"
        );
        self.consecutive_failures
    }
    /// The open rung's probe-window target (0 on any other rung).
    pub fn window_ms(&self) -> u64 {
        debug_assert!(
            self.rung == BreakerRung::Open || self.open_until_ms == 0,
            "only the open rung holds a probe window"
        );
        self.open_until_ms
    }
    /// Whether a half-open probe claim is outstanding.
    pub fn probe_is_out(&self) -> bool {
        let out = self.rung == BreakerRung::HalfOpen && self.probe_in_flight;
        debug_assert!(
            !(self.probe_in_flight && self.rung == BreakerRung::Closed),
            "a closed rung never holds a probe"
        );
        out
    }

    /// May a claim pass the breaker right now? On the open rung, a passed
    /// probe window demotes to half-open and grants the FIRST probe claim.
    pub fn may_claim(&mut self, worker: &str, now_ms: u64) -> LadderDecision {
        debug_assert!(
            self.rung == BreakerRung::Closed || self.consecutive_failures >= 1,
            "a failing rung never reports a clean count"
        );
        match self.rung {
            BreakerRung::Closed => LadderDecision::Allow,
            BreakerRung::Open => {
                if now_ms < self.open_until_ms {
                    return LadderDecision::Refuse;
                }
                if self.probe_in_flight {
                    return LadderDecision::Refuse;
                }
                self.rung = BreakerRung::HalfOpen;
                self.probe_in_flight = true;
                debug_assert_eq!(self.rung, BreakerRung::HalfOpen, "the demotion is visible");
                LadderDecision::GrantProbe {
                    event: WorkerEvent::BreakerProbing {
                        worker: worker.to_string(),
                    },
                }
            }
            BreakerRung::HalfOpen => {
                // One probe at a time: further claims wait for its resolution.
                if self.probe_in_flight {
                    LadderDecision::Refuse
                } else {
                    self.probe_in_flight = true;
                    LadderDecision::GrantProbe {
                        event: WorkerEvent::BreakerProbing {
                            worker: worker.to_string(),
                        },
                    }
                }
            }
        }
    }

    /// A claimed job completed — rung maintenance. Returns the loud event
    /// when the probe verified recovery.
    pub fn success(&mut self, worker: &str) -> Option<WorkerEvent> {
        self.probe_in_flight = false;
        if self.rung == BreakerRung::HalfOpen {
            self.rung = BreakerRung::Closed;
            self.consecutive_failures = 0;
            self.open_until_ms = 0;
            debug_assert_eq!(self.rung, BreakerRung::Closed, "recovery is visible");
            return Some(WorkerEvent::BreakerRecovered {
                worker: worker.to_string(),
            });
        }
        self.consecutive_failures = 0;
        None
    }

    /// A transient failure resolved — rung maintenance. Returns the loud
    /// event when the threshold crossed or the probe failed.
    pub fn failure(
        &mut self,
        worker: &str,
        now_ms: u64,
        threshold: u8,
        probe_millis: u32,
    ) -> Option<WorkerEvent> {
        debug_assert!(threshold >= 1, "the threshold is policy-validated");
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        let fell_forward = self.rung == BreakerRung::HalfOpen;
        self.rung = BreakerRung::Open;
        self.open_until_ms = now_ms.saturating_add(u64::from(probe_millis));
        self.probe_in_flight = false;
        let count = self.consecutive_failures;
        if fell_forward || count >= threshold {
            debug_assert!(
                fell_forward || count == threshold,
                "opening is only by threshold on the closed rung"
            );
            return Some(WorkerEvent::BreakerOpened {
                worker: worker.to_string(),
                consecutive_failures: count,
            });
        }
        None
    }
}

impl Default for BreakerLadder {
    fn default() -> Self {
        Self::new()
    }
}
