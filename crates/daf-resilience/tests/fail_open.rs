//! Fail-open sweep regressions (2026-12-19): zero-weight limiter bypass,
//! invalid retry policy, and silent breaker-config clamping.

use std::sync::Arc;

use daf_resilience::{
    BreakerConfig, BucketConfig, EXPONENTIAL_FACTOR, FrozenClock, LeakyBucket, RetryDecision,
    RetryPolicy,
};

#[test]
#[should_panic(expected = "pre-validated non-zero")]
fn breaker_from_validated_zero_bounds_panic_not_clamp() {
    let _ = BreakerConfig::from_validated(0, 0);
}

#[test]
fn invalid_retry_policy_is_exhausted_never_immediate() {
    let zero_base = RetryPolicy {
        base_millis: 0,
        factor: EXPONENTIAL_FACTOR,
        cap_millis: 1_000,
        max_attempts: 3,
        deadline_unix_seconds: None,
    };
    assert_eq!(zero_base.decide(1, 1_000), RetryDecision::Exhausted);
    assert_eq!(zero_base.backoff_millis(1), u64::MAX);
    let valid = RetryPolicy {
        base_millis: 100,
        factor: EXPONENTIAL_FACTOR,
        cap_millis: 1_000,
        max_attempts: 3,
        deadline_unix_seconds: None,
    };
    assert_eq!(valid.decide(0, 1_000), RetryDecision::Exhausted);
    assert_eq!(valid.backoff_millis(0), u64::MAX);
}

#[test]
fn leaky_bucket_zero_weight_never_grants() {
    let clock = Arc::new(FrozenClock::new(0));
    let mut bucket = LeakyBucket::new(
        BucketConfig {
            capacity: 10,
            leak_ms_per_token: 100,
        },
        clock,
    )
    .unwrap();
    assert_eq!(bucket.try_acquire_at(0, 0), Ok(false));
    assert_eq!(bucket.acquire_at(0), Ok(false));
    assert_eq!(bucket.available_at(0), 10, "zero weight consumed nothing");
}

#[cfg(feature = "token-bucket")]
#[test]
fn token_bucket_zero_weight_never_grants_or_anchors() {
    use daf_resilience::token_bucket::{AcquireOutcome, TokenBucket};
    let clock = Arc::new(FrozenClock::new(0));
    let mut limiter = TokenBucket::new(50, 1_000, clock).unwrap();
    let outcome = limiter.try_acquire_weighted(0).unwrap();
    assert!(
        matches!(outcome, AcquireOutcome::Exhausted { remaining: 50, .. }),
        "zero weight refused with full allowance intact: {outcome:?}"
    );
}
