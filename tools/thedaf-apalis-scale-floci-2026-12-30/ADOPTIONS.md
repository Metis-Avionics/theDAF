# Adoptions — adopt-don't-build decisions

Pack: `thedaf-apalis-scale-floci-2026-12-30/`, Lane A (docs/design), 2026-12-30.
Local only; nothing pushed.

Standing rule applied: "Don't build if it's not worth it" — evaluate
equivalents, adopt where worthwhile, build only where bare, record the
decision. Version evidence below is the **local cargo registry cache**
(`~/.cargo/registry/cache/`, inspected 2026-12-30) — i.e. what is
available offline on this host. That is the scope of every version claim
in this file; it is not a crates.io freshness claim.

## Core adoptions

| Component | Decision | Version in local registry cache | Why |
|---|---|---|---|
| **apalis** | **Adopted** | `apalis 1.5.0`, `apalis-core 1.5.0`, `apalis-codec 1.5.0`; backend `apalis-postgres 1.3.0` | Already proven in prior lanes (evidence below). Building a durable queue/retries/rate-limit layer in-house would duplicate a proven dependency and re-open closures the 2026-12-25 lanes already settled. |
| **tokio** | **Adopted** (already the runtime everywhere) | `tokio 1.55.1` latest in cache (also 1.52.1–1.55.0); prior lanes pinned `=1.55.0` | Leo's recorded ruling: Tokio owns execution. No alternative runtime considered — the estate is Tokio throughout. |
| **rayon** | **Adopted** | `rayon 1.12.0` (+ `rayon-core 1.13.0`) | Already wired and determinism-proven in mitred-analysis / mitred-mc (ordered collect, bit-identical serial/parallel, named tests — crate scope, 2026-12-25 packs). The recommender prototype pinned `rayon =1.12.0`. |
| **wgpu** | **Adopted, feature-gated, off by default** | `wgpu 31.0.1` latest in cache; `wgpu 24.0.5` is the version actually compiled/proven in the 2026-12-25 compute lane | Only viable portable GPU compute API in the Rust estate. Detection/fallback seam proven with 24.0.5 (crate scope); **31.0.1 is cached but unproven in this estate** — the implementation lane pins 24.0.5 unless it re-proves the seam on the newer version. GPU compute itself remains unproven: no adapter on this host (no `/dev/dri`). Build cost is a real factor: wgpu feature compile ~7 min under host contention (2026-12-25 pack, that host/load scope) — another reason it stays off by default. |
| **polars** | **Adopted for the aggregation tier (T3)** | `polars 0.55.2` (full 0.55.2 component set in cache: core/lazy/io/ops/parquet/…) | Leo's 2026-12-30 directive names Polars; it is the only dataframe/aggregation engine in the local cache, and Polars is already in the wider estate's evidence (Python Polars 2.2.0 validation in the 2026-12-29 medallion cycles — different binding, recorded here only as familiarity, not as Rust-crate proof). Building KPI rollups by hand over raw records was the alternative; rejected — aggregation is exactly what Polars is for, and LazyFrame gives reproducible rollups. Caveat: Rust `polars 0.55.2` is **not yet proven in this estate**; first use is this pack's KPI aggregation, scoped accordingly. |

### Apalis evidence (prior lanes, scope-labelled)

- Daemonless prototype: Apalis 1.5.0 `WorkerBuilder` on Tokio,
  in-memory backend — 1 test passed, **prototype crate scope**
  (scope refusal + dedupe + single execution).
- Native-scan lane: Apalis jobs on Postgres backend (apalis-postgres
  1.3.0) — duplicate pushed twice → 1 outcome, 1 deduped, **1/1
  ignored-by-default integration test on real PostgreSQL 16.16**.
- Durable lane: claim/lease/heartbeat, crash-mid-job recovery, typed
  shedding in-transaction — **3/3 tests on real PostgreSQL 16.16**,
  single-threaded, pack scope.
- Verify/quantify lanes: **21/21 unit tests, mitred-jobs crate scope**;
  Postgres lane 1/1 on real PG 16.16.
- Build note carried forward: apalis-postgres compile-time sqlx macros
  need `SQLX_OFFLINE=true` or a schema-bearing `DATABASE_URL`.

## Pool / queue substrate candidates

The spec (`SPEC.md` §2–§3) needs: (a) a bounded in-process channel/
admission path, (b) a bounded memory pool. Candidates considered:

| Candidate | In local cache | Decision | Reason |
|---|---|---|---|
| `tokio::sync::mpsc` (bounded) + `tokio::sync::Semaphore` | Ships with tokio 1.55.x | **Adopted for in-process admission** | Already the recovered pattern (daemonless DESIGN.md names `sync::Semaphore` admission). Bounded mpsc gives backpressure by construction; zero new dependencies. The durable queue itself is Apalis/Postgres, not any in-process channel. |
| `crossbeam` / `crossbeam-channel` | `crossbeam 0.8.5`, `crossbeam-channel 0.5.17`, `crossbeam-queue 0.3.14`, `crossbeam-deque 0.8.8` in cache | **Rejected for the queue/admission path; permitted inside T1 CPU code** | Excellent primitives, but sync channels on async workers violate the tier rule (never block Tokio workers); Rayon already brings crossbeam-deque transitively for work-stealing. No new direct dependency for admission. |
| `flume` | `flume 0.11.1` and `0.12.0` in cache | **Rejected** | Capable bounded MPMC async+sync channel, but it would be a second channel idiom beside tokio mpsc with no capability the spec needs (bounded, async, multi-producer are all covered). Adopt-don't-build cuts both ways: don't adopt without a gap either. Revisit only if a measured gap appears. |
| A crates.io object/buffer pool (e.g. `object-pool` class crates) | **None found in local cache** (searched pool-oriented names; only `arc-swap` matched the pattern sweep) | **Not adopted — build the pool in-crate** | The spec's pool is small and its semantics are the product (fixed capacity, reset-on-release, typed exhaustion feeding the shed taxonomy and KPI accounting). With no cached candidate and semantics this specific, a small in-crate implementation is the bare-ground case the standing rule reserves building for. The pool must land with the §6 acceptance tests (no allocation beyond capacity, reuse with reset, typed exhaustion). |

## Rejected / not reconsidered

- **SQLite as queue backend or test substitute** — refused by Leo's
  recorded ruling; apalis-sqlite exists upstream and is excluded by
  design, not by oversight.
- **Redis as designed-in backend** — recorded 2026-12-25 as "optional
  later for throughput; not required, not designed-in". Unchanged.
- **Replacing daf-messaging's pool with Apalis** — rejected without a
  differential proof (see `DESIGN-RECOVERY.md` §4). Apalis is adopted
  as transport under/beside the existing semantics.
- **Exactly-once queue products/semantics** — refused as a claim;
  at-least-once + idempotent effects is the design.
