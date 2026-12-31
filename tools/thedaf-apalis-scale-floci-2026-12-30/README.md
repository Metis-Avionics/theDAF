# theDAF as compute orchestration substrate — Apalis scale, pools, Floci benchmark

2026-12-30. Leo's programme: implement the scalability design from his
ChatGPT-era prompt (Apalis, wgpu, Rayon, Polars, backpressure, KPIs)
in theDAF, centred on his core idea — **a memory pool and a process
pool together, under an explicit concurrency model** — positioned as
the **compute orchestration substrate** everything integrates into.
Local pack; pushed to theDAF draft PR as a lossy-labelled snapshot
(see Push record). Nothing merged, nothing published.

## Push record

2026-12-30: 35 UTF-8 files / 342,611 B pushed to theDAF draft PR
[#69](https://github.com/Metis-Avionics/theDAF/pull/69) branch
`snapshot/finishing-2026-12-25` under
`tools/thedaf-apalis-scale-floci-2026-12-30/`, snapshot commit
`bda22dcc5bb7`. Lossy route: no git history, no binaries (one `.pyc`
excluded), no workflow files (none in pack). PR #69 remains an open
draft whose own text says do not merge — left unmerged.

## Plain verdict

**Built and measured at prototype scope.** The in-process Apalis lane
sheds predictably instead of collapsing (accounting closes exactly),
the process pool enforces its caps under adversarial submission with
named security tests green, and Floci ran for real as the AWS-side
baseline. The head-to-head comparison is **not** settled — the two
lanes ran different load profiles, and this pack says so instead of
inventing a winner. wgpu remains owed: this sandbox has no GPU.

## What Leo asked vs what the record holds

- The original ChatGPT prompt text was **not found verbatim** anywhere
  searched (six 2026-12-25 packs, topic files, all of `~/memory/**`).
  `DESIGN-RECOVERY.md` reconstructs the design from Leo's recorded
  rulings; Polars, the bounded memory pool and the KPI set have no
  2025 source text and are specified fresh in `SPEC.md`, labelled
  [spec default], never backdated.
- Recovered rulings honoured throughout: Tokio executes, Apalis
  schedules; at-least-once + idempotent effects; exactly-once refused;
  Postgres primary, HelixDB AP fallback, SQLite refused;
  daf-messaging's hand-rolled substrate is **not** ripped out — the
  Apalis lane sits beside it and the differential proof is still owed
  (SPEC §0.4).

## The centre: pools + explicit concurrency model

- `CONCURRENCY-MODEL.md` — the model as spec: 7 actors, concurrency
  table C1–C10 (who runs concurrently, bounded by what, enforced
  where, refused how), shared-state inventory S1–S7, job/tenant
  isolation, the 8-item never-list, and every scalability/security
  claim traced to the bound that produces it.
- `SUBSTRATE.md` + SPEC §0A — positioning: the substrate owns
  scheduling/pooling/backpressure for the whole estate; versioned
  internal API (substrate v1); composition crates (daf-six pattern),
  mitred DAG stages and future repos plug in as job types.
- `MIGRATION-INVENTORY.md` — hand-rolled worker/pool logic found in
  the trees (daf-messaging M1, mitred-jobs M2, theSix governor M3,
  mitred-core parallel M4, economic-prv CLI M5, Crossfyre adapters
  M6). Inventory only; migration only via differential proof.

## Lane B — in-process Apalis pipeline (`demo/`, `IMPL.md`)

Prototype crate `daf-apalis-scale-demo` (edition 2024, warnings
denied; theDAF tree untouched). Bounded memory pool (typed
`PoolExhausted`, never silent alloc), bounded admission queue in front
of Apalis 1.5.0 (tower ConcurrencyLimit 4, RateLimit 2000/s), Rayon
CPU stage inside `spawn_blocking`, Polars 0.55.2 KPI stage (feature
run, real), wgpu seam (llvmpipe only here — CPU verdicts).

- Tests **4/4 core, 4/4 with features** — prototype crate scope.
- Ramp (bursts 16→4096, admission bound 64): offered 5,456, admitted
  967, shed 4,489, completed 967, errors 0 — admitted == completed,
  concurrency cap held at 4, pool 4 allocations / 963 reuses.
- Measured trap, recorded as a rule: pool (3) < concurrency (4) shed
  645/664 admitted jobs. **Pool ≥ concurrency.**
- Deviation: Apalis 1.5.0 `MemoryStorage` cannot be shared with a live
  producer (not Clone; `Shared` needs `WireFormatBackend`) — demo uses
  `VecDequeBackend`; durability in this lane unproven (Postgres lane
  proof stands separately, 2026-12-25, real PG 16.16).

## Lane D — process pool (`procpool/`, `PROCPOOL.md`)

Real child processes, pool-only spawning (one `Command::new` site,
grep-attested), lifecycle/crash restart, per-process caps (wall-clock
kill, RLIMIT_AS), poisoned-worker retirement.

- **8/8 named security tests passed**, crate scope: tenant flood
  cannot starve another tenant; crashed/poisoned worker cannot corrupt
  the next job; cap enforced under 10× adversarial submission (peak
  ≤ 3 at cap 3); shed decisions unforgeable from payloads; no spawn
  outside the pool; timeout kill leaves no zombie; memory cap stops a
  2 GiB runaway; oversize payload refused typed.
- **Loom 4/4 passed at preemption_bound=3** — bounded scope, labelled:
  unbounded exploration did not finish (~2 h, killed). Loom caught a
  real modelling error during development (invariant corrected;
  accounting code unchanged).
- Demo (release, this host): 200 echo jobs @ 4 workers = **1,832
  jobs/s**, p50 26 ms; crash recovery **78 ms** including 25 ms
  backoff. The isolation-vs-throughput ratio against Lane B is owed —
  profiles differ; stated qualitatively in PROCPOOL.md.

## Lane C — Floci baseline (`floci/`, `FLOCI.md`)

Floci 2.7.0 **ran and was benchmarked**. `podman run` is blocked in
this sandbox (verbatim failures in `evidence/floci-run.txt`), so the
pulled image's own binary ran natively on the host — every number
carries the label **"native binary, no container"**.

- SQS round-trip, N=2,000, 256 B, 1 producer + 1 consumer, this host:
  2,000/2,000 completed; send p50 56.1 ms / p99 178.6 ms; round-trip
  p50 99.5 ms / p99 304.3 ms. Throughput 18.62 msg/s is
  **producer-bound**, flagged as such — not a Floci saturation figure.
- Honest framing (FLOCI.md): a local emulator comparison measures
  architecture/overhead on identical hardware. It does **not**
  establish real AWS/Cloudflare production performance; that needs
  Leo's cloud accounts and spend — his gate. Lambda execution in
  Floci is container-backed and was **not** validated here.

## Lane A — docs (`DESIGN-RECOVERY.md`, `SPEC.md`, `ADOPTIONS.md`, `COMPARISON.md`)

- Adoptions, all verified against the local registry cache:
  apalis 1.5.0 + apalis-postgres 1.3.0, tokio 1.55.x, rayon 1.12.0,
  polars 0.55.2 (adopted; first proof in this estate is Lane B's
  feature run), wgpu pinned 24.0.5 (only version proven in-estate;
  cache also holds 31.0.1, not adopted). Admission: tokio bounded
  mpsc + Semaphore adopted; crossbeam rejected for admission, flume
  rejected (no capability gap); **no pool crate exists in the cache —
  the pool is the one deliberate in-crate build**, justified in
  ADOPTIONS.md.
- `COMPARISON.md` is a **documentation** comparison (theDAF+Apalis vs
  Cloudflare Queues/Workers, SQS+Lambda, Kinesis) with web-verified
  limits and sources — architecture statements, not benchmarks.

## KPI evidence

`evidence/demo-kpis.json` (Lane B ramp, Polars variant in
`demo-kpis-polars.json`), `evidence/floci-kpis.json`, raw runs and
cargo test logs alongside. Every number in this pack is scope-labelled
at its source file.

## Win/loss ledger

Five entries appended to the merged ledger
(`research-validate-extend-2026-12-30/win_loss_ledger_merged.jsonl`,
now 45): demo validated (in-memory scope), procpool validated
(bounded loom), Floci baseline settled, **comparison inconclusive —
open debt**, **wgpu inconclusive — open debt**. `suppression_allowed:
false` throughout.

## Owed, plainly

1. Like-for-like saturation benchmark, both paths, same profile —
   Kali commands in FLOCI.md §5.
2. wgpu shader-vs-oracle on real GPU — command in IMPL.md.
3. Differential proof, substrate vs daf-messaging (M1) — before any
   migration talk.
4. RSS-accurate process accounting (cgroup v2) and production
   confinement (seccomp/namespaces) for the process pool.
5. Placement: Lane B recommends `crates/daf-scale` in the
   composition proto's daf-* pattern; final placement is the
   composition lane's call, not this pack's.
