# Design recovery — theDAF scalability design (Apalis / Rayon / wgpu / Polars)

Pack: `thedaf-apalis-scale-floci-2026-12-30/`, Lane A (docs/design), 2026-12-30.
Local only. Nothing pushed, merged, published or sent.

## Provenance statement — read first

**The original ChatGPT-era prompt text was NOT found verbatim.** Searched
2026-12-30: the six source packs named below (full text), `~/memory/topics/
metis-dec-25-2026.md`, `~/MEMORY.md`, and `~/memory/**` for `chatgpt`,
`KPI`, `memory pool`, `saturation`, `polars`. No file contains the original
prompt, a ChatGPT transcript, or the words "ChatGPT" at all. What survives is
**Leo's recorded rulings and the packs built from them on 2026-12-25**, plus
Leo's 2026-12-30 directive naming the design's components (Apalis, wgpu,
Rayon, Polars, backpressure, memory pool, KPI set). This document recovers
the design's substance from those rulings and flags, per element, whether it
is *recovered* (present in a 2026-12-25 source) or *directive-only* (named
in Leo's 2026-12-30 instruction, specified fresh in `SPEC.md`, with no
2026-12-25 source text behind it).

## Sources

| Source | What it contributes |
|---|---|
| `daemonless-architecture-2026-12-25/README.md` + `DESIGN.md` | Layer ownership, job taxonomy, backend ruling, backpressure shape |
| `apalis-durable-postgres-2026-12-25/README.md` | Durable Postgres queue semantics, typed shedding enforcement, crash recovery — proven on real PostgreSQL 16.16 (pack scope) |
| `native-scan-apalis-2026-12-25/README.md` | First Apalis lane; queue bound 256; Rayon fixture 3.98x (fixture scope, see below) |
| `verify-quantify-apalis-2026-12-25/README.md` | Retry law, dedupe/claim, Monte Carlo escalation, wall-clock caps per lane |
| `rayon-wgpu-compute-2026-12-25/README.md` | Determinism contract, compute seam, wgpu detection/fallback, GPU lane ranking |
| `mitred-parallel-recommend-2026-12-25/README.md` | Parallelisation recommender rules, calibration law, Amdahl model limits |
| `~/memory/topics/metis-dec-25-2026.md` lines 37–38, 62 | Leo's one-line rulings as recorded same-day |

## The recovered design

### 1. The conjunction: Tokio executes, Apalis schedules — *recovered*

Leo's ruling (memory, 2026-12-25): "daemonless Tokio + Apalis like
daf-messaging, Rayon parallel, wgpu where GPU detected; HelixDB when
Postgres unavailable, SQLite not acceptable test."

Layer ownership (daemonless `DESIGN.md`):

- **Tokio** owns execution: worker threads, task spawn, cancellation,
  timers, IO. `JoinSet` for structured fan-out/fan-in, `spawn_blocking`
  for all CPU work (never block async workers), `time::timeout` per
  attempt, `sync::Semaphore` admission, `CancellationToken`.
- **Apalis** owns scheduling: queueing, retries + backoff, rate limit,
  timeouts, idempotency/unique jobs, prioritisation, graceful shutdown,
  worker lifecycle (`WorkerBuilder`, Tower middleware layers).
- **Policy semantics** (dedupe, dead-letter taxonomy, typed shedding,
  sealed envelopes) live in the handler/policy layer, re-derived in the
  handler immediately before any effect — never trusted from the payload.
- **No daemon, no mandatory container.** Single native binary; external
  engines, where used at all, are short-lived subprocesses with
  wall-clock kill, or in-process libraries.

The candid gap recorded in the source: Tokio alone gives no durability,
retries or dedupe — that is exactly Apalis's job, so the conjunction is
correct; Apalis alone gives no scope/policy semantics — the handler gate
supplies those.

### 2. Delivery semantics: at-least-once + idempotent effects; exactly-once refused — *recovered*

Neither layer may claim exactly-once. Delivery is at-least-once; effects
are idempotent by key. Dedupe identity is `(tenant, producer/lane,
idempotency_key)` — no cross-tenant dedupe, no lane cross-talk. Crash
recovery: lease expiry → job re-delivered → idempotency key dedupes the
effect. Ambiguous external effects (external creates) are never retried;
they block on a fingerprint and stay behind a human/Rig gate. Proven
shape (durable pack, real PostgreSQL 16.16, pack scope): atomic commit
point = evidence insert-or-nothing + job `done` in one transaction,
lease-owner only; stale-owner commit/heartbeat refused fail-closed;
crash-mid-job test produced exactly 1 probe and 1 evidence row.

### 3. Backends: Postgres primary, HelixDB AP fallback, SQLite refused — *recovered*

- **Postgres primary** (`apalis-postgres`): CP queue, durable, leases /
  resumable. Consistent with theSix L6 authority.
- **HelixDB fallback** (theSix L5): no upstream Apalis backend exists
  (verified 2026-12-25: upstream backends are Postgres/MySQL/SQLite/
  Redis/AMQP/NATS/cron/in-memory). A custom `Backend` implementation is
  required and is **AP-labelled**: availability kept, conflicts
  last-writer-wins until CAS/reconciliation exists; jobs executed from
  the HelixDB queue are labelled AP-sourced; double-delivery is possible
  and dedupe absorbs it. Status at recovery time: design-only
  (`HELIXDB-BACKEND-DESIGN.md` in the durable pack), unbuilt.
- **SQLite: refused** — as backend and as test substitute. No
  SQLite-scoped claim stands anywhere.
- **In-memory**: prototype/dev only, fail-closed labelled, never a
  durability claim. Lanes that need durability refuse to start (typed
  closure) when no durable backend is configured.

### 4. daf-messaging is NOT ripped out — *recovered, load-bearing*

daf-messaging does **not** use Apalis today. It is a hand-rolled worker
substrate — **4,464 lines** (count as recorded in the daemonless pack,
2026-12-25): pool state machine, breaker ladder, sealed envelopes
(ML-KEM→AEAD, ML-DSA), `(producer, job_id)` dedupe, dead letters, loom
model — with Tokio only in the runner layer. "Like we have with
daf-messaging" is true for the *semantics* (at-least-once, dedupe,
typed shedding, dead-letter, sealed-at-rest) and false for the
*dependency*. Ruling: Apalis goes in as queue transport under the
existing semantics, or beside them; the proven daf-messaging pool is not
replaced **without a differential proof** (fixture corpus, TP/FP/FN/TN +
request counts) against it. This recovery applies the same rule to the
theDAF implementation lane in this pack: new Apalis wiring is additive
until a differential exists.

### 5. Backpressure: bounded queues, typed shedding — *recovered*

Backpressure is queue-depth typed shedding per lane, never unbounded
buffering and never silent drop:

- Per-lane worker pools with independent concurrency, queue depth and
  breaker; a wedged lane sheds typed, core and other lanes stay up, and
  any resulting claim shrink is labelled.
- Native-scan / verify / quantify lanes as built 2026-12-25: typed
  shedding at queue-depth bound **256** (per-lane constant, those lanes,
  that pack's scope).
- Durable lane: shedding enforced **in the enqueue transaction** under a
  per-(tenant, lane) advisory lock — not an in-memory counter — returning
  `Shed{depth, bound}` (proven values in test: `Shed{depth:2, bound:2}`,
  durable pack scope).
- Per-tenant queue-depth quotas so one tenant cannot starve others.
- Wall-clock caps per job with cooperative cancel: native scan 60 s,
  verify 120 s, quantify 600 s (per-lane constants, 2026-12-25 packs).
  Timeout outcome commits only after the blocking task joins — no zombie
  egress after timeout (closure C2, durable pack).
- Retry law: Apalis `RetryPolicy`; handlers return transient errors only
  for idempotent steps within the attempt bound; fail/release refunds the
  attempt on refusal/panic paths; dead-letter after max attempts with a
  typed reason.

### 6. Compute tiers: Rayon and wgpu under a determinism contract — *recovered*

From `rayon-wgpu-compute-2026-12-25` and `mitred-parallel-recommend-2026-12-25`:

1. Parallel work produces immutable partials; ordered collection.
2. One ordered reduction in index order — float addition order fixed by
   construction, never by completion order.
3. Serial mode always exists and is **bit-identical** to the Rayon path
   (named test `serial_parallel_equivalence_bit_identical`, mitred-mc
   crate scope).
4. Backend provenance on every output: `serial`, `rayon(N threads)`,
   `cpu-fallback(reason)`.
5. GPU results are **tolerance-labelled only**; bit-equality is never
   claimed for GPU (float reduction order, f32 vs f64). A shader must
   match the CPU oracle within a stated tolerance on a real adapter
   before any Proven verdict exists. `GpuVerdict` has no `Proven`
   variant by design.
6. Rayon pools never sit on async workers; compute runs via
   `spawn_blocking`. theSix/theDAF I/O tiers carry no Rayon — CPU work
   belongs behind `spawn_blocking` at the application layer.

Measured fixture (native-scan pack, fixture scope only): 32 silent
loopback listeners, 200 ms banner wait, x86_64 sandbox, 4 cores —
serial 3,607 ms → Rayon-4 906 ms, **3.98x**, shape identical. The
recommender pack's counterweight, also fixture scope: on a contended
host (1.5 shared CPUs, load average ~7–10) Rayon mostly *lost*
(coupling 100k speedup swung 0.69x–1.13x across runs), and an
uncalibrated Amdahl model predicting 2.7x "would have lied". Hence the
calibration law: measure a serial/Rayon pair on the target host, derive
effective parallel efficiency, then recommend. Never recommend from
defaults alone. Hard rules outrank the cost model: I/O-bound →
Tokio/Apalis; bit-identical determinism → GPU refused; evidence hashing
→ GPU refused (attestation semantics); no GPU → labelled CPU fallback;
no wgpu recommendation under 20 ms serial work; switch threshold 1.5x
predicted speedup.

GPU lane ranking (recovered): (1) Monte Carlo paths first;
(2) hypergraph matrix scoring only where transfer cost amortises;
(3) matchgorithm folds; (4) evidence hashing refused; (5) GNN parked.
Sandbox status at recovery: **no `/dev/dri`, no GPU adapter** — every
wgpu figure in the sources is modelled and uncalibrated; GPU-present
behaviour is unproven on this hardware.

### 7. Job taxonomy — *recovered*

`enumerate.*`, `assess.*`, `pentest.*`, `verify.*`, `quantify.*`,
`report.*`, `submit.*` — per-lane pools. Payload carries tenant,
idempotency key, scope hash, policy version, deadline, evidence refs.
Payload is a claim, not proof. Quantify law carried with it: one job =
one FAIR ALE escalation round; seeded antithetic Monte Carlo;
million-path ceiling (`mitred_mc::MAX_PATHS` = 1,000,000, crate scope);
inconclusive is a debt that emits the next escalation job, and
exhaustion returns a best-effort estimate + CI95 + provenance +
`BEST_EFFORT_INCONCLUSIVE`, never a bare "inconclusive".

## Directive-only elements — NOT in the 2026-12-25 sources

These are named in Leo's 2026-12-30 instruction for this pack. They are
specified fresh in `SPEC.md`; no 2026-12-25 source text specifies them,
and this recovery does not pretend otherwise:

| Element | Status in sources |
|---|---|
| **Bounded memory pool** (fixed capacity, reuse, typed shed on exhaustion) | Not present. Sources have queue-depth bounds and Semaphore admission, no buffer/object pool design. Specified fresh in `SPEC.md` §2. |
| **KPI set** (throughput, latency percentiles, shed rate, saturation point, …) | Not present as a set. Sources record ad-hoc fixture timings only. Specified fresh in `SPEC.md` §5. |
| **Polars** as the aggregation tier | Not present in any of the six packs (grep: zero hits). Polars appears in memory only as (a) a 2026-12-29 scope note listing it among app-level components that need not live in theSix/theDAF, and (b) Polars 2.2.0 (Python) validation in the nine-repo medallion cycles, 2026-12-29. Adopted for this pack per Leo's directive; see `ADOPTIONS.md`. |
| **Floci / cloud-service comparison framing** | Not present. This pack's own addition (`COMPARISON.md`). |

## What could NOT be recovered

1. **The original prompt text** — not found verbatim anywhere searched
   (see Provenance). Any wording attributed to it would be invention.
2. **Any numeric targets from the original design** — no throughput,
   latency, pool-size or saturation targets survive in the sources. All
   numbers in `SPEC.md` are either carried from the 2026-12-25 packs
   (scope-labelled above) or set fresh by this pack as spec defaults,
   labelled as such.
3. **Whether the original design targeted mitred, theDAF, or both** —
   the 2026-12-25 packs are mitred-side; the 2026-12-30 directive applies
   the design to theDAF. The layering transfers (theDAF already carries
   daf-messaging), but no source records the original target.
4. **Polars' intended role in the original design** — aggregation tier is
   this pack's reasonable reading of Leo's directive, not a recovered
   fact.
