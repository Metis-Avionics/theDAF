# daf-resilience — the consumer map

The resilience primitives are ONE authority per concept (the user
directive): leaky-bucket tokens, exponential backoff + retries, and circuit
breakers are theDAF primitives in `crates/daf-resilience` (0.1.0) — not
per-crate reimplementations. `theDAF.toml [resilience]` binds the contract;
this file is the "who consumes what and how" annex.

## What the crate is

* **Sync-first, tokio-free core** — the same law daf-crypto holds. No async
  runtime appears in the crate; consumers glue async onto the sync ops
  (the worker's tokio runner already did exactly this over its pure pool).
* **Policy-sized configs, no `Default`** — a zero capacity/rate/threshold
  is a typed loud refusal; sizing is an operator decision every wave states.
* **Injected clocks** — every primitive reads time through
  `daf_resilience::Clock` (`Arc<dyn Clock>`). Production callers inject
  `MonotonicClock`; tests/loom models inject `FrozenClock` and drive
  synthetic timelines. Determinism is a constructor argument.
* **`#![forbid(unsafe_code)]`** throughout.

## The three authorities

| Concept | Authority type | Semantics |
|---------|----------------|-----------|
| Rate limiting | `bucket::LeakyBucket` | burst = capacity; steady leak (integer-exact anchor, no float, no drift); `try_acquire` (unit) / `acquire_at(weight)` (batch) / `available()`; `weight > capacity` → `BucketError::BucketOverflow` (loud-typed) |
| Retry | `retry::RetryPolicy` + `retry::RetryClass` | bounded, overflow-checked exponential backoff (`backoff_millis(attempt)`), attempt budgets, consumer-supplied deadlines as hard stops, deterministic seeded SplitMix64 jitter (opt-in, never ambient) |
| Circuit breaking | `breaker::CircuitBreaker` | Closed → Open → HalfOpen; single half-open probe; consecutive-failure thresholds; LOUD transitions (`BreakerEvent::{Opened,Probing,Recovered}`, timestamped on the injected clock); failures classify through `RetryClass` — payload faults never feed it |

## How each DAF surface consumes it

### 1. directus-rs — the core rate-limiter port (the `REQUESTS_EXCEEDED` semantics)

**The probe (evidence, 2026-12-15):** the fork's `api/src/rate-limiter.ts`
builds its limiter from `rate-limiter-flexible` 7.2.0. Reading
`lib/RateLimiterMemory.js` + `lib/component/MemoryStorage/JavaScriptSource
MemoryStorage.js`:

* the store is a **fixed-window counter** — `incrby(key, points)` ADDS the
  consumed points; the record expires a full `duration` after its FIRST hit
  and then resets COMPLETELY (`set()` on the expired record). **There is no
  steady leak anywhere in the memory store** — a leaky bucket cannot
  reproduce the fork's mid-window burst behavior.
* rejection fires when `consumedPoints > points`, and the rejected consume
  is STILL RECORDED (overshoot penalizes the window).
* consumers surface `RateLimiterRes::msBeforeNext` exactly: the IP
  middleware builds `Retry-After` + `HitRateLimitError{limit: points,
  reset}`, the WS controller builds
  `REQUESTS_EXCEEDED "Too many messages, retry after {ms}ms"`.

**The mapping decision (also pinned in `theDAF.toml [resilience].
directus_limiter_mapping`):** the port consumes the FEATURE-GATED
`token_bucket::TokenBucket` (`crate feature "token-bucket"`) — not the
steady-leak `LeakyBucket`:

| the fork | the port |
|----------|----------|
| `RATE_LIMITER_POINTS` (env `points`, default 50) | `TokenBucket::new(points, window_ms, clock)` |
| `RATE_LIMITER_DURATION` (env seconds, default 1) | `window_ms = duration · 1000` |
| `consume(key, weight)` | `try_acquire_weighted_at(weight, now)` → `Result<AcquireOutcome, BucketError>` |
| window anchored at first hit, full reset at expiry | same (lazy anchor; whole allowance back) |
| `remainingPoints` | `AcquireOutcome::remaining` |
| `msBeforeNext` | `Exhausted{retry_after_ms}` / `Granted{window_reset_ms}` — one-to-one onto `Retry-After`, `HitRateLimitError.reset` and `REQUESTS_EXCEEDED.retry_after` |
| rejected consume still recorded | same (parity over preference) |
| a weight over `points` | **One owned deviation:** the typed `BucketError::BucketOverflow` (loud-typed; the fork would record-and-reject — the directus lanes only ever consume 1) |

The per-key fork shape (Redis store per-IP/key buckets) maps to one
`TokenBucket` per key. `LeakyBucket` stays the DEFAULT surface for every
steady-rate need that is not fork-parity (dispatch throttles, scheduler
fairness, outbound burst shaping): burst = capacity, then a steady leak.

### 2. agents / worker retries — `retry::RetryPolicy`

* Sizing: construct `RetryPolicy { base_millis, factor, cap_millis,
  max_attempts, deadline_unix_seconds }` from consumer policy; `validate()`
  fails every bad shape closed (zero base, zero factor, cap < base, zero
  attempts — all typed `RetryPolicyError`s).
* The ladder: `decide(failed_attempts, now_unix_seconds)` →
  `Retry{delay_millis} | Exhausted | DeadlineExceeded`. The deadline is the
  consumer-supplied NIS2/CER horizon — a HARD stop checked BEFORE the budget
  (a policy never invents a horizon).
* Classification: failures implement `retry::RetryClass` (→ `Transient |
  Terminal | DeadlineExceeded`). Transient feeds the ladder; Terminal/
  DeadlineExceeded stop it.
* Jitter: `backoff_jittered(attempt, &mut SplitMix64)` — deterministic per
  seed (the suite's only-randomness convention), at most +50%, never
  shortens, still capped.

**The worker already delegates:** daf-messaging's pool sizes
`RetryPolicy` from `WorkerPoolConfig` (factor =
`EXPONENTIAL_FACTOR`, the classic doubling) and delegates the backoff
NUMBER to it — byte-identical against the archived in-pool computation
(proven by `tests/retry.rs:
backoff_matches_the_worker_reference_byte_for_byte`); the pool keeps its
`AttemptsExhausted` / envelope-deadline dead-letter lanes (parity-belted).

### 3. router / worker breakers — `breaker::CircuitBreaker`

* daf-messaging's per-worker `BreakerLadder` is a thin loud view over the
  shared machine: worker-named `WorkerEvent` mapping, pool-time injection
  (`*_at(now_ms)` pure cores), policy parity belts. Its worker tests are
  the byte-identity spec and pass unchanged.
* The router's rung-ladder (and later directus-rs surfaces) consume the
  SAME machine: `may_claim*()` → `Allow | GrantProbe(event) | Refuse`,
  `on_success*()` → `Option<Recovered>`, `on_failure(failure_classified)`
  → `Option<Opened>` (only Transient-class failures feed it).
* The transition table is proptest-pinned and loom-modeled under every
  interleaving (`cargo test -p daf-resilience --features loom loom_model`).

## Testing discipline (the mandate, applied)

* **proptest at every boundary** — bucket storms (allowance shape, monotone
  leak, exact integer fraction, overflow loudness, free refusals), backoff
  bounds/overflow under arbitrary policies, worker byte-identity, deadline
  hard stops, SplitMix64/ jitter determinism.
* **Negative cases typed loud** — zero capacity/rate (`BucketConfigError`),
  zero threshold/window (`BreakerConfigError`), zero base/factor,
  cap<basis, zero budget (`RetryPolicyError`).
* **loom** — the breaker transition machine, cfg-gated (`loom` feature),
  documented against loom's compile-time five-thread budget.
* **soak** — `DAF_RESILIENCE_SOAK=1` flag-gated bounded seed-reproducible
  storm (default off), like the worker and TLS soak gates.
* **Power-of-Ten/tetanus** — zero debt in the new crate modulo the known
  rule-1 false positive (the `#![forbid(unsafe_code)]` attribute line
  itself; the checker flags the WORD, not an unsafe block — the class is
  noted, the attribute stays).

## Publish order

`daf-resilience` is the leaf-of-leaves (no sibling dependencies; thiserror
only). It publishes FIRST alongside `daf-crypto` — see
`scripts/publish_crates_io.sh` (order recorded in the script header and the
CHANGELOG notes). crates.io batching remains owner-deferred.
