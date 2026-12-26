//! The breaker transition-table proofs (`theDAF.toml [resilience].
//! breaker_transition_table`, `.half_open_single_probe`,
//! `.loud_recovery`, `.payload_faults_never_feed`): the closed → open →
//! half-open → recovered ladder with LOUD events and timestamps, the
//! single-probe rule, and the classifier gate that keeps payload faults
//! from feeding the breaker.

use daf_resilience::{
    BreakerConfig, BreakerDecision, BreakerEvent, BreakerState, CircuitBreaker, FailureClass,
    FrozenClock, RetryClass,
};
use std::sync::Arc;

/// A transient fault (the class a breaker consumes).
struct TransientFault;

impl RetryClass for TransientFault {
    fn failure_class(&self) -> FailureClass {
        FailureClass::Transient
    }
}

/// A payload fault (the class that NEVER feeds the breaker).
struct TerminalFault;

impl RetryClass for TerminalFault {
    fn failure_class(&self) -> FailureClass {
        FailureClass::Terminal
    }
}

/// A horizon fault (the class that NEVER feeds the breaker).
struct DeadlineFault;

impl RetryClass for DeadlineFault {
    fn failure_class(&self) -> FailureClass {
        FailureClass::DeadlineExceeded
    }
}

fn breaker(threshold: u8, probe_window_millis: u32) -> (CircuitBreaker, Arc<FrozenClock>) {
    let clock = Arc::new(FrozenClock::new(0));
    let breaker = CircuitBreaker::new(
        BreakerConfig::from_validated(threshold, probe_window_millis),
        clock.clone(),
    );
    (breaker, clock)
}

#[test]
fn breaker_transitions_match_the_loud_table() {
    let (mut breaker, _) = breaker(2, 10);
    assert_eq!(
        breaker.state(),
        BreakerState::Closed,
        "breakers start closed"
    );
    assert!(
        matches!(breaker.may_claim_at(1), BreakerDecision::Allow),
        "closed allows every claim"
    );
    // Sub-threshold failures run the quiet cool-down (no loud event yet).
    assert!(
        breaker.on_failure_at(&TransientFault, 1).is_none(),
        "failure one is below the threshold: quiet"
    );
    assert_eq!(
        breaker.state(),
        BreakerState::Open,
        "the cooldown opened the rung"
    );
    assert_eq!(
        breaker.open_until_millis(),
        11,
        "the window targets now + policy"
    );
    // Crossing the threshold is LOUD.
    let opened = breaker.on_failure_at(&TransientFault, 2);
    assert!(
        matches!(
            opened,
            Some(BreakerEvent::Opened {
                at_millis: 2,
                consecutive_failures: 2
            })
        ),
        "the threshold crossing fires the loud OPEN: {opened:?}"
    );
    // Open refuses until the window passes.
    assert!(
        matches!(breaker.may_claim_at(5), BreakerDecision::Refuse),
        "open refuses before the window"
    );
    // At the window the rung demotes and grants THE ONE probe, loudly
    // (the second failure's window targets 2 + 10 = 12).
    let granted = breaker.may_claim_at(12);
    assert_eq!(
        breaker.state(),
        BreakerState::HalfOpen,
        "the demotion is visible"
    );
    assert!(
        matches!(
            granted,
            BreakerDecision::GrantProbe(BreakerEvent::Probing { at_millis: 12 })
        ),
        "the probe grant carries the loud Probing event: {granted:?}"
    );
    assert!(breaker.probe_is_out(), "the granted probe is out");
    // A second claim while the probe is out waits for its resolution.
    assert!(
        matches!(breaker.may_claim_at(12), BreakerDecision::Refuse),
        "one probe at a time: the second claim is refused"
    );
    // The probe's success recovers — loudly.
    let recovered = breaker.on_success_at(12);
    assert!(
        matches!(recovered, Some(BreakerEvent::Recovered { at_millis: 12 })),
        "recovery fires the loud Recovered event: {recovered:?}"
    );
    assert_eq!(breaker.state(), BreakerState::Closed, "recovered = closed");
    assert_eq!(
        breaker.consecutive_failures(),
        0,
        "recovery cleans the count"
    );
    assert!(
        matches!(breaker.may_claim_at(13), BreakerDecision::Allow),
        "the recovered breaker serves claims again"
    );
}

#[test]
fn a_failing_probe_falls_back_to_open_with_a_restarted_window() {
    let (mut breaker, _) = breaker(1, 10);
    assert!(
        matches!(
            breaker.on_failure_at(&TransientFault, 0),
            Some(BreakerEvent::Opened { at_millis: 0, .. })
        ),
        "the threshold-one breaker opens on the first failure"
    );
    let granted = breaker.may_claim_at(10);
    assert!(
        matches!(granted, BreakerDecision::GrantProbe(_)),
        "the window passes and the probe is granted"
    );
    let fell = breaker.on_failure_at(&TransientFault, 10);
    assert!(
        matches!(fell, Some(BreakerEvent::Opened { at_millis: 10, .. })),
        "the failing probe falls forward, loudly: {fell:?}"
    );
    assert_eq!(breaker.state(), BreakerState::Open, "the fallback state");
    assert_eq!(
        breaker.open_until_millis(),
        20,
        "the probe failure RESTARTS the window (now + policy)"
    );
    assert!(
        matches!(breaker.may_claim_at(15), BreakerDecision::Refuse),
        "the restarted window refuses again"
    );
    assert!(!breaker.probe_is_out(), "the failure retracted the probe");
}

#[test]
fn the_half_open_grants_single_probe_concurrently() {
    // The racing shape through one mutex (the production guard): two racers
    // hit the breaker at the SAME model instant.
    let (mut breaker, _) = breaker(1, 10);
    let _ = breaker.on_failure_at(&TransientFault, 0);
    // Both racers reach the passed window: the FIRST demotes and grants;
    // the second wait — exactly one grant.
    let first = breaker.may_claim_at(10);
    let second = breaker.may_claim_at(10);
    let grants = [&first, &second]
        .iter()
        .filter(|decision| matches!(decision, BreakerDecision::GrantProbe(_)))
        .count();
    assert_eq!(grants, 1, "exactly ONE probe grant across the racers");
    assert!(
        matches!(second, BreakerDecision::Refuse),
        "the loser waits for the probe's resolution: {second:?}"
    );
    assert!(breaker.probe_is_out(), "the single probe is out");
    // Resolution retracts the probe; the next window can probe again — once.
    let _ = breaker.on_success_at(10);
    assert!(!breaker.probe_is_out(), "recovery retracts the probe");
}

#[test]
fn payload_faults_never_feed_the_breaker() {
    let (mut breaker, _) = breaker(1, 10);
    // Both payload-fault lanes: terminal and deadline.
    assert!(
        breaker.on_failure_at(&TerminalFault, 0).is_none(),
        "a terminal (payload) fault feeds nothing"
    );
    assert!(
        breaker.on_failure_at(&DeadlineFault, 0).is_none(),
        "a deadline (horizon) fault feeds nothing"
    );
    assert_eq!(breaker.state(), BreakerState::Closed, "no state moved");
    assert_eq!(breaker.consecutive_failures(), 0, "no count was consumed");
    assert_eq!(breaker.open_until_millis(), 0, "no window was opened");
    // The pre-classified transient feed still works after the quiet lane.
    assert!(
        matches!(
            breaker.on_failure_at(&TransientFault, 1),
            Some(BreakerEvent::Opened { at_millis: 1, .. })
        ),
        "the transient lane opens on the threshold"
    );
}

#[test]
fn loud_events_carry_their_timestamps() {
    let (mut breaker, _) = breaker(1, 5);
    let opened = breaker.on_failure_at(&TransientFault, 1_000);
    let Some(event) = opened else {
        panic!("the threshold crossing fired an event");
    };
    assert_eq!(event.at_millis(), 1_000, "the Opened event carries its now");
    assert!(
        event.to_string().contains("BREAKER OPEN"),
        "the event line is loud enough to grep"
    );
    let granted = breaker.may_claim_at(1_005);
    let BreakerDecision::GrantProbe(probing) = granted else {
        panic!("the window passed at 1005; the probe granted");
    };
    assert_eq!(
        probing.at_millis(),
        1_005,
        "the Probing event carries its now"
    );
    assert!(
        probing.to_string().contains("half-open"),
        "the probing line names the rung"
    );
    let recovered = breaker.on_success_at(1_006);
    let Some(recovered_event) = recovered else {
        panic!("the probe success recovers");
    };
    assert_eq!(
        recovered_event.at_millis(),
        1_006,
        "the Recovered event carries its now"
    );
    assert!(
        recovered_event.to_string().contains("RECOVERED"),
        "the recovered line is loud enough to grep"
    );
}

#[test]
fn zero_policies_are_typed_refusals() {
    assert!(
        matches!(
            BreakerConfig::new(0, 10),
            Err(daf_resilience::BreakerConfigError::Threshold)
        ),
        "a zero threshold is a typed refusal"
    );
    assert!(
        matches!(
            BreakerConfig::new(2, 0),
            Err(daf_resilience::BreakerConfigError::ProbeWindow)
        ),
        "a zero probe window is a typed refusal"
    );
    assert!(BreakerConfig::new(2, 10).is_ok(), "the valid policy builds");
    let (mut breaker, clock) = breaker(1, 10);
    let _ = clock.peek_millis();
    assert_eq!(
        breaker.config().failure_threshold.get(),
        1,
        "the policy is introspectable"
    );
    // The clock-owning wrappers read the injected clock (deterministic per
    // the frozen timeline).
    let opened = breaker.on_failure(&TransientFault);
    assert!(
        matches!(opened, Some(BreakerEvent::Opened { at_millis: 0, .. })),
        "the clock-owning path reads the frozen timeline: {opened:?}"
    );
}

#[test]
fn success_while_open_neither_recovers_nor_cleans_the_count() {
    // Unhappy path (2026-12-19, found by executing the soak lane): a claim
    // admitted before the breaker opened completes while Open. Only a
    // probe verifies recovery — the stale success must not clean the
    // count (a failing state never reports a clean count) or close.
    let (mut breaker, _) = breaker(2, 10);
    let _ = breaker.on_failure_at(&TransientFault, 0);
    let opened = breaker.on_failure_at(&TransientFault, 1);
    assert!(matches!(opened, Some(BreakerEvent::Opened { .. })));
    assert_eq!(breaker.state(), BreakerState::Open);
    let stale = breaker.on_success_at(2);
    assert!(stale.is_none(), "no recovery without a probe: {stale:?}");
    assert_eq!(breaker.state(), BreakerState::Open, "still open");
    assert_eq!(
        breaker.consecutive_failures(),
        2,
        "the count survives a stale success"
    );
}

#[test]
fn half_open_probe_failure_below_threshold_reopens_loudly() {
    // Unhappy path (2026-12-19, found by executing the all-features lane):
    // a sub-threshold transient opens the quiet window; the probe then
    // falls forward with the count still below threshold. That is a loud
    // reopen, not an invariant violation.
    let (mut breaker, _) = breaker(5, 10);
    let quiet = breaker.on_failure_at(&TransientFault, 0);
    assert!(quiet.is_none(), "sub-threshold is the quiet window");
    assert!(
        matches!(breaker.may_claim_at(10), BreakerDecision::GrantProbe(_)),
        "the passed window grants the probe"
    );
    let reopened = breaker.on_failure_at(&TransientFault, 11);
    assert!(
        matches!(
            reopened,
            Some(BreakerEvent::Opened {
                consecutive_failures: 2,
                ..
            })
        ),
        "the probe falling forward reopens loudly: {reopened:?}"
    );
    assert_eq!(breaker.state(), BreakerState::Open);
}
