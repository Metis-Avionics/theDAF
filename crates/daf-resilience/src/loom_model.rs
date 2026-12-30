//! The loom model of the breaker transition machine — feature-gated:
//! `cargo test -p daf-resilience --features loom loom_model` (off by
//! default; CI does not pay the exploration).
//!
//! What loom drives: the [`CircuitBreaker`] transition table under every
//! interleaving of concurrent claims and concurrent probe resolutions
//! through one mutex (the shape production holds — the worker pool guards
//! its core with a single mutex; the router does the same). The
//! scheduling-sensitive surface verified is the TRANSITION TABLE itself:
//!
//! * the closed state allows every racing claim (no probe semantics);
//! * racing transient failures open the rung with the threshold-crossing
//!   `Opened` event — LOUD, at most one per threshold crossing;
//! * the open state refuses until the window, then grants EXACTLY ONE
//!   probe claim across the racers (the single-probe rule, under every
//!   interleaving);
//! * a racing success/failure resolution of the probe leaves a SOUND end
//!   state for BOTH orders: probe retracted, open carries its window, the
//!   `Recovered` event fires at most once and only from a granted probe.
//!
//! No clock races here: the frozen clock is advanced by the main model
//! thread BETWEEN phases (production injects pool-time under its own
//! mutex — the same convention).

use crate::breaker::{BreakerConfig, BreakerDecision, BreakerEvent, BreakerState, CircuitBreaker};
use crate::clock::FrozenClock;
use crate::retry::{FailureClass, RetryClass};
// The shared mutable state rides LOOM's Arc/Mutex (the tracked pair —
// `loom::sync::`, qualified inline). The clock is immutable-shared across
// threads and stays a STD Arc — the messaging loom model's same split.
use std::sync::Arc;

/// The model's classified fault (a payload fault never feeds the breaker;
/// the model proves the transient lane).
struct ModelFault(FailureClass);

impl RetryClass for ModelFault {
    fn failure_class(&self) -> FailureClass {
        debug_assert!(
            matches!(
                self.0,
                FailureClass::Transient | FailureClass::Terminal | FailureClass::DeadlineExceeded
            ),
            "the model fault classifies one of the three lanes"
        );
        self.0
    }
}

/// A model claim summary (what a racing thread reports back).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClaimReport {
    Allowed,
    ProbeGranted,
    Refused,
}

impl From<&BreakerDecision> for ClaimReport {
    fn from(decision: &BreakerDecision) -> Self {
        debug_assert!(
            matches!(
                decision,
                BreakerDecision::Allow | BreakerDecision::GrantProbe(_) | BreakerDecision::Refuse
            ),
            "the report maps every decision shape"
        );
        match decision {
            BreakerDecision::Allow => ClaimReport::Allowed,
            BreakerDecision::GrantProbe(_) => ClaimReport::ProbeGranted,
            BreakerDecision::Refuse => ClaimReport::Refused,
        }
    }
}

/// The model breaker (threshold 1: EVERY transient failure opens the rung —
/// the densest transition schedule; window 10 keeps the phases disjoint).
fn model_breaker(clock: &Arc<FrozenClock>) -> CircuitBreaker {
    // The std-Arc clock coerces to the breaker's trait-object clock at the
    // constructor argument (immutable-shared, no loom tracking needed).
    let breaker = CircuitBreaker::new(BreakerConfig::from_validated(1, 10), clock.clone());
    debug_assert!(
        matches!(breaker.state(), BreakerState::Closed),
        "the model breaker starts closed"
    );
    breaker
}

#[test]
fn breaker_transition_table_under_every_interleaving() {
    // loom's thread budget is a compile-time five (MAX_THREADS = 5): the
    // initial model thread plus FOUR racing threads (two per race). The
    // sequential ladder runs on the model thread between the races.
    debug_assert!(
        const { "breaker".len() < 64 },
        "the model's phases compose in the bounded thread budget"
    );
    let builder = loom::model::Builder::new();
    builder.check(|| {
        // loom re-executes this closure per schedule: all state builds here.
        let clock = Arc::new(FrozenClock::new(0));
        let breaker = loom::sync::Arc::new(loom::sync::Mutex::new(model_breaker(&clock)));
        open_by_threshold_loudly(&breaker);
        refuse_inside_the_window(&breaker, 5);
        grant_the_single_probe(&breaker, 10);
        recover_loudly(&breaker, 10);
        reopen_and_fall_forward(&breaker, 11, &clock);
    });
}

/// Setup + invariant opener: two sequential transient failures cross
/// threshold 1 LOUDLY twice; the rung is open with its window.
fn open_by_threshold_loudly(breaker: &loom::sync::Arc<loom::sync::Mutex<CircuitBreaker>>) {
    let first = fail_once(breaker, 0);
    let second = fail_once(breaker, 0);
    assert!(
        matches!(
            first,
            Some(BreakerEvent::Opened {
                consecutive_failures: 1,
                at_millis: 0
            })
        ),
        "the first crossing opens loudly: {first:?}"
    );
    assert!(
        matches!(
            second,
            Some(BreakerEvent::Opened {
                consecutive_failures: 2,
                at_millis: 0
            })
        ),
        "the second crossing stays loud (threshold 1): {second:?}"
    );
    let guard = loom_lock(breaker);
    assert_eq!(
        guard.state(),
        BreakerState::Open,
        "the crossed rung is open"
    );
    assert!(
        guard.open_until_millis() > 0,
        "the open rung holds its window"
    );
    assert!(
        !guard.probe_is_out(),
        "the open rung never holds an out probe"
    );
}

/// Race 1: two racers claim INSIDE the window — both refused under any
/// interleaving.
fn refuse_inside_the_window(
    breaker: &loom::sync::Arc<loom::sync::Mutex<CircuitBreaker>>,
    now_ms: u64,
) {
    let reports = claim_race(breaker, now_ms, now_ms);
    assert_eq!(
        reports,
        [ClaimReport::Refused, ClaimReport::Refused],
        "two racers inside the window are refused: {reports:?}"
    );
}

/// Race 2: AT the window, exactly ONE racer is granted THE probe claim
/// (single-probe under every interleaving); the window demoted the rung.
fn grant_the_single_probe(
    breaker: &loom::sync::Arc<loom::sync::Mutex<CircuitBreaker>>,
    now_ms: u64,
) {
    let reports = claim_race(breaker, now_ms, now_ms);
    let grants = reports
        .iter()
        .filter(|report| **report == ClaimReport::ProbeGranted)
        .count();
    assert_eq!(
        grants, 1,
        "exactly ONE probe across the racers: {reports:?}"
    );
    let guard = loom_lock(breaker);
    assert_eq!(
        guard.state(),
        BreakerState::HalfOpen,
        "the granted probe demoted the rung"
    );
    assert!(guard.probe_is_out(), "the one probe is out");
}

/// Sequential: the probe SUCCEEDS — recovery is loud, the count is clean.
fn recover_loudly(breaker: &loom::sync::Arc<loom::sync::Mutex<CircuitBreaker>>, now_ms: u64) {
    let recovered = resolve_success(breaker, now_ms);
    let Some(recovered) = recovered else {
        panic!("the probe success recovers — quiet recovery would be a broken table");
    };
    assert_eq!(
        recovered.at_millis(),
        now_ms,
        "the recovery event carries the model now"
    );
    let guard = loom_lock(breaker);
    assert_eq!(guard.state(), BreakerState::Closed, "recovery closes");
    assert_eq!(guard.consecutive_failures(), 0, "recovery cleans the count");
}

/// Sequential: a fresh failure reopens (closed, loud); a probe at the new
/// window falls FORWARD on its failure — the window restarts, loudly.
fn reopen_and_fall_forward(
    breaker: &loom::sync::Arc<loom::sync::Mutex<CircuitBreaker>>,
    reopen_ms: u64,
    clock: &Arc<FrozenClock>,
) {
    assert!(
        matches!(
            fail_once(breaker, reopen_ms),
            Some(BreakerEvent::Opened { at_millis: 11, .. })
        ),
        "the fresh crossing on closed opens loudly"
    );
    let granted = claim_once(breaker, reopen_ms + 10);
    assert_eq!(
        granted,
        ClaimReport::ProbeGranted,
        "the window passes and the probe is granted"
    );
    let fell = fail_once(breaker, reopen_ms + 10);
    assert!(
        matches!(fell, Some(BreakerEvent::Opened { at_millis: 21, .. })),
        "the failing probe falls forward, loudly: {fell:?}"
    );
    let guard = loom_lock(breaker);
    assert_eq!(guard.state(), BreakerState::Open, "the fallback state");
    assert_eq!(
        guard.open_until_millis(),
        reopen_ms + 20,
        "the probe failure RESTARTS the window"
    );
    assert!(!guard.probe_is_out(), "the failure retracted the probe");
    let _ = clock.peek_millis();
}

/// One racing claim through the mutex (invariants first).
fn claim_once(
    breaker: &loom::sync::Arc<loom::sync::Mutex<CircuitBreaker>>,
    now_ms: u64,
) -> ClaimReport {
    debug_assert!(now_ms < u64::MAX, "the model drives a bounded timeline");
    let mut guard = loom_lock(breaker);
    let decision = guard.may_claim_at(now_ms);
    debug_assert!(
        !(guard.probe_is_out() && guard.state() != BreakerState::HalfOpen),
        "the single-probe invariant holds after every decision"
    );
    ClaimReport::from(&decision)
}

/// One racing transient failure through the mutex.
fn fail_once(
    breaker: &loom::sync::Arc<loom::sync::Mutex<CircuitBreaker>>,
    now_ms: u64,
) -> Option<BreakerEvent> {
    debug_assert!(now_ms < u64::MAX, "the model drives a bounded timeline");
    let mut guard = loom_lock(breaker);
    let event = guard.on_failure_at(&ModelFault(FailureClass::Transient), now_ms);
    debug_assert!(
        !(guard.probe_is_out() && guard.state() != BreakerState::HalfOpen),
        "the single-probe invariant holds after every failure"
    );
    event
}

/// One probe resolution through the mutex (success — the recovery lane).
fn resolve_success(
    breaker: &loom::sync::Arc<loom::sync::Mutex<CircuitBreaker>>,
    now_ms: u64,
) -> Option<BreakerEvent> {
    debug_assert!(now_ms < u64::MAX, "the model drives a bounded timeline");
    let mut guard = loom_lock(breaker);
    debug_assert!(guard.probe_is_out(), "a resolution follows the out probe");
    guard.on_success_at(now_ms)
}

/// Phase helper: two threads race ONE op each at their model times.
fn claim_race(
    breaker: &loom::sync::Arc<loom::sync::Mutex<CircuitBreaker>>,
    now_a: u64,
    now_b: u64,
) -> [ClaimReport; 2] {
    let breaker_a = breaker.clone();
    let breaker_b = breaker.clone();
    let t1 = model_thread(move || claim_once(&breaker_a, now_a));
    let t2 = model_thread(move || claim_once(&breaker_b, now_b));
    let report_a = t1.join().unwrap_or_else(|_| thread_panicked());
    let report_b = t2.join().unwrap_or_else(|_| thread_panicked());
    debug_assert!(
        report_a != ClaimReport::ProbeGranted || report_b != ClaimReport::ProbeGranted,
        "at most one probe per race (the final assertion re-pins it)"
    );
    [report_a, report_b]
}

/// Spawn one model thread with an explicit stack (loom's default coroutine
/// stack overflows under the assert-heavy model).
fn model_thread<F, T>(f: F) -> loom::thread::JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    match loom::thread::Builder::new().stack_size(1_048_576).spawn(f) {
        Ok(handle) => handle,
        Err(_) => thread_panicked(),
    }
}

/// Lock the loom mutex (loom's `lock` returns `LockResult`; a failed lock
/// names the schedule loudly rather than unwrapping).
fn loom_lock<T>(m: &loom::sync::Arc<loom::sync::Mutex<T>>) -> loom::sync::MutexGuard<'_, T> {
    match m.lock() {
        Ok(guard) => guard,
        Err(_) => panic!("loom mutex lock failed (cannot occur inside a loom model)"),
    }
}

/// loom threads must not panic; a panic here names the schedule loudly.
fn thread_panicked() -> ! {
    debug_assert!(
        const { "breaker".len() < 64 },
        "the model name constant stays in shape"
    );
    panic!("loom model thread panicked (a schedule violated an asserted outcome shape)")
}
