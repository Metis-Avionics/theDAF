# Segment 3 — Storage/cache surface: theSix tiers vs Floci-S3 / Floci-DynamoDB

Status: **HALF-MEASURED.** Floci-S3 baseline recorded under the
segment profile; **no like-for-like theSix run exists** — the
mismatch is the result.

## Measured: Floci-S3 (this pack, same session as the queue segment)

Profile: N=2,000 objects × exactly 256 B, sequential single client,
put-all-then-get-all, path-style REST, stdlib Python SigV4 client.
Harness: `scripts/bench_s3.py`. Evidence:
`evidence/floci-s3-kpis.json`.

| Metric | Value |
|---|---|
| Completed | 2,000 PUT + 2,000 GET, payload-verified on GET |
| Wall | 6.204 s |
| PUT latency p50 / p95 / p99 / mean | 1.520 / 2.083 / 2.774 / 1.572 ms |
| GET latency p50 / p95 / p99 / mean | 1.383 / 2.228 / 3.714 / 1.525 ms |

Scope: Floci 2.7.0 local emulator, native binary (no container),
single host. NOT real AWS S3, NOT production performance.

## Not measured: theSix under this profile — and why

theSix is a multi-tier cache/continuity control plane with an
**in-process API** (L0 in-memory → L6 Postgres authority). It exposes
no S3-shaped (or DynamoDB-shaped) HTTP object interface, so there is
no honest way to point the S3 harness at it. The existing theSix
measurement (scalability programme, 2026-12-30: CacheManager
≈68k ops/s/thread, crate scope, stub tiers, standalone harness) is an
in-process get/put profile — a *different workload shape* from
sequential HTTP object PUT/GET, and quoting the two side by side
would be an unlike comparison.

The like-for-like run is OWED, and it needs one of:
1. an S3-shaped adapter in front of a theSix tier (then run
   `scripts/bench_s3.py` against it unchanged), or
2. a redefinition of the segment to the cache shape (in-process
   get/put at stated size/concurrency) with a Floci-DynamoDB
   counterpart — but DynamoDB-over-HTTP vs in-process cache still
   carries the transport delta named in the queue segment.

Either is a build decision, not a benchmark afternoon. Recorded as
open debt in the ledger.

## Verdict (storage surface only)

Floci-S3's local overhead shape is now on record (above). No
comparative verdict against theSix is offered: the interfaces do not
match, and the mismatch — object-store HTTP vs in-process tiered
cache — is itself the architectural fact this segment establishes.
