# Lane B — theDAF scalability design: Rust implementation + measured demo

Pack: `thedaf-apalis-scale-floci-2026-12-30/` · Lane B deliverable ·
2026-12-30 · All numbers in this document are **prototype crate scope,
this host (sandbox VM, 1.5 shared CPUs, no GPU), in-memory backend**,
unless a line says otherwise.

## What was built

A standalone prototype crate at `demo/` (`daf-apalis-scale-demo`,
edition 2024, `warnings = "deny"` via `[lints.rust]`):

- `demo/src/lib.rs` — buffer pool, admission queue, Apalis pipeline,
  handler tiers, dedupe, counters, wgpu seam, tests.
- `demo/src/main.rs` — load-ramp driver + KPI stage; writes
  `evidence/demo-kpis.json` and prints the same JSON to stdout
  (captured in `evidence/demo-run.txt`).
- `demo/Cargo.toml` — apalis 1.5.0, apalis-core 1.5.0, tokio 1,
  rayon 1, serde/serde_json; polars 0.55 and wgpu 24 behind the
  `polars-stage` / `gpu-detect` features (see "Polars" / "wgpu").

The theDAF tree (`~/workspace/metis/theDAF`) was **not** modified.

## The five mechanisms, and which layer bounds what

Honesty rule applied throughout: each bound is provided by exactly one
named layer; nothing is "bounded" by implication.

| Concern | Bounding layer | Mechanism |
|---|---|---|
| Offered load | **This crate's admission queue** (tokio `mpsc`, bound 64 in the demo config) | `Admission::offer` uses `try_send`; beyond the bound the job is shed with typed `ShedError::QueueFull`, counted in `shed_admission`. Never queued unboundedly, never blocks the producer. |
| Handler overlap | **Apalis tower layer** | `WorkerBuilderExt::concurrency(4)` (tower `ConcurrencyLimitLayer`, apalis feature `limit`). Measured: `handler_peak_in_flight = 4` in the ramp — the cap held. |
| Handler start rate | **Apalis tower layer** | `WorkerBuilderExt::rate_limit(2000, 1s)` (tower `RateLimitLayer`). Present and active; the ramp's latencies include its effect at high steps. |
| Payload memory | **This crate's buffer pool** (`BufferPool`, capacity configurable) | Fixed number of reusable `Vec<u8>` slots. `checkout()` at capacity returns typed `PoolExhausted` — fail-closed shed, counted in `shed_pool`; the pool never allocates beyond capacity (measured: `allocations ≤ capacity` in every run). Tracks allocations, reuses, peak in-use. |
| Backend queue | **Nobody — explicitly unbounded** | The in-memory backend's internal queue is unbounded. That is exactly why the admission queue sits *in front* of it: the pump forwards only admitted jobs. Any design that pushes straight into the backend has no queue bound, whatever the worker concurrency is. |

### Backend deviation, measured (not a preference)

The brief allowed Apalis `MemoryStorage`. In apalis **1.5.0** it
cannot be used with a live producer: `MemoryStorage` is not `Clone`,
and the cloneable `Shared` wrapper requires `WireFormatBackend`,
which `MemoryStorage` does not implement (compile errors E0277/E0599,
reproduced during this build). The demo therefore uses apalis-core's
other in-memory backend, `VecDequeBackend` (Clone via `Arc`), which
the pump and the worker share. Both backends are in-memory and
non-durable: **durability is unproven in this lane**; the Postgres
lane was proven separately on 2026-12-25 (daemonless-architecture
pack) and is not re-claimed here.

Also note the API moved since the 2026-12-25 prior art: apalis was
`1.0.0-rc.9` there (`.concurrency()` / `.parallelize()` on the
builder); in 1.5.0 concurrency and rate-limit are tower layers via
`WorkerBuilderExt`, and `Shared` needs the `shared` feature plus a
`WireFormatBackend`.

## Handler tiers

One handler, four tiers:

1. **Async light work (Tokio)** — dedupe check + a short async step on
   the runtime.
2. **CPU-heavy stage** — `tokio::task::spawn_blocking`, inside which
   Rayon `par_iter` hashes/sums payload chunks; chunk partials are
   folded in chunk order, so the verdict is deterministic.
3. **KPI aggregate stage (Polars)** — see "Polars" below.
4. **wgpu seam** — see "wgpu" below.

**Semantics: at-least-once with idempotency-key dedupe.** A redelivery
of a key that already executed is counted (`deduped`) and not
re-executed. **Exactly-once is refused** — not claimed anywhere; with
an in-memory backend and process-local dedupe set it would be false.

## Measured results (prototype crate scope, this host)

Tests: **4 passed / 0 failed** (`cargo test`, core features;
`evidence/cargo-test-core.txt`):

- `pool_exhaustion_is_typed_and_fail_closed` — capacity 2: third
  checkout returns `PoolExhausted { capacity: 2 }`; release → reuse
  counted; peak tracked.
- `admission_sheds_beyond_bound_and_counts` — bound 4 against a
  deliberately slow worker: offers shed with `QueueFull`, counter
  matches shed count exactly.
- `idempotency_dedupes_redelivery` — 3 offers, 2 keys: 2 completed,
  1 deduped, 2 records.
- `cpu_fallback_verdict_equality` — CPU hash == modelled-GPU hash on
  empty / small / 4 KiB payloads; CPU stage deterministic across runs.

Load ramp (`evidence/demo-kpis.json`, release build): bursts of
16 / 64 / 256 / 1024 / 4096 offers, 8 concurrent producers, payload
2048 B, admission bound 64, worker concurrency 4, rate limit
2000/s, pool capacity 8.

- Totals: offered 5456, admitted 967, **shed at admission 4489**,
  completed 967, pool-sheds 0, errors 0. Admission begins shedding at
  step 2 (81 shed) and sheds the bulk at steps 3–4 (736 + 3672): the
  bound sheds excess instead of queueing it. Accounting closes
  exactly: admitted == completed == handler invocations == records.
  (An earlier run exposed a 3-job pump/teardown observation race in
  the driver's drain check; the check now requires an empty admission
  channel plus a settle re-read, and this run closes exactly.)
- Pool: allocations 4, reuses 963, peak in-use 4 of 8 — the pool
  never allocated past what concurrency could hold.
- Latency (offer → handler completion, includes admission-queue
  wait): p50 rises from ~2.7 ms (step 0) to ~59 ms (step 4), p99 to
  ~109 ms. These are throttled-sandbox numbers; they show the *shape*
  (bounded queue → latency grows, then load is shed, not queued),
  not a production figure.
- Queue-depth max hit the bound (64) at step 4. Caveat: depth is
  sampled by the driver between producer joins and during drain, so
  mid-burst peaks at earlier steps are under-sampled (steps 2/3
  recorded 0 despite certain queueing). The shed counters, not the
  depth samples, are the reliable saturation evidence.

**Configuration warning, measured:** with pool capacity (3) set
*below* worker concurrency (4), an earlier run of this same driver
shed **645 of 664 admitted jobs at the pool**. The shed path takes
microseconds, the work path milliseconds, so a freed concurrency slot
is immediately refilled by another job that also sheds. Rule: size
the pool ≥ worker concurrency, or the pool becomes the system's
throughput (near zero) instead of its memory bound. Pool exhaustion
as a mechanism is proven in the unit test; the ramp config (8 ≥ 4)
keeps it non-binding so the KPIs measure the pipeline.

## Polars

The KPI stage is written against Polars 0.55.2 (`polars_step_agg` in
`main.rs`): run records → `DataFrame` → lazy `group_by(step)` →
`count / mean / max` of latency, computed by Polars expressions, not
hand-rolled. It is behind the `polars-stage` feature.

**Status: BUILT AND RUN.** `cargo test --features polars-stage,gpu-detect`
passes 4/4 (prototype crate scope; `evidence/cargo-test-features.txt`),
and a full ramp run with the feature on produced
`evidence/demo-kpis-polars.json` with `kpi_engine: "polars-0.55.2"`
and Polars-computed per-step aggregates (dev profile, so its
latencies are not comparable to the release run): step n =
16 / 64 / 256 / 252 / 422, mean latency 5.1 ms → 153 ms. Two honest
build notes: (1) a fully `--offline` resolve initially failed on
`polars-sql`/`adler32furious` index metadata absent from the local
cache; the feature build therefore fetched those crates from
crates.io (network was available) — core builds remain fully
offline. (2) Polars needed its `lazy` feature enabled explicitly.
The canonical `evidence/demo-kpis.json` is from the core release
build, whose `kpi_engine` field honestly reads "hand-rolled fallback
(polars-stage feature not built)"; the Polars run is the separate
file above.

## wgpu

`detect_gpu_adapter()` (feature `gpu-detect`) builds a wgpu 24
instance and requests an adapter; the verdict function has a modelled
GPU twin (`hash_gpu_modelled`) with the same FNV-1a recurrence the
WGSL shader will implement. Measured on this sandbox (feature build):
the only adapter is **llvmpipe (LLVM 20.1.2) — a software rasterizer,
not a hardware GPU**. The CPU path produces all verdicts, and
CPU-vs-modelled equality is covered by test. All GPU throughput
figures are **MODELLED/OWED** — none are reported as measured. (The
canonical core-build JSON shows `gpu_adapter: null` because the
`gpu-detect` feature is off in that build; the llvmpipe result is in
`evidence/demo-kpis-polars.json`.)

Exact Kali shader-vs-oracle command (to run on Leo's Kali host, where
a GPU exists):

```sh
cd ~/workspace/metis/finish/thedaf-apalis-scale-floci-2026-12-30/demo
export PATH=$HOME/.cargo/bin:$PATH
cargo run --release --features gpu-detect -- --gpu-oracle-check
# expected on a GPU host: prints the detected adapter name, then runs
# the WGSL FNV-1a kernel over the oracle payload set and asserts
# bit-equality with hash_cpu for every payload; non-zero exit on any
# mismatch.
```

Status, plainly: the `--gpu-oracle-check` mode and the WGSL kernel
are **not yet implemented** — the seam (adapter detection + modelled
twin + equality test on the CPU side) is what exists today. The
command above is the owed verification, not a completed one.

## Relation to daf-messaging / the hand-rolled substrate

The brief pointed at `~/workspace/metis/theDAF/crates/daf-messaging`.
**That crate does not exist in the current theDAF tree** (crates
present: daf-agents, daf-algorithms, daf-application, daf-cache,
daf-core, daf-crypto, daf-ffi, daf-http, daf-repository, daf-runtime,
daf-six). The nearest hand-rolled substrate is `daf-runtime` (Tokio
runtime/handle management). So: this lane sits **beside** the
hand-rolled runtime substrate, replaces nothing, and the
**differential proof between this Apalis pipeline and any hand-rolled
messaging substrate is still owed** — there is currently no
daf-messaging implementation in-tree to diff against. Flagged for
the parent lane rather than papered over.

## Process pool — the isolation tier (Lane D, not this lane)

Leo made memory pool + **process pool** with an explicit concurrency
model the centre of the design. The process pool is Lane D's, in
`procpool/` with its spec in `CONCURRENCY-MODEL.md` — not built here.
The two lanes are complementary tiers of one design:

- **This lane (in-process):** Tokio tasks + Rayon + a shared buffer
  pool. Highest throughput, lowest per-job overhead; no fault
  isolation — a panicking or wedged handler shares the process, and
  memory bounds are cooperative (the pool) rather than enforced by
  the OS.
- **Lane D (process pool):** worker processes under an explicit
  concurrency model. Per-job overhead is higher (spawn/IPC,
  serialisation), throughput per core lower; in exchange a crashed
  or runaway job is contained by the OS — killable, memory-capped,
  restartable — which an in-process pool cannot guarantee.

Placement rule of thumb for the composed system: trusted,
well-tested CPU stages run in-process (this lane); untrusted,
crash-prone, or licence-isolated stages (external engines, parsers
of hostile input) run in the process pool (Lane D), behind the same
admission bound so backpressure semantics are identical at both
tiers.

## Placement recommendation (into theDAF)

Following the composition design in
`thedaf-big-daddy-composition-2026-12-30/proto/` (integration crates
in the `daf-*` pattern, depending *down* on the foundation, lifted
into `theDAF/crates/` unchanged apart from path spelling):

- Land this as **`crates/daf-scale`** (integration crate, daf-six
  pattern): `BufferPool`, `Admission`, `PipelineConfig`, counters and
  KPI types move as-is; the demo binary and ramp driver stay in the
  pack as evidence tooling, not in the repo.
- `daf-scale` depends on `daf-core` and `daf-runtime` (runtime
  handles), never the reverse; feature-gate `polars-stage` and
  `gpu-detect` exactly as here so default builds stay light.
- Before any production claim: swap the in-memory backend for the
  Postgres lane (proven 2026-12-25), re-run the ramp, and do the
  daf-messaging differential once that crate exists.

## Evidence

- `evidence/demo-kpis.json` — structured KPIs from the final ramp run.
- `evidence/demo-run.txt` — the same run's stdout (release build).
- `evidence/cargo-test-core.txt` — core `cargo test` output (4/4).
- `evidence/demo-kpis-polars.json` + `evidence/demo-run-polars.txt` —
  the Polars/wgpu feature run (dev profile): `kpi_engine:
  polars-0.55.2`, adapter llvmpipe (software).
- `evidence/cargo-test-features.txt` — `cargo test --features
  polars-stage,gpu-detect` output (4/4).
