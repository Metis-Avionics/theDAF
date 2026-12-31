# PROCPOOL — Lane D build report

Pack `thedaf-apalis-scale-floci-2026-12-30/`, Lane D, 2026-12-30.
Implements the process-pool half of `CONCURRENCY-MODEL.md`. Local
only; nothing pushed to GitHub.

## What was built

`procpool/` — a standalone Rust crate (edition 2024, cargo 1.101.0,
built offline from the local registry cache). Not a member of the
theDAF workspace; no writes to `demo/` (Lane B) or `floci/` (Lane C).

| File | Contents |
|---|---|
| `src/lib.rs` | `ProcPool`: fixed worker-process pool, admission, dispatch, timeout kill, poison handling, restart-with-cap/backoff, slot retirement, shutdown. Contains the crate's **only** process-spawn site (`spawn_worker`) and its only `unsafe` block (setrlimit in `pre_exec`) |
| `src/accounting.rs` | Slot / per-tenant quota / restart accounting behind one mutex. Written against `std::sync`, swapped to `loom::sync` under `--cfg loom` so loom checks the production code path |
| `src/worker.rs` | Child-side worker loop: readiness handshake, line-delimited JSON protocol over stdio, closed job-kind dispatch (`echo`, `sum`, `sleep`, `spin`, `panic`, `abort`, `corrupt`, `inc`, `alloc`) over data-only payloads. No spawn API, no pool API in scope |
| `src/main.rs` | Binary; hidden `__worker` subcommand runs the worker loop (the pool binary is its own worker binary) |
| `tests/security.rs` | 8 named security tests (below) |
| `tests/loom_models.rs` | 4 loom permutation models; empty under normal `cargo test` |
| `examples/load_demo.rs` | Measured load demo (below) |

Design points, mapped to the model:

- **Fixed process cap.** Exactly `workers` children (default 4, Lane D
  spec default), spawned at pool start after a readiness handshake.
  One job per worker at a time; peak concurrency is instrumented
  (`max_concurrent_observed`).
- **Admission from envelopes only.** `Envelope` fields are private;
  `Admission` is the sole constructor; admin envelopes require the
  admission secret. Payloads are opaque `serde_json::Value` — copied
  to the child verbatim, never read by the parent for any decision.
- **Payload bound aligned with SPEC §2.** Inline payloads larger than
  the 64 KiB slot size are refused at admission as typed
  `PayloadTooLarge`; the lane queue bound default is SPEC §3's
  recovered 256; the default job timeout is SPEC §3's scan-class 60 s.
- **Lifecycle.** Death mid-job (EOF), timeout, or corrupt output
  (non-JSON / mismatched request id) ⇒ kill + reap, typed outcome,
  restart with backoff (25 ms × 2ⁿ, cap 800 ms) under a per-slot
  restart cap (default 3); cap spent ⇒ slot retired, `live_slots`
  shrinks, and at zero the pool sheds `LaneClosed`. A poisoned
  worker's memory is never reused — the replacement is a new process.
- **Resource caps in the child.** Job wall-clock enforced by the
  parent (recv deadline → kill + wait, no zombie). Optional
  `mem_cap_bytes` sets `RLIMIT_AS` in the child via `pre_exec`
  (Unix only; partial — see Honest limits).

## Test inventory — `cargo test` (crate scope, this host)

8 passed / 0 failed, debug build, 3.51 s suite time:

| Test | Property |
|---|---|
| `tenant_flood_cannot_starve_another_tenant` | Tenant A fills both workers + quota and is shed `TenantQuota`; tenant B completes promptly during the flood |
| `crashed_or_poisoned_worker_cannot_corrupt_next_job` | `inc` state 1→2, `panic` ⇒ `WorkerDied`, next `inc` = 1 on the fresh process; same across `abort`; `corrupt` ⇒ `CorruptOutput`, next job clean |
| `concurrency_cap_enforced_under_adversarial_submission` | 30 jobs (10× cap of 3) submitted concurrently; all complete; instrumented peak concurrency ≤ 3; `live_slots` still 3 |
| `shed_decisions_unforgeable_from_job_payloads` | Payload claiming `admin`/`priority`/`pre_approved`/`quota_exempt`/foreign `tenant` still sheds at the tenant quota; wrong admission secret ⇒ no admin envelope |
| `jobs_cannot_spawn_processes_outside_the_pool` | Command-shaped payload is inert echo data; unknown kind is an inert in-child error; idle worker PID set is byte-identical before/after (behavioural half — structural half below) |
| `timeout_kill_terminates_runaway_child` | `spin` job ⇒ `TimedOut` at the 400 ms cap; the runaway PID is absent from `/proc` afterwards (killed **and** reaped); pool computes correctly after |
| `memory_cap_stops_runaway_allocation` | 256 MiB `RLIMIT_AS`: 8 MiB alloc completes; 2 GiB alloc does not complete (child aborts on allocation failure); pool healthy after |
| `oversize_payload_refused_typed_at_admission` | Payload > 64 KiB ⇒ `PayloadTooLarge { size, slot_size: 65536 }` |

**No-spawn-outside-pool, structural half (code-review attestation).**
`grep -rn "Command::new\|process::Command" procpool/src/` returns
two lines, both inside `spawn_worker` in `src/lib.rs`: the single
`Command::new` call and its `CommandExt` import (for `pre_exec`).
`grep -c unsafe src/*.rs`: lib.rs 2 (the one `pre_exec` block plus
its comment), worker.rs 0, accounting.rs 0. `src/worker.rs`
(the code that runs job dispatch in the child) contains no `Command`,
no `spawn`, and no FFI; job kinds are a closed string dispatch. The
residual gap: this is construction + attestation, not a sandbox —
seccomp/namespace confinement of workers is **owed**, not claimed
(see Honest limits).

## Loom models

**Result: 4 passed / 0 failed** (release build, 0.61 s suite time)
under bounded exploration: `loom::model::Builder` with
`preemption_bound = Some(3)`. Scope honesty, two points:

1. **Unbounded exploration did not finish.** The first run with
   default (unbounded) `loom::model` consumed ~2 h of CPU and was
   killed without completing — the permutation space over a
   HashMap-backed mutex state explodes combinatorially. The bound of
   3 preemptions is a deliberate scope limit: every critical section
   in `accounting.rs` is a single mutex acquisition, so any
   accounting race manifests within a small number of preemptions.
   This is a bounded loom proof, not an exhaustive one — labelled as
   such, not upgraded.
2. **Loom caught a real modelling error during development.** The
   first version of the quota-race model asserted on *cumulative*
   admits and failed (`tenant exceeded quota under race`): sequential
   admit/release cycles may legitimately exceed the quota
   cumulatively. The invariant is on *concurrent* in-flight count;
   the model was fixed, the accounting code was not changed. Recorded
   because it is evidence the models have teeth.

Suite: `tests/loom_models.rs`, 4 models over the production
`accounting.rs` (std↔loom sync swap via `--cfg loom`):

- `loom_slot_and_quota_accounting_never_exceeds_bounds` — 3 threads
  contend for 2 slots under quota 2; slots never exceed bound, no
  leaked slots or registrations in any interleaving.
- `loom_tenant_quota_race_admits_at_most_quota` — same-tenant racers;
  at most quota-many admits in any interleaving.
- `loom_restart_bookkeeping_retires_slot_exactly_once` — 2 racing
  restarts of one slot under cap 1: exactly one restart + one
  retirement; `live_slots` exact.
- `loom_full_pool_sheds_typed_never_panics` — full global bound ⇒
  typed `QueueFull`, never a panic or silent success.

## Measured demo (prototype scope, this host, release build)

`cargo run --release --example load_demo` — 4 workers, loopback
pipes, this VM (4 vCPU):

- **Echo load:** 200 jobs, wall 109 ms, **1,832 jobs/s**,
  submit→complete latency p50 26 ms / p95 107 ms (dominated by
  thread-per-job submission at this trivial job size),
  `max_concurrent_observed = 4` (= cap).
- **Crash recovery:** panic job detected, replacement worker spawned,
  next job completed — **78 ms** end-to-end including the 25 ms
  first-restart backoff.

**The throughput trade, stated plainly.** The process pool pays
fork/exec amortised over the pool's life but pays pipe serialisation
+ IPC + a process boundary on *every* job; the in-process Apalis
lane (Lane B) pays none of that. Lane B's `evidence/demo-kpis.json`
did not exist when this lane finished (its `demo-run.txt` was still
build log), so the trade is stated qualitatively, not as a ratio:
use the process pool where fate isolation is the requirement
(untrusted/crash-prone job code), the in-process lane where raw
throughput is. The 1,832 jobs/s above is a floor for trivial jobs on
this host, not a saturation measurement (SPEC §5 saturation runs are
Lane B's demo scope).

## Honest limits

- **RLIMIT_AS caps virtual address space, not RSS**, and the rlimit
  route is Unix-only (`pre_exec` + one contained `unsafe` block).
  Windows/macOS coverage: none claimed. A worker can still thrash
  CPU until its wall-clock cap — CPU shares/cgroups are not set.
- **Scheduler is the in-process prototype dispatcher**, not the
  durable Postgres/Apalis lane of SPEC §3/§4 (that is Lane B's scope;
  leases, SKIP LOCKED, and in-transaction bounds are not re-proven
  here). Delivery semantics follow SPEC §0.2 (at-least-once,
  idempotency keys carried on the envelope); the prototype does not
  itself redeliver killed jobs.
- **No sandboxing**: workers run with the parent's uid and filesystem
  access. The never-list's spawn rule is enforced by construction
  (closed dispatch, single spawn site), not by seccomp/namespaces.
  Production hardening — seccomp filter, mount/pid namespaces,
  dropped privileges in the child — is **owed**.
- **Protocol is line-delimited JSON**: simple and inspectable, with
  per-job serialisation cost; a length-prefixed binary protocol
  would cut overhead but was not needed to prove the model.
- **Thread-per-job submission** in the parent is a prototype
  simplification; the accounting invariants it relies on are the
  loom-checked ones (S1), but a production dispatcher would be an
  async claim loop per SPEC §3.
- stderr of workers is discarded (`Stdio::null`) so a panicking
  child's output cannot corrupt the protocol channel; the cost is
  lost child diagnostics in this prototype.

## Owed

- Seccomp/namespace confinement for workers (above).
- Quantitative process-pool vs in-process-lane throughput ratio,
  once Lane B's `evidence/demo-kpis.json` exists.
- RSS-accurate memory accounting (cgroup v2 memory.max) to replace
  the RLIMIT_AS approximation.
