# theDAF core — factory, DataAccess, compute substrate

Scope: catalogue-bench harness, this session, two full runs, sandbox
VM (4 vCPU / 8 GiB, shared, contended). Median-of-repeats per run;
both runs reported — pairs are judged across runs, not within one.

## DataAccessFactory instantiation

| Operation | Run 1 | Run 2 | Verdict |
|---|---|---|---|
| `with_six_cache(...).create()` | 0.113 µs | 0.114 µs | Factory cost is struct assembly + authorizer check: **~0.1 µs, identical for both inlets** |
| `DataAccessFactory::new(MemoryCache).create()` | 0.113 µs | 0.113 µs | No inlet premium |

## DataAccess operations (MemoryRepository behind both inlets, N=2000)

| Operation | Six inlet | Plain MemoryCache inlet |
|---|---|---|
| post | 30.1 / 30.4 µs | 56.9 / 54.8 µs |
| query (cache-hot) | 51.3 / 44.3 µs | 146.6 / 145.8 µs |

Query costs more than post in both inlets (repository + cache +
authorizer path). The Six inlet is faster on both operations in both
runs — the deprecated daf-cache MemoryCache leg is the slower cache
path in this harness. This is an inlet comparison, not a shim pair.

Per-backend DataAccess: the only repository backend runnable here is
MemoryRepository. Postgres-backed repository timing is **OWED**:
command — catalogue-bench variant with `daf-repository`'s Postgres
backend against Postgres 16, `CATBENCH_PG_URL=postgres://… ` —
the backend wiring does not exist in this harness yet; not fabricated.

## Compute substrate (REUSED, not re-run — same host, same day)

From `thedaf-apalis-scale-floci-2026-12-30` and
`per-surface-benchmarks-2026-12-30`, cited at their scopes:

| Functionality | Measured | Scope |
|---|---|---|
| Apalis queue round-trip | p50 1.84 ms | in-process, VecDequeBackend, N=2000, same-session pair vs Floci-SQS 4.47 ms |
| Apalis bounded-admission ramp | offered 5,456 → completed 967, shed 4,489, errors 0, cap held at 4 | prototype crate scope; rule found: pool ≥ concurrency |
| Process pool | 1,832 jobs/s @ 4 workers; crash recovery 78 ms | release/prototype scope, Lane D demo |
| Memory pool | pool 4 allocations / 963 reuses on the ramp | bounded pool, typed shed at exhaustion |

Re-running these in this harness would measure the same prototypes
again on the same host; the numbers stand at their original scopes.
