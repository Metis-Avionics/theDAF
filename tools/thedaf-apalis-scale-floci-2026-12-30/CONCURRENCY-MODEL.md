# CONCURRENCY MODEL — memory pool + process pool, explicit

Lane D, pack `thedaf-apalis-scale-floci-2026-12-30/`, 2026-12-30.
This document is the normative concurrency spec for the pack's
execution design. It extends `SPEC.md` (Lane A): every constant taken
from SPEC is marked **[SPEC]** with its section; every constant or
rule introduced here is marked **[Lane D extension]**. Where this
document and SPEC disagree, SPEC wins and the disagreement is a bug
in this document.

## 0. The core idea

> A **memory pool** and a **process pool**, together, give process
> management with an **explicit concurrency model** that is both
> scalable and secure.

Neither pool alone is sufficient:

- A memory pool alone bounds *bytes* but not *behaviour*: an in-process
  job that panics, aborts, deadlocks, or corrupts shared state takes
  down its neighbours, because they share an address space and a fate.
- A process pool alone bounds *fate* but not *bytes*: N healthy
  processes can still each allocate without limit, so total memory is
  N × unbounded — the cap is illusory.
- Together: the process pool fixes the maximum number of executing
  jobs and gives each a private address space (fate isolation); the
  memory pool fixes the maximum bytes any job's payload and buffers
  may occupy (resource isolation). Every concurrency claim in the
  system is then a claim about a named, bounded resource, and every
  security claim reduces to "the bound is enforced at a point the job
  cannot reach."

The model below makes every bound, every actor, and every shared
mutable object explicit. If a concurrency interaction is not in this
document, it is not permitted.

## 1. Actors

| Actor | Where it runs | Role | May it execute job code? |
|---|---|---|---|
| **Producer** | Caller process (API/CLI) | Builds a job (kind + opaque payload) and presents credentials to Admission | No |
| **Admission** | Parent process, T0 | Authenticates the tenant, constructs the **Envelope** (the only object scheduling decisions may read), enforces payload size and quotas, returns typed `Shed` on refusal | No |
| **Scheduler** | Apalis (durable lanes) / pool dispatcher (prototype lane) | Claims admitted jobs under lease, dispatches to a free worker slot, enforces per-lane concurrency and wall-clock caps | No |
| **Memory pool** | Parent process | Fixed slots × fixed slot size for payloads/aggregation buffers (SPEC §2); `acquire` is non-growing and typed on exhaustion | No |
| **Process pool** | Parent process | Owns exactly `workers` child processes; the **only** actor permitted to spawn processes; lifecycle: spawn, health-check, dispatch, kill, reap, restart, retire | No (it manages; it does not run jobs) |
| **Worker** | Child process | Executes exactly one job at a time from a closed kind dispatch over data-only payloads; owns private per-process state that dies with it | **Yes — only here** |
| **Aggregator** | T3, on T1 (SPEC §1) | Polars rollups over *completed* job outputs, bounded by the memory pool | No |

Tier alignment with SPEC §1: Admission and Scheduler bookkeeping are
T0 (Tokio/async, no blocking). CPU-heavy job kinds run in Workers
(process pool) or on T1 (Rayon via `spawn_blocking`) for trusted
in-process lanes. The process-pool lane exists for job code that must
not share fate with the parent; the in-process Apalis/Rayon lane
(SPEC §3) remains for trusted code. The two lanes share this model:
same envelopes, same quotas, same shed taxonomy.

## 2. Who may run concurrently with whom — and bounded by what

Concurrency is permitted only inside these bounds. Each bound names
its enforcement point and its typed refusal.

| # | Concurrent activity | Bound | Value | Enforcement point | Refusal |
|---|---|---|---|---|---|
| C1 | Jobs executing in worker processes, globally | Process cap = pool slots | `workers` (config; prototype default 4) **[Lane D extension]** | Process pool slot accounting; a job runs only while holding a slot | `Shed::PoolExhausted` after bounded wait |
| C2 | Jobs executing per lane | Per-lane worker concurrency | Per-lane config (SPEC §3) **[SPEC]** | Apalis `WorkerBuilder` concurrency / per-lane pool | Lane-local shed |
| C3 | In-flight jobs (running + waiting) per tenant | Per-tenant quota | 64 **[Lane D extension]** (SPEC §3 requires per-tenant quotas on top of the lane bound; value is Lane D's) | Admission, atomic check-and-increment in the accounting mutex | `Shed::TenantQuota` |
| C4 | In-flight jobs per lane, all tenants | Lane queue bound | **256** **[SPEC §3, recovered]** | Admission; on the durable backend, inside the enqueue transaction under a per-(tenant, lane) advisory lock **[SPEC §3]** | `Shed::QueueFull` |
| C5 | Payload + aggregation bytes in flight | Memory-pool capacity | 1,024 slots × 64 KiB = 64 MiB **[SPEC §2, spec default]** | Memory pool `acquire()` — non-growing, never spills | `PoolExhausted { in_use, capacity }` → shed/requeue per lane policy |
| C6 | Single inline payload | One slot | 64 KiB **[SPEC §2]** | Admission, before enqueue; larger artefacts travel by reference | `PayloadTooLarge { size, slot_size }` |
| C7 | One job's wall-clock | Per-class cap | scan 60 s, verify 120 s, quantify 600 s **[SPEC §3, recovered]**; a lane without a cap does not start | Scheduler timer; on the process-pool lane, expiry **kills and reaps** the child | Typed `TimedOut`; no zombie egress |
| C8 | One worker process's address space | RLIMIT_AS in the child | Config (prototype demo: 256 MiB in the memory-cap test) **[Lane D extension]** | `pre_exec` setrlimit in the child at spawn (Unix; partial — §7) | Allocation failure aborts the child → typed `WorkerDied`; parent unaffected |
| C9 | Worker restarts per slot | Restart cap with backoff | 3 **[Lane D extension]** (25 ms × 2ⁿ, capped 800 ms) | Process pool restart bookkeeping | Slot retired; capacity shrinks; at zero live slots, `Shed::LaneClosed` |
| C10 | Admission decisions in flight | Accounting mutex | 1 (mutual exclusion) | The single accounting mutex (§3, S1) | — (wait is bounded by critical-section length only) |

Rules that follow from the table:

- **R1 — No unbounded anything.** There is no API in the model that
  waits forever, allocates beyond capacity, spawns beyond the cap, or
  retries without a bound. If a bound is missing, the lane does not
  start (cf. C7).
- **R2 — Bounds compose multiplicatively, never additively by
  accident.** Worst-case executing jobs = min(C1, C2 summed over
  lanes, C4). Worst-case payload bytes = C5, independent of how many
  producers exist. Producers are unbounded in number; everything they
  can cause is bounded.
- **R3 — A wedged lane consumes only its own bounds.** Per-lane
  concurrency (C2), per-tenant quotas (C3), and per-slot restart caps
  (C9) are all scoped so one lane/tenant/worker cannot spend another's
  budget.

## 3. Shared-state inventory

Everything mutable that more than one actor can touch. Anything not
listed here is private to one actor.

| ID | Shared state | Writers | Readers | Synchronisation |
|---|---|---|---|---|
| S1 | Pool accounting: `slots_in_use`, `inflight_total`, per-tenant counts, per-slot restart counts, `live_slots` | Admission (admit/release), Process pool (slot take/give-back, restart notes) | Admission, Process pool, KPI sampler | **Single mutex**; every check-and-mutate is one critical section, so a decision can never be split from the state it was decided on. Loom-modelled (`procpool/tests/loom_models.rs`) |
| S2 | Idle-worker queue | Process pool (pop on dispatch, push on completion/replacement) | Process pool | Mutex + Condvar; bounded wait with deadline (C1) |
| S3 | Job channel (one per worker) | Scheduler/pool → worker stdin; worker → stdout | The paired peer only | Pipe + line-delimited JSON, one request in flight per worker, request/response ids must match — a mismatch poisons the worker (§5) |
| S4 | Memory-pool slots | The job that acquired the slot | Same job only | Slot is exclusively owned between `acquire` and `release`; **zeroed/reset on release before reuse** (SPEC §2) — a slot never carries a previous job's bytes |
| S5 | Durable queue + leases (Postgres lanes) | Scheduler claim/heartbeat/commit | Scheduler | `FOR UPDATE SKIP LOCKED`; heartbeat extends only the owner's lease; stale-owner commit refused (SPEC §3) **[SPEC]** |
| S6 | KPI counters/series | All actors (append/count) | Aggregator, reporters | Atomic increments / structured metric emission (SPEC §5); counters never gate decisions, so their races cannot affect safety |
| S7 | Per-process worker state (globals inside a child) | That worker's current job | That worker only, and only until it dies | **Process boundary.** Never shared, never migrated; a replacement worker starts from initial state |

Explicitly **not** shared: job payloads (copied per job, S3/S4),
envelopes (immutable after Admission constructs them), one job's
buffers with another job (S4 exclusivity), worker memory across jobs
or across a restart (S7).

## 4. Isolation

**Between jobs.**
- Fate: a job's panic, abort, infinite loop, or memory blow-out
  terminates at most its own worker process (C7, C8). The parent and
  sibling jobs observe only a typed outcome (`WorkerDied` /
  `TimedOut` / `CorruptOutput`).
- Memory: a job writes only to its own process memory and its own
  memory-pool slot (S4). There is no shared writable buffer between
  jobs anywhere in the model.
- State: per-process state (S7) is reset by process replacement, not
  by scrubbing — after a crash or poison event the *process* is
  replaced, so "clean state" is a property of exec, not of cleanup
  code.

**Between tenants.**
- Quotas (C3) are accounted per tenant in S1 and checked atomically
  at Admission; one tenant's flood is shed at its own quota while
  other tenants' admissions proceed (proven:
  `tenant_flood_cannot_starve_another_tenant`).
- No tenant can observe another's payloads, outputs, or queue
  position: channels are per-worker and point-to-point (S3), slots
  are exclusively owned and reset (S4), and KPI labels `{tenant,
  lane, tier}` (SPEC §5) expose counts, never payloads.
- Admin/quota exemption exists only as an Envelope field set by
  Admission after authentication (§6); it is not a payload property.

## 5. Poisoning, crashes, and recovery

A worker is **poisoned** when any of: it dies mid-job (EOF on its
channel), it exceeds its wall-clock cap, or its response fails
protocol validation (non-JSON line, mismatched request id). On any
poison event the pool:

1. kills and reaps the child (no zombie, no lingering process);
2. resolves the in-flight job with the typed outcome;
3. records a restart against the slot (S1) and applies backoff;
4. spawns a **fresh** process for the slot if it is under its restart
   cap (C9) — the poisoned worker's memory is never reused, by
   construction, because the process is gone;
5. retires the slot if the cap is spent; pool capacity shrinks
   visibly in S1 (`live_slots`), and admission sheds `LaneClosed`
   when no live slots remain.

Delivery semantics are unchanged from SPEC §0.2: at-least-once,
effects idempotent by `(tenant, lane, idempotency_key)`; a job killed
mid-flight may be redelivered by the scheduler, and exactly-once is
never claimed.

## 6. The never-list

A worker (and, where stated, any job) may **never**:

1. **Spawn a process outside the pool.** The only spawn site in the
   system is the process pool's worker-spawn function. Job code is
   dispatched inside the child from a closed kind enum over data-only
   payloads; the child-side dispatch contains no spawn API at all.
2. **Allocate outside the pool for payloads.** Payload and aggregation
   memory comes from memory-pool slots (C5/C6) or, inside a worker,
   is bounded by its process cap (C8). No heap fallback path exists:
   pool exhaustion is a typed refusal, not a spill (SPEC §2).
3. **Block a Tokio runtime thread with CPU work.** CPU work runs on
   T1 (Rayon via `spawn_blocking`) or in a worker process (SPEC §0.1).
   The parent-side pool code performs only pipe I/O and short
   critical sections.
4. **Mutate another job's buffer** — or read it. Slots are exclusively
   owned and reset on release (S4); worker memory is private (S7).
5. **Forge shed/admission decisions.** Decisions read only the
   Envelope, which only Admission can construct (private fields, no
   other constructor). Payload fields named `admin`, `priority`,
   `pre_approved`, `quota_exempt`, `tenant`, … are inert data,
   copied verbatim and never consulted (proven:
   `shed_decisions_unforgeable_from_job_payloads`).
6. **Exceed its resource caps** — wall-clock (C7), address space
   (C8), payload size (C6), slot count (C1). Caps are enforced by
   actors the job cannot reach (parent timers, kernel rlimit, pool
   accounting), never by the job's cooperation.
7. **Hold a slot, lease, or quota registration past its job.** Every
   acquisition is owned by a guard whose release path runs on
   completion, refusal, timeout, and crash alike (S1 accounting
   returns to zero; loom-checked).
8. **Emit output the parent must trust.** Worker output is validated
   against the protocol (shape + request id) before it becomes a
   result; invalid output poisons the worker (§5) instead of
   propagating.

## 7. How the scalability claims trace to the model

Each claim names the bound that produces its ceiling. Saturation is
**measured, not modelled** (SPEC §5); numbers live in PROCPOOL.md
and Lane B's demo evidence, always scope-labelled.

| Claim | Traces to | Ceiling / behaviour |
|---|---|---|
| Throughput scales with workers until a named bound bites | C1, C2 | Adding slots raises executing-job parallelism linearly until C5 (memory), C4 (queue), or downstream (DB) saturates — the first saturated bound is identifiable from KPIs (pool utilisation, shed split) |
| Load cannot translate into unbounded memory | C5, C6, C8 | Total payload bytes ≤ 64 MiB pool + Σ worker caps, regardless of producer count or flood rate |
| A flooding tenant degrades only itself | C3, C4 | Tenant flood sheds at its quota; other tenants' latency is bounded by C1 contention only |
| Tail latency is capped, not merely averaged | C7 | No job runs past its class cap; the cap + queue bound (C4) bounds worst-case completion for admitted jobs |
| Failure recovery is O(1) per event | C9, §5 | A crash costs one process restart with capped backoff; no pool-wide restart, no state rebuild (stateless workers, S7) |
| Backpressure is visible and attributable | C3–C5, S6 | Every refusal is a typed, counted shed split by reason (SPEC §3/§5), so the binding constraint is always named by the metrics |

What the model does **not** claim: throughput of the process-pool
lane exceeds the in-process lane (it does not — §8 of PROCPOOL.md
quantifies the trade), GPU behaviour (SPEC §1 T2, unproven), or
durability for the in-memory prototype backend (SPEC §4).

## 8. How the security claims trace to the model

| Claim | Traces to | Evidence (prototype scope) |
|---|---|---|
| Job code cannot harm the parent or sibling jobs | Process boundary (S7), C7, C8 | `crashed_or_poisoned_worker_cannot_corrupt_next_job`, `timeout_kill_terminates_runaway_child`, `memory_cap_stops_runaway_allocation` |
| Poisoned state cannot reach the next job | §5 replacement-by-exec, S7 | `crashed_or_poisoned_worker_cannot_corrupt_next_job` (state counter resets across panic/abort/corrupt) |
| Concurrency caps hold under adversarial load | C1, S1 atomic accounting | `concurrency_cap_enforced_under_adversarial_submission` (10× cap submitted; instrumented peak ≤ cap); loom models for S1 |
| Tenancy is a security boundary, not a hint | C3, S1 | `tenant_flood_cannot_starve_another_tenant` |
| Privilege cannot be self-granted | §6.5, Envelope construction | `shed_decisions_unforgeable_from_job_payloads` |
| No process creation outside the governed pool | §6.1, single spawn site | `jobs_cannot_spawn_processes_outside_the_pool` (behavioural half) + grep attestation in PROCPOOL.md (structural half) |
| Resource caps are kernel/parent-enforced, not cooperative | C7 (parent kill), C8 (rlimit) | timeout + memory-cap tests above |
| Refusals are explicit, never silent | Typed shed taxonomy (SPEC §3) | Every test asserts typed outcomes; no path returns success on refusal |

**Partial / honest limits** (full list in PROCPOOL.md): RLIMIT_AS
caps virtual address space, not RSS, and is Unix-only here; the
prototype scheduler is in-process (the durable Postgres/Apalis lane
is SPEC §3/§4 and Lane B's scope); the no-spawn property is
by-construction + grep attestation, not a sandbox (no seccomp /
namespaces in this prototype — a production hardening step, owed,
not claimed).
