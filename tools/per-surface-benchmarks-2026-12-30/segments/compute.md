# Segment 2 — Compute surface: theDAF process pool vs Cloudflare Workers / Lambda-class

Status: **DOCUMENTATION-ONLY. No like-for-like run exists, and none
is claimed.**

## Why there is no measured segment

- **Cloudflare Workers** runs on Cloudflare's edge (V8 isolates).
  There is no local Workers runtime in this estate, and a real run
  needs Leo's Cloudflare account — his gate.
- **AWS Lambda via Floci** is not an in-process emulation: Floci
  executes functions in real containers. In this sandbox `podman run`
  is blocked — re-verified for this pack on 2026-12-30:
  `podman run` → `Error: netavark: invalid version number` (netavark
  binary absent; the parent pack's FLOCI.md §4 records the full
  failure chain: fuse-overlayfs, crun keyring). So the
  Lambda-emulated compute path **genuinely does not exist here**.
  On Leo's Kali host (working podman + the socket mount in the
  parent pack's `floci/compose.yaml`) it should run; the owed
  command sequence is in the parent pack's FLOCI.md §5 pattern,
  applied to a Lambda create/invoke harness that remains to be
  written once the runtime exists.
- **The workload shapes do not match anyway.** The process pool's
  measured demo (parent pack, Lane D) is process-spawn echo jobs:
  1,832 jobs/s @ 4 workers, crash recovery 78 ms — release build,
  this host, prototype scope. A Workers/Lambda invocation is an
  isolate/function invocation with no process spawn, a stated
  CPU/memory envelope, and a cold/warm distinction the process pool
  does not have (its analogue is pool warm-up / worker recycling).
  Quoting 1,832 jobs/s next to any Workers or Lambda figure would be
  exactly the unlike-profile comparison this pack exists to correct.

## What is documented (not measured)

Architecture and published limits for Workers (isolates, CPU time
default 30 s configurable to 5 min, consumer wall 15 min via Queues)
and Lambda (128 MB–10 GB memory/CPU coupling, 15 min max timeout)
are in the parent pack's COMPARISON.md, web-verified 2026-12-30.
The process pool's distinguishing properties are architectural, not
throughput claims: per-process resource caps (RLIMIT_AS, wall-clock
kill), crash/poison isolation with worker retirement, no spawning
outside the pool — 8/8 named security tests, parent pack Lane D.

## Verdict (compute surface only)

No performance verdict. The segment's result is the mismatch itself:
process-pool execution and isolate/function execution are different
shapes, the only local Lambda route is container-blocked, and a real
comparison requires Leo's cloud accounts (Workers, Lambda) or a
Kali-host Floci Lambda run. Open debt, recorded in the ledger.
