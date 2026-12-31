//! The soak gate (`theDAF.toml [resilience].soak`): a bounded acquire/leak
//! storm + breaker flip storm through a seeded SplitMix64 stream — run with
//! `DAF_RESILIENCE_SOAK=1 cargo test -p daf-resilience --release` (default
//! OFF, exactly like the worker and TLS soak gates).

use daf_resilience::{
    BreakerConfig, BreakerDecision, BreakerState, BucketConfig, CircuitBreaker, FailureClass,
    FrozenClock, LeakyBucket, RetryClass, SplitMix64,
};
use std::sync::Arc;

struct TransientFault;

impl RetryClass for TransientFault {
    fn failure_class(&self) -> FailureClass {
        // No self-referential debug_assert here: it recursed to a stack
        // overflow in debug (hidden while the soak lane never executed).
        FailureClass::Transient
    }
}

#[test]
fn soak_resilience_storm_bounded_and_flag_gated() {
    let Ok(flag) = std::env::var("DAF_RESILIENCE_SOAK") else {
        eprintln!("skipped: set DAF_RESILIENCE_SOAK=1 to run the bounded resilience storm");
        return;
    };
    if flag != "1" {
        eprintln!("skipped: DAF_RESILIENCE_SOAK unset/0");
        return;
    }
    let (mut stream, mut clock, mut buckets, mut breakers) = storm_shape();
    // The storm: SOAK_OPS bounded ops over the buckets and breakers — every
    // op is a seeded draw, so the storm is REPRODUCIBLE.
    const SOAK_OPS: usize = 50_000;
    let mut grants = 0u64;
    let mut open_events = 0u64;
    for op in 0..SOAK_OPS {
        let index = stream.next_below(4) as usize;
        let weight = stream.next_below(64) as u32;
        let now = clock.checked_add(1 + stream.next_below(3)).unwrap_or(clock);
        clock = now;
        let bucket = buckets
            .get_mut(index)
            .expect("the storm index stays under the bucket count");
        match bucket.try_acquire_at(weight, now) {
            Ok(true) => {
                grants += 1;
            }
            Ok(false) => {
                let drained = bucket.available_at(now);
                assert!(
                    drained < u64::from(weight),
                    "a refusal means nothing to grant"
                );
            }
            // Over-capacity weights are the loud-typed overflow — state intact.
            Err(_) => {}
        }
        let allowance = bucket.available_at(now);
        assert!(
            allowance <= bucket.capacity(),
            "allowance never exceeds capacity"
        );
        assert!(
            u64::MAX - allowance > 0,
            "the allowance stays inside its timeline"
        );
        // Two breakers flip under the storm: the loud transition counters go
        // forward, never negative, and a probe grant only opens half-open.
        let breaker = breakers
            .get_mut(op % 2)
            .expect("the storm modulo stays under the breaker count");
        let flip = stream.next_below(3);
        if flip == 0 {
            if matches!(breaker.may_claim_at(now), BreakerDecision::GrantProbe(_)) {
                assert_eq!(breaker.state(), BreakerState::HalfOpen, "a grant demotes");
                // The model resolves the probe: success or failure, both loud.
                if stream.next_below(2) == 1 {
                    let recovered = breaker.on_success_at(now);
                    assert!(recovered.is_some(), "a half-open success recovers LOUDLY");
                    assert_eq!(breaker.state(), BreakerState::Closed, "the recovery closes");
                }
            }
        } else {
            if breaker.on_failure_at(&TransientFault, now).is_some() {
                open_events += 1;
            }
            assert_eq!(
                breaker.state(),
                BreakerState::Open,
                "a transient failure opens"
            );
        }
        assert!(
            !(breaker.probe_is_out() && breaker.state() != BreakerState::HalfOpen),
            "the single-probe invariant holds under the storm"
        );
    }
    assert!(
        grants > 0 && open_events > 0,
        "the storm exercised BOTH lanes"
    );
    eprintln!(
        "soak: {SOAK_OPS} bounded ops, {grants} grants, {open_events} loud opens — seed-reproducible"
    );
}

/// The storm's shape: four buckets (varied policies), two breakers, a frozen
/// clock, and the seeded stream (SplitMix64 — the suite's only randomness).
fn storm_shape() -> (SplitMix64, u64, Vec<LeakyBucket>, Vec<CircuitBreaker>) {
    let stream = SplitMix64::new(0xDAF_5EED_0000);
    let mut buckets = Vec::new();
    let clock = Arc::new(FrozenClock::new(0));
    for (capacity, leak_ms_per_token) in [(64u64, 10u64), (128, 100), (16, 7), (1, 1)] {
        buckets.push(
            LeakyBucket::new(
                BucketConfig {
                    capacity,
                    leak_ms_per_token,
                },
                clock.clone(),
            )
            .expect("the storm policies are valid"),
        );
    }
    let breakers = vec![
        CircuitBreaker::new(BreakerConfig::from_validated(3, 25), clock.clone()),
        CircuitBreaker::new(BreakerConfig::from_validated(1, 10), clock),
    ];
    debug_assert_eq!(buckets.len(), 4, "the storm drives four bucket policies");
    debug_assert_eq!(breakers.len(), 2, "the storm drives two breaker policies");
    (stream, 0, buckets, breakers)
}
