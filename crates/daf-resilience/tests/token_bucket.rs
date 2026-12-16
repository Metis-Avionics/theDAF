//! The fork-parity token-bucket proofs (`theDAF.toml [resilience].
//! token_bucket_mapping`): the fixed-window semantics the directus fork's
//! rate limiter runs — lazy window anchor at the first hit, FULL reset at
//! expiry, `msBeforeNext`-shaped retry-after, and the still-recorded
//! rejected consume (parity over preference).

#![cfg(feature = "token-bucket")]

use daf_resilience::token_bucket::{AcquireOutcome, TokenBucket};
use daf_resilience::{BucketConfigError, FrozenClock};
use std::sync::Arc;

fn limiter(points: u64, window_ms: u64) -> (TokenBucket, Arc<FrozenClock>) {
    let clock = Arc::new(FrozenClock::new(0));
    let limiter = TokenBucket::new(points, window_ms, clock.clone())
        .unwrap_or_else(|e| panic!("the test policies are valid: {e}"));
    (limiter, clock)
}

#[test]
fn token_bucket_matches_the_fork_limiter_semantics() {
    let (mut limiter, clock) = limiter(50, 1_000); // the fork defaults: 50 points / 1s
    // First hit opens the window lazily (the fork's isFirstInDuration).
    let first = limiter.try_acquire().unwrap_or(AcquireOutcome::Exhausted {
        remaining: 99,
        retry_after_ms: 0,
    });
    assert!(
        matches!(
            first,
            AcquireOutcome::Granted {
                remaining: 49,
                window_reset_ms: 1_000
            }
        ),
        "hit one: 49 remaining, the full window as the reset evidence: {first:?}"
    );
    // Mid-window consumes draw the allowance down without refusals.
    for _ in 1..50 {
        let next = limiter.try_acquire().unwrap_or(AcquireOutcome::Exhausted {
            remaining: 99,
            retry_after_ms: 0,
        });
        assert!(
            matches!(next, AcquireOutcome::Granted { .. }),
            "the fifty-point window admits fifty: {next:?}"
        );
    }
    let drained = limiter.try_acquire().unwrap_or(AcquireOutcome::Granted {
        remaining: 99,
        window_reset_ms: 0,
    });
    assert!(
        matches!(drained, AcquireOutcome::Exhausted { .. }),
        "the 51st hit inside the window refuses: {drained:?}"
    );
    // At the window's expiry the allowance returns WHOLLY and re-anchors.
    clock.set_millis(1_000);
    let reset = limiter.try_acquire().unwrap_or(AcquireOutcome::Exhausted {
        remaining: 99,
        retry_after_ms: 0,
    });
    assert!(
        matches!(
            reset,
            AcquireOutcome::Granted {
                remaining: 49,
                window_reset_ms: 1_000
            }
        ),
        "expiry = full reset, lazy re-anchor: {reset:?}"
    );
}

#[test]
fn rejected_overconsumption_still_records_parity() {
    let (mut limiter, _) = limiter(5, 1_000);
    for _ in 0..5 {
        let _ = limiter.try_acquire();
    }
    let refused = limiter.try_acquire().unwrap_or(AcquireOutcome::Granted {
        remaining: 99,
        window_reset_ms: 0,
    });
    assert!(
        matches!(
            refused,
            AcquireOutcome::Exhausted {
                remaining: 0,
                retry_after_ms: 1_000
            }
        ),
        "the refusal names the fork's retry-after shape: {refused:?}"
    );
    assert_eq!(
        limiter.consumed_in_window(),
        6,
        "the REJECTED consume is still recorded (the fork's incrby penalizes overshoot)"
    );
    // One more batch rides the same window: still recorded, still refused.
    let batch = limiter
        .try_acquire_weighted_at(2, 10)
        .unwrap_or(AcquireOutcome::Granted {
            remaining: 99,
            window_reset_ms: 0,
        });
    assert!(
        matches!(batch, AcquireOutcome::Exhausted { .. }),
        "the refused batch still recorded its weight: {batch:?}"
    );
    assert_eq!(limiter.consumed_in_window(), 8, "5 + refused 1 + batch 2");
}

#[test]
fn retry_after_maps_ms_before_next() {
    let (mut limiter, clock) = limiter(1, 60_000); // one per minute
    let first = limiter.try_acquire().unwrap_or(AcquireOutcome::Exhausted {
        remaining: 99,
        retry_after_ms: 0,
    });
    assert!(
        matches!(first, AcquireOutcome::Granted { remaining: 0, .. }),
        "the single point grants: {first:?}"
    );
    clock.set_millis(9_000);
    let refused = limiter.try_acquire().unwrap_or(AcquireOutcome::Granted {
        remaining: 99,
        window_reset_ms: 0,
    });
    let retry_after_ms = match refused {
        AcquireOutcome::Exhausted { retry_after_ms, .. } => retry_after_ms,
        other => panic!("a drained window refused: {other:?}"),
    };
    assert_eq!(
        retry_after_ms, 51_000,
        "Retry-After / REQUESTS_EXCEEDED retry_after = msBeforeNext (window reset − now)"
    );
    // The zero env forms are the loud typed refusals, never an admit-all limiter.
    assert!(
        matches!(
            TokenBucket::new(0, 60_000, Arc::new(FrozenClock::new(0))),
            Err(BucketConfigError::Capacity { .. })
        ),
        "the zero-points env value is a typed refusal"
    );
    assert!(
        matches!(
            TokenBucket::new(1, 0, Arc::new(FrozenClock::new(0))),
            Err(BucketConfigError::LeakRate { .. })
        ),
        "the zero-duration env value is a typed refusal"
    );
}
