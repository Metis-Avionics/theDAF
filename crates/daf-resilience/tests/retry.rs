//! The retry authority's proofs (`theDAF.toml [resilience].backoff_bounds`,
//! `.worker_byte_identity`, `.deadline_stops`, `.determinism_seeds`,
//! `.fail_closed_configs`): bounded overflow-checked backoff under arbitrary
//! policies and attempts, BYTE-IDENTITY with the archived worker
//! computation, hard-stop deadlines, and SplitMix64 determinism.

use daf_resilience::{EXPONENTIAL_FACTOR, RetryDecision, RetryPolicy, SplitMix64};
use proptest::prelude::*;

/// The archived worker-pool computation, verbatim — the reference the
/// delegation must match byte-for-byte (bounded domain: base/cap are the
/// pool's u32 policy bounds).
fn worker_reference_backoff(attempt: u8, base_millis: u64, cap_millis: u64) -> u64 {
    let shift = u32::from(attempt.saturating_sub(1)).min(31);
    let factor = 1u64.checked_shl(shift).unwrap_or(u64::MAX);
    let grown = base_millis.saturating_mul(factor);
    grown.min(cap_millis)
}

fn doubling_policy(base: u64, cap: u64, max_attempts: u8) -> RetryPolicy {
    RetryPolicy {
        base_millis: base,
        factor: EXPONENTIAL_FACTOR,
        cap_millis: cap,
        max_attempts,
        deadline_unix_seconds: None,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn backoff_matches_the_worker_reference_byte_for_byte(
        base in 1u64..=900_000,
        cap in 1u64..=900_000,
        attempt in 1u8..=255,
    ) {
        prop_assume!(cap >= base, "the pool policy validates cap >= base");
        let policy = doubling_policy(base, cap, 255);
        prop_assert_eq!(
            policy.backoff_millis(attempt),
            worker_reference_backoff(attempt, base, cap),
            "the delegated backoff is byte-identical on the pool's bound space"
        );
    }

    #[test]
    fn backoff_is_bounded_and_overflow_checked_for_every_attempt(
        base in 1u64..u64::MAX,
        cap in 1u64..u64::MAX,
        factor in 1u64..u64::MAX,
        attempt in 1u8..=255,
    ) {
        prop_assume!(cap >= base, "the policy validates cap >= base");
        let policy = RetryPolicy {
            base_millis: base,
            factor,
            cap_millis: cap,
            max_attempts: 255,
            deadline_unix_seconds: None,
        };
        let delay = policy.backoff_millis(attempt);
        prop_assert!(delay <= cap, "the cap is a hard ceiling: {delay} > {cap}");
        prop_assert!(delay >= base.min(cap), "the delay never falls below its base");
        // The delay never panics, never underflows the ladder's base lane.
        let _ = policy.backoff_jittered(attempt, &mut SplitMix64::new(7));
    }

    #[test]
    fn backoff_sequences_grow_monotonically_for_growth_factors(
        base in 1u64..=1_000_000,
        cap in 1u64..=1_000_000,
        factor in 2u64..=64,
        attempts in 1u8..=8,
    ) {
        prop_assume!(cap >= base, "the policy validates cap >= base");
        let policy = RetryPolicy {
            base_millis: base,
            factor,
            cap_millis: cap,
            max_attempts: 255,
            deadline_unix_seconds: None,
        };
        let mut previous = policy.backoff_millis(1);
        for attempt in 2..=attempts {
            let delay = policy.backoff_millis(attempt);
            prop_assert!(
                delay >= previous,
                "backoffs never shrink under a growth factor: attempt {attempt}"
            );
            previous = delay;
        }
        prop_assert_eq!(
            policy.backoff_millis(attempts),
            attempts_checked_pow(base, factor, u32::from(attempts - 1), cap),
            "the backoff equals base · factor^(attempt-1), capped"
        );
    }

    #[test]
    fn the_deadline_is_a_hard_stop_before_the_budget(
        failed_attempts in 1u8..=255,
        max_attempts in 1u8..=255,
        deadline in 1u64..=2_000_000_000,
        now in 0u64..=3_000_000_000,
    ) {
        let policy = RetryPolicy {
            base_millis: 100,
            factor: 2,
            cap_millis: 400,
            max_attempts,
            deadline_unix_seconds: Some(deadline),
        };
        let decision = policy.decide(failed_attempts, now);
        if now >= deadline {
            prop_assert!(
                matches!(decision, RetryDecision::DeadlineExceeded),
                "the horizon is a hard stop WHEREVER the budget stands: {decision:?}"
            );
        } else if failed_attempts >= max_attempts {
            prop_assert!(
                matches!(decision, RetryDecision::Exhausted),
                "inside the horizon the attempt budget governs: {decision:?}"
            );
        } else {
            prop_assert!(
                matches!(decision, RetryDecision::Retry { .. }),
                "inside the horizon with budget left, the ladder retries: {decision:?}"
            );
        }
    }

    #[test]
    fn splitmix64_streams_are_deterministic_per_seed(
        seed in any::<u64>(),
        draws in 0usize..=64,
    ) {
        let mut stream_a = SplitMix64::new(seed);
        let mut stream_b = SplitMix64::new(seed);
        for _ in 0..draws {
            let a = stream_a.next_u64();
            let b = stream_b.next_u64();
            prop_assert_eq!(a, b, "same seed, same stream — always");
        }
    }

    #[test]
    fn jittered_delays_only_lengthen_within_half_and_repeat_per_seed(
        delay in 1u64..=600_000,
        seed in any::<u64>(),
        draws in 1usize..=32,
    ) {
        let mut reference = SplitMix64::new(seed);
        let mut shadow = SplitMix64::new(seed);
        for _ in 0..draws {
            let jittered = daf_resilience::jittered_delay(delay, &mut reference);
            prop_assert!(
                jittered >= delay,
                "jitter never shortens a delay: {jittered} < {delay}"
            );
            prop_assert!(
                jittered <= delay.saturating_add(delay / 2),
                "jitter lengthens by at most half: {jittered}"
            );
            prop_assert_eq!(
                jittered,
                daf_resilience::jittered_delay(delay, &mut shadow),
                "same seed, same jitter — deterministic"
            );
        }
    }
}

/// The reference power (checked, saturating at the cap) for the growth
/// equality assertion.
fn attempts_checked_pow(base: u64, factor: u64, exp: u32, cap: u64) -> u64 {
    let pow = factor.checked_pow(exp).unwrap_or(u64::MAX);
    base.saturating_mul(pow).min(cap)
}

#[test]
fn the_ladder_walks_retry_then_exhaustion_then_horizon() {
    let policy = doubling_policy(50, 100, 3);
    // Attempt one failed: the delay is the base; the budget holds.
    assert_eq!(
        policy.decide(1, 1),
        RetryDecision::Retry { delay_millis: 50 },
        "attempt one retries after base"
    );
    assert_eq!(
        policy.decide(2, 1),
        RetryDecision::Retry { delay_millis: 100 },
        "attempt two retries after the doubled base"
    );
    // The budget spoke: the third consumed attempt leaves the ladder.
    assert_eq!(
        policy.decide(3, 1),
        RetryDecision::Exhausted,
        "the attempt budget dead-ends the ladder"
    );
    // The horizon outranks everything (hard stop BEFORE the budget).
    let bounded = RetryPolicy {
        deadline_unix_seconds: Some(10),
        ..doubling_policy(50, 100, 255)
    };
    assert_eq!(
        bounded.decide(1, 10),
        RetryDecision::DeadlineExceeded,
        "now AT the horizon is already past it (inclusive hard stop)"
    );
    assert_eq!(
        bounded.decide(1, 11),
        RetryDecision::DeadlineExceeded,
        "past the horizon the ladder stops"
    );
    assert_eq!(
        bounded.decide(255, 9),
        RetryDecision::Exhausted,
        "the exhausted ladder reports exhaustion when the horizon holds"
    );
}

#[test]
fn splitmix64_golden_sequences_are_pinned() {
    let mut seed_zero = SplitMix64::new(0);
    assert_eq!(
        seed_zero.next_u64(),
        0xe220_a839_7b1d_cdaf,
        "seed 0, draw 1"
    );
    assert_eq!(
        seed_zero.next_u64(),
        0x6e78_9e6a_a1b9_65f4,
        "seed 0, draw 2"
    );
    assert_eq!(
        seed_zero.next_u64(),
        0x06c4_5d18_8009_454f,
        "seed 0, draw 3"
    );
    let mut seed_forty_two = SplitMix64::new(42);
    assert_eq!(
        seed_forty_two.next_u64(),
        0xbdd7_3226_2feb_6e95,
        "seed 42, draw 1"
    );
    assert_eq!(
        seed_forty_two.next_below(0),
        0,
        "the zero bound is the documented no-op"
    );
    assert!(
        seed_forty_two.next_below(7) < 7,
        "the bound holds on every draw"
    );
}

#[test]
fn invalid_retry_policies_fail_closed_typed() {
    let zero_base = RetryPolicy {
        base_millis: 0,
        factor: 2,
        cap_millis: 100,
        max_attempts: 3,
        deadline_unix_seconds: None,
    };
    assert!(
        matches!(
            zero_base.validate(),
            Err(daf_resilience::RetryPolicyError::BaseMillis { base_millis: 0 })
        ),
        "a zero base is a typed refusal"
    );
    let zero_factor = RetryPolicy {
        base_millis: 10,
        factor: 0,
        cap_millis: 100,
        max_attempts: 3,
        deadline_unix_seconds: None,
    };
    assert!(
        matches!(
            zero_factor.validate(),
            Err(daf_resilience::RetryPolicyError::Factor { factor: 0 })
        ),
        "a zero factor is a typed refusal"
    );
    let cap_below_base = RetryPolicy {
        base_millis: 100,
        factor: 2,
        cap_millis: 50,
        max_attempts: 3,
        deadline_unix_seconds: None,
    };
    assert!(
        matches!(
            cap_below_base.validate(),
            Err(daf_resilience::RetryPolicyError::CapBelowBase {
                cap_millis: 50,
                base_millis: 100
            })
        ),
        "cap < base is a typed refusal"
    );
    let zero_budget = RetryPolicy {
        base_millis: 10,
        factor: 2,
        cap_millis: 100,
        max_attempts: 0,
        deadline_unix_seconds: None,
    };
    assert!(
        matches!(
            zero_budget.validate(),
            Err(daf_resilience::RetryPolicyError::NoAttempts { max_attempts: 0 })
        ),
        "a zero attempt budget is a typed refusal"
    );
    assert!(
        doubling_policy(10, 100, 3).validate().is_ok(),
        "the valid policy validates"
    );
}
