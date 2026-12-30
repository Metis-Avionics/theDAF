//! `daf-resilience` — the resilience primitives authority for the Data
//! Access Factory. ONE authority per concept (the user directive, verbatim
//! in intent): leaky-bucket tokens, exponential backoff + retries, and
//! circuit breakers are theDAF primitives, not per-crate reimplementations.
//!
//! * [`bucket`] — the `LeakyBucket`: steady-leak rate semantics with burst =
//!   capacity, batch weights, monotone-leak invariants, and loud typed
//!   overflow rejection (`BucketError::BucketOverflow`);
//! * [`retry`] — the `RetryPolicy`: bounded, overflow-checked exponential
//!   backoff, attempt budgets, consumer-supplied deadlines honored as hard
//!   stops, deterministic seeded SplitMix64 jitter (the suite's
//!   only-randomness convention), and the `RetryClass` trait failures are
//!   classified through;
//! * [`breaker`] — the `CircuitBreaker`: closed → open → half-open →
//!   recovered, a SINGLE half-open probe, consecutive-failure thresholds,
//!   LOUD transitions (event enum + timestamps), classifier-fed failures
//!   only (payload faults never feed it).
//!
//! Compile-forbidden `unsafe` (the workspace `unsafe_code = "forbid"` row).
//! Sync-first, tokio-free core (the
//! async glue stays with the consumers — the same law daf-crypto holds);
//! policy-sized configs with NO `Default`: `validate()`-style constructors
//! fail closed, and clocks are INJECTED (`clock::Clock`), so timelines are
//! deterministic and the proptest invariants are honest.
//!
//! # Consumer map (how the DAF ecosystem consumes this crate)
//!
//! * **directus-rs core rate-limiter port** (the `REQUESTS_EXCEEDED`
//!   semantics): the probed fork limiter (rate-limiter-flexible 7.2.0) runs
//!   a FIXED-WINDOW counter (`points`/`duration`, full reset at window
//!   expiry, `msBeforeNext` on rejection) — that is the feature-gated
//!   `token_bucket::TokenBucket`, not the steady leak. The mapping decision
//!   and evidence are pinned in `theDAF.toml [resilience].
//!   directus_limiter_mapping` and the module docs of [`token_bucket`].
//!   Steady-rate consumers (worker dispatch throttles, scheduler fairness)
//!   take [`bucket::LeakyBucket`] — the default surface.
//! * **agents / worker retries**: `retry::RetryPolicy` sizes from consumer
//!   policy (base/factor/cap/attempts/deadline); failures classify through
//!   `retry::RetryClass`; deadlines are the NIS2/CER horizons the consumer
//!   supplies — always hard stops.
//! * **router / worker breakers**: `breaker::CircuitBreaker` —
//!   daf-messaging's per-worker ladder delegates to it (the worker's own
//!   tests are the parity spec); the router rung-ladder consumes the same
//!   transition machine.
//!
//! Contract: `theDAF.toml [resilience]` (+ the pytest machine check).

pub mod breaker;
pub mod bucket;
pub mod clock;
#[cfg(all(feature = "loom", test))]
pub mod loom_model;
#[cfg(all(feature = "loom", not(test)))]
#[allow(dead_code)]
pub mod loom_model;
pub mod retry;
#[cfg(feature = "token-bucket")]
pub mod token_bucket;

pub use breaker::{
    BreakerConfig, BreakerConfigError, BreakerDecision, BreakerEvent, BreakerState, CircuitBreaker,
};
pub use bucket::{
    BUCKET_ERROR_ONE_AUTHORITY, BucketConfig, BucketConfigError, BucketError, LeakyBucket,
};
pub use clock::{Clock, FrozenClock, MonotonicClock};
pub use retry::{
    EXPONENTIAL_FACTOR, FailureClass, RetryClass, RetryDecision, RetryPolicy, RetryPolicyError,
    SplitMix64, jittered_delay,
};
#[cfg(feature = "token-bucket")]
pub use token_bucket::{AcquireOutcome, TokenBucket};
