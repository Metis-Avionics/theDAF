//! The bucket invariants — proptest-verified at the boundary
//! (`theDAF.toml [resilience].bucket_invariants`):
//!
//! * the allowance never leaves `[0, capacity]` (never negative, never over);
//! * time ALONE never shrinks the allowance (monotone leak under a monotone
//!   clock) and keeps the sub-token fraction EXACT (integer anchor);
//! * a grant lowers the allowance by exactly the weight; a refusal and an
//!   overflow rejection lower it by NOTHING;
//! * `weight > capacity` is the loud-typed `BucketError::BucketOverflow`;
//! * the zero forms of the policy are typed refusals (no Default, fail
//!   closed at every boundary).

use daf_resilience::{BucketConfig, BucketConfigError, BucketError, FrozenClock, LeakyBucket};
use proptest::prelude::*;
use std::sync::Arc;

fn bucket_with(
    capacity: u64,
    leak_ms_per_token: u64,
    start_millis: u64,
) -> (LeakyBucket, Arc<FrozenClock>) {
    let clock = Arc::new(FrozenClock::new(start_millis));
    let bucket = LeakyBucket::new(
        BucketConfig {
            capacity,
            leak_ms_per_token,
        },
        clock.clone(),
    )
    .unwrap_or_else(|e| panic!("the proptest strategies build valid policies: {e}"));
    (bucket, clock)
}

#[test]
fn bucket_semantics_are_pinned_golden() {
    let (mut bucket, clock) = bucket_with(10, 100, 0);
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
    clock.set_millis(50);
    assert_eq!(bucket.available(), 0, "sub-token time drains nothing yet");
    clock.set_millis(150);
    assert_eq!(
        bucket.available(),
        1,
        "the steady leak returned exactly one token per interval"
    );
    clock.set_millis(199);
    assert_eq!(
        bucket.available(),
        1,
        "the integer anchor keeps the fraction exact"
    );
    clock.set_millis(200);
    assert_eq!(
        bucket.available(),
        2,
        "the next whole token at two intervals"
    );
    assert!(
        !bucket.try_acquire_at(7, 200).unwrap_or(true),
        "the mid-drain batch needing MORE than the allowance refuses as a whole"
    );
    assert!(
        bucket.try_acquire_at(2, 200).unwrap_or(false),
        "the mid-drain grant takes exactly the leaked allowance"
    );
    assert_eq!(bucket.available_at(200), 0, "2 leaked minus 2 granted");
}

#[test]
fn weight_over_capacity_is_a_typed_bucket_overflow() {
    let (mut bucket, _) = bucket_with(5, 10, 0);
    let overflow = bucket.try_acquire_at(6, 0);
    assert!(
        matches!(
            overflow,
            Err(BucketError::BucketOverflow {
                weight: 6,
                capacity: 5
            })
        ),
        "the overflow is loud-typed with both shapes: {overflow:?}"
    );
    assert_eq!(bucket.available(), 5, "the overflow rejected NOTHING");
    assert!(
        bucket.acquire_at(6).is_err(),
        "the clock-reading batch op surfaces the same loud overflow"
    );
    assert!(
        bucket.try_acquire().is_ok(),
        "unit weight fits a live capacity"
    );
}

#[test]
fn drained_refusals_consume_nothing() {
    let (mut bucket, _) = bucket_with(4, 10, 0);
    assert!(
        bucket.acquire_at(4).unwrap_or(false),
        "the capacity burst drains the bucket"
    );
    let refused = bucket.try_acquire_at(1, 0);
    assert!(
        matches!(refused, Ok(false)),
        "a drained bucket refuses WITHOUT error: {refused:?}"
    );
    assert_eq!(bucket.available(), 0, "the refusal charged nothing");
    // Batch semantics: the weights ride together as one grant.
    assert_eq!(
        bucket.available_at(10),
        1,
        "one token leaked back by the interval"
    );
    assert!(
        matches!(bucket.try_acquire_at(2, 10), Ok(false)),
        "a batch needing MORE than available is refused as a WHOLE"
    );
    assert_eq!(
        bucket.available_at(10),
        1,
        "the batch refusal charged nothing"
    );
    assert!(
        bucket.try_acquire_at(1, 10).unwrap_or(false),
        "the single token grants"
    );
    assert_eq!(
        bucket.available_at(40),
        3,
        "the leak continues from where the grant left off (30ms = 3 tokens)"
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn a_monotone_clock_never_grows_the_usage_level(
        capacity in 1u64..=10_000,
        leak_ms_per_token in 1u64..=5_000,
        timeline in proptest::collection::vec((1u64..=2_000, 0u32..=20_000), 0..200),
    ) {
        let (mut bucket, clock) = bucket_with(capacity, leak_ms_per_token, 0);
        let mut now = 0u64;
        let mut available_before = bucket.available_at(0);
        for (delta, weight) in timeline {
            // 1. time ALONE never shrinks the allowance (monotone leak), and
            //    the allowance never leaves [0, capacity].
            now = now.saturating_add(delta);
            let leaked_to = bucket.available_at(now);
            prop_assert!(
                leaked_to >= available_before,
                "time alone never shrinks the allowance: {leaked_to} < {available_before}"
            );
            prop_assert!(leaked_to <= capacity, "the allowance never exceeds capacity");
            // 2. the weight's verdict: grant → allowance − weight; refuse or
            //    overflow → allowance unchanged.
            let verdict = bucket.try_acquire_at(weight, now);
            let after = bucket.available_at(now);
            if u64::from(weight) > capacity {
                prop_assert!(
                    matches!(
                        verdict,
                        Err(BucketError::BucketOverflow {
                            weight: _,
                            capacity: c
                        }) if c == capacity
                    ),
                    "the over-capacity weight is the loud-typed overflow: {verdict:?}"
                );
                prop_assert_eq!(after, leaked_to, "the overflow charged nothing");
            } else if matches!(verdict, Ok(true)) || weight == 0 {
                prop_assert_eq!(
                    after,
                    leaked_to.saturating_sub(u64::from(weight)),
                    "a granted weight lowers the allowance by EXACTLY its weight"
                );
            } else {
                prop_assert!(matches!(verdict, Ok(false)), "only refusals remain: {verdict:?}");
                prop_assert_eq!(after, leaked_to, "a refusal charged nothing");
            }
            available_before = after;
            // 3. the allowance NEVER leaves its shape, under any storm.
            prop_assert!(after <= capacity, "the storm never exceeds capacity");
            prop_assert!(
                bucket.available_at(now.saturating_add(1)) >= after,
                "one more tick never shrinks the allowance"
            );
            let _ = clock.peek_millis();
        }
    }

    #[test]
    fn the_subtoken_fraction_is_exact_under_arbitrary_intervals(
        capacity in 1u64..=100,
        leak_ms_per_token in 1u64..=1_000,
        wait in 0u64..=10_000,
    ) {
        let (mut bucket, _) = bucket_with(capacity, leak_ms_per_token, 0);
        assert!(
            bucket.try_acquire_at(capacity as u32, 0).unwrap_or(false) || capacity == 0,
            "the storm starts by draining the burst"
        );
        let drained = bucket.available_at(0);
        prop_assert_eq!(drained, 0, "the burst drained the allowance");
        bucket.available_at(wait);
        // The allowance after `wait` is EXACTLY floor(wait / interval) — the
        // integer anchor loses no fraction.
        let expected = (wait / leak_ms_per_token).min(capacity);
        prop_assert_eq!(
            bucket.available_at(wait),
            expected,
            "the leak is integer-exact"
        );
    }
}

#[test]
fn zero_policies_are_typed_refusals() {
    assert!(
        matches!(
            BucketConfig {
                capacity: 0,
                leak_ms_per_token: 10
            }
            .validate(),
            Err(BucketConfigError::Capacity { capacity: 0 })
        ),
        "a zero capacity is a typed refusal"
    );
    assert!(
        matches!(
            BucketConfig {
                capacity: 10,
                leak_ms_per_token: 0
            }
            .validate(),
            Err(daf_resilience::BucketConfigError::LeakRate {
                leak_ms_per_token: 0
            })
        ),
        "a zero leak is a typed refusal"
    );
    assert!(
        BucketConfig {
            capacity: 10,
            leak_ms_per_token: 10
        }
        .validate()
        .is_ok(),
        "the valid policy validates"
    );
}
