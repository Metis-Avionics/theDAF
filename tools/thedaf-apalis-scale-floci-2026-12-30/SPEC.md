# SPEC — theDAF scalability implementation

Pack: `thedaf-apalis-scale-floci-2026-12-30/`, Lane A (docs/design), 2026-12-30.
This is the build spec the implementation lane follows. Design provenance:
`DESIGN-RECOVERY.md` in this pack. Local only; nothing pushed.

Conventions: every constant below is either **[recovered]** (carried from a
2026-12-25 pack, scope noted) or **[spec default]** (set fresh by this
spec; a starting value for the implementation lane to calibrate, not a
recovered design target). Scope labels are mandatory on every measured
number the implementation lane reports.

## 0A. Substrate positioning (Leo, 2026-12-30)

The machinery this spec defines — memory pool, process pool,
scheduling, admission/backpressure — is the **compute orchestration
substrate** for the whole Metis estate, not a theDAF app feature.
Consequences for everything built to this spec:

- The substrate owns scheduling, pooling and backpressure; consumers
  (theDAF composition crates, mitred DAG stages, future repos) plug
  job types into it and never re-implement those concerns.
- Its internal API (submit/acquire/tier-select/KPI-emit, see
  SUBSTRATE.md §2) is **versioned** — this spec is substrate v1.
  Breaking changes require a new version and a migration note.
- Existing hand-rolled worker/pool logic is inventoried in
  MIGRATION-INVENTORY.md; entries migrate only through the
  differential-proof door in §0.4 below.
- Full positioning: `SUBSTRATE.md` in this pack.

## 0. Non-negotiables (inherited rulings)

1. Tokio executes, Apalis schedules. CPU work never runs on async
   workers — `spawn_blocking` or a Rayon pool behind it.
2. Delivery is at-least-once; effects are idempotent by
   `(tenant, lane, idempotency_key)`. **Exactly-once is never claimed.**
3. Postgres is the primary durable backend. HelixDB, when built, is an
   AP-labelled fallback. **SQLite is refused** as backend and as test
   substitute. In-memory is prototype-only and labelled as such.
4. daf-messaging's hand-rolled substrate (4,464 lines, count as recorded
   2026-12-25) is **not** removed or bypassed by this work. Apalis wiring
   is additive; replacing any daf-messaging behaviour requires a
   differential proof first (fixture corpus, TP/FP/FN/TN + request
   counts where the lane has verdicts, or before/after KPI capture per
   §5 where it does not).
5. Every failure to admit, acquire or complete is a **typed** outcome.
   No silent drops, no silent allocation fallbacks, no silent downgrade
   to an unbounded path.

## 1. Execution tiers

| Tier | Runtime | For | Rules |
|---|---|---|---|
| T0 async | Tokio tasks | IO, queue claim/heartbeat, orchestration, timers | No blocking calls; per-attempt `time::timeout`; `CancellationToken` propagated |
| T1 CPU | Rayon pool, entered via `spawn_blocking` | Batch transforms, scoring, Monte Carlo, template matching | Immutable partials, ordered collect, single ordered reduction; serial path exists and is bit-identical (tested) |
| T2 GPU | wgpu, feature-gated, off by default | Monte Carlo-class kernels only, when an adapter is detected | CPU (T1) is the oracle; GPU output accepted only within the kernel's stated tolerance; result carries `gpu(tolerance)` provenance; **no adapter → labelled CPU fallback, never an error, never a requirement** |
| T3 aggregation | Polars (LazyFrame) | KPI rollups, evidence/result aggregation over completed job outputs | Runs on T1 (blocking); streaming/collect bounded by the memory pool (§2); deterministic: fixed sort keys before any collect that feeds a verdict or report |

Determinism contract (all tiers): backend provenance recorded on every
result — `serial`, `rayon(N)`, `gpu(tol)`, `cpu-fallback(reason)`.
Float reduction order is fixed by construction (index order), never by
completion order. GPU bit-equality is never claimed.

## 2. Bounded memory pool **[spec default — new in this pack]**

Purpose: cap the working set of in-flight job payloads and aggregation
buffers so load cannot translate into unbounded allocation.

Semantics:

- **Fixed capacity.** The pool is created with a fixed number of slots
  and a fixed slot size (bytes). Total pool memory = slots × slot size,
  allocated up front. Capacity is configuration, not discovered at
  runtime; changing it requires restart.
- **Reuse.** A released slot returns to the pool for reuse. Slots are
  zeroed or explicitly reset on release before reuse; a slot never
  carries a previous job's bytes into the next job.
- **Acquisition is non-growing.** `acquire()` returns a slot or a typed
  refusal. The pool **never** allocates beyond capacity, never spills to
  a heap fallback, never blocks indefinitely:
  - `acquire()` — immediate; on exhaustion returns
    `PoolExhausted { in_use, capacity }`.
  - `acquire_timeout(d)` — bounded wait; on expiry returns the same
    typed refusal. Unbounded wait is not offered by the API.
- **Exhaustion = typed shed.** Callers map `PoolExhausted` to the lane's
  load-shedding outcome (§3): the job is shed or requeued-with-backoff
  per lane policy, and the shed is counted in the KPI set (§5). A pool
  refusal must never surface as a panic, an OOM, or a silent retry loop.
- **Oversize payloads.** A payload larger than one slot is refused
  typed (`PayloadTooLarge { size, slot_size }`) at admission, before
  enqueue — not truncated, not chunked silently. Large artefacts travel
  by reference (evidence refs), consistent with the recovered job
  payload design.
- **Accounting.** Pool exposes `in_use`, `capacity`, `acquire_total`,
  `exhausted_total` for the KPI set. Utilisation = `in_use / capacity`.

Spec defaults (starting values, calibrate per §5): slot size 64 KiB,
slots 1,024 → 64 MiB pool ceiling. **[spec default]**

## 3. Apalis backpressure

Per lane (a lane = one job type on its own worker/pool):

- **Bounded admission.** Each lane has a queue-depth bound. Enqueue at
  the bound returns typed `Shed { depth, bound }` — the recovered shape
  from the 2026-12-25 lanes (bound **256** per lane **[recovered]**,
  native-scan/verify/quantify packs). On the durable Postgres backend,
  the bound is enforced **inside the enqueue transaction** under a
  per-(tenant, lane) advisory lock **[recovered]** — an in-memory
  counter is not enforcement.
- **Per-worker concurrency.** Each worker's concurrency is configured
  per lane (`WorkerBuilder` concurrency), independent across lanes; a
  wedged lane cannot consume another lane's workers. CPU-tier work is
  additionally bounded by the Rayon pool size and the memory pool (§2).
- **Admission semaphore.** In-process admission uses a Tokio
  `Semaphore` sized to the lane bound **[recovered pattern]**; permits
  are released on completion, refusal, or lease loss — never leaked
  (the recovered F4 closure: release refunds the attempt).
- **Rate limit.** Apalis rate-limit layer per lane; the limit is a
  per-lane config value. Spec default: no rate limit until §5
  saturation measurement sets one per lane. **[spec default]**
- **Typed load-shedding.** Shed reasons are an enum, counted separately:
  `QueueFull`, `PoolExhausted`, `RateLimited`, `TenantQuota`,
  `LaneClosed` (backend unavailable / durability required but not
  configured). Per-tenant queue-depth quotas apply on top of the lane
  bound **[recovered]**. A shed is a first-class outcome in the KPI set,
  never a log-only event.
- **Retries.** `RetryPolicy` with backoff; handlers return transient
  errors only for idempotent steps within the attempt bound
  **[recovered]**. Non-retryable or bound-spent failures dead-letter
  with a typed reason. Ambiguous external effects are never retried.
- **Leases.** Claim via `FOR UPDATE SKIP LOCKED` on Postgres; heartbeat
  extends the owner's lease only; expiry requeues or dead-letters;
  stale-owner commit refused **[recovered]**.
- **Wall-clock caps** per job, with cooperative cancel and join-before-
  commit (no zombie egress) **[recovered]**: scan-class 60 s,
  verify-class 120 s, quantify-class 600 s; new lanes pick a cap at
  registration — a lane without a cap does not start.

## 4. Backends

| Backend | Role | Semantics |
|---|---|---|
| Postgres (`apalis-postgres`) | Primary, CP | Durable; atomic evidence+done commit; leases per §3 |
| HelixDB (custom `Backend` over theSix L5) | Fallback, **AP-labelled** | Availability kept; double-delivery possible, dedupe absorbs; outputs labelled AP-sourced. Status: design-only at spec time; this spec does not require it built |
| In-memory | Prototype/dev only | Labelled non-durable in every output; never used to support a durability claim |
| SQLite | **Refused** | Not a backend, not a test substitute |

## 5. KPI set — structured metrics **[spec default — new in this pack]**

Emitted as structured metrics (named series with `{tenant, lane, tier}`
labels), sampled per lane. Definitions are normative; the implementation
lane reports measured values with host + load scope labels.

| KPI | Definition | Unit / form |
|---|---|---|
| Throughput | Jobs completed per second, per lane, over the reporting window | jobs/s, gauge + windowed rate |
| Latency p50 / p95 / p99 | Enqueue→complete duration per lane, histogram | ms, histogram buckets |
| Queue depth | Current admitted-but-not-claimed jobs per lane | count, gauge |
| Shed rate | Shed outcomes per second and as a fraction of admission attempts, split by shed reason (§3) | /s and ratio |
| Pool utilisation | Memory-pool `in_use / capacity` (§2), plus `exhausted_total` rate | ratio 0–1, gauge |
| Error rate | Failed jobs (dead-lettered + errored) / completed+failed, per lane | ratio |
| Saturation point | The offered load (jobs/s) at which p99 latency exceeds 10× its unloaded value **or** shed rate exceeds 1% of admissions, whichever comes first, measured by stepped load increase on a stated host | jobs/s, per lane, host-labelled |

Rules:

- A KPI number without its scope (host, cores, load conditions, lane,
  window) is not reportable — the standing scope-labelling rule.
- Saturation is **measured, not modelled**. Amdahl-style predictions may
  be reported only as modelled/uncalibrated, per the recovered
  calibration law: an uncalibrated model mispredicted Rayon speedup by
  ~3x under contention in the 2026-12-25 recommender fixtures
  (fixture scope).
- Polars (T3) is the aggregation path for KPI rollups over job/evidence
  records; rollups are reproducible from the raw records.

## 6. Acceptance for the implementation lane

1. Pool: unit tests prove fixed capacity (no allocation beyond it under
   adversarial acquire patterns), reuse-after-release with reset, typed
   exhaustion, typed oversize refusal. Scope: crate tests.
2. Backpressure: enqueue-at-bound returns `Shed{depth, bound}`; durable
   lane enforces in-transaction (Postgres test, real PG, pack scope —
   following the 2026-12-25 durable proof pattern, 3/3 tests there).
3. Tiers: serial vs Rayon bit-identity test per CPU kernel; wgpu lane
   compiles feature-gated and falls back labelled with no adapter
   (GPU-present behaviour remains unproven until run on GPU hardware —
   say so in the evidence, do not close it).
4. KPIs: each §5 series emitted by the demo workload; saturation run
   reported with host/load labels.
5. daf-messaging differential: not required to *add* Apalis wiring;
   required before *replacing* any daf-messaging behaviour (§0.4).
6. All gates reported with scope labels (crate / pack / workspace).
   A partial-scope number never stands as a workspace result.
