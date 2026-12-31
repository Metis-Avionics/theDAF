# Per-surface benchmarks — like-for-like, segmented per surface

2026-12-30. Leo's correction to the theDAF/Floci programme: the Floci
benchmark was only ever meant to **segment per surface** — Floci-SQS
compares against the queue surface (Apalis), Cloudflare Workers
against the compute surface, and so on. The parent pack's head-to-head
was inconclusive precisely because it compared unlike profiles. This
pack redoes the comparison properly. **Per-surface verdicts only; no
aggregate winner exists in this pack.**

Parent pack: `~/workspace/metis/finish/thedaf-apalis-scale-floci-2026-12-30/`
(its README and COMPARISON.md now carry a dated correction pointing
here).

## Results at a glance

| Surface | Status | One-line result |
|---|---|---|
| Queue — Apalis vs Floci-SQS | **MEASURED**, identical profile, same host, same session | Round-trip p50 1.84 ms in-process vs 4.47 ms emulated-SQS-over-HTTP; the SQS side is producer/transport-bound at this profile (347 msg/s ceiling from its own send latency). Durability mismatch named (in-memory backend vs persistent-path emulator). Full caveats: `segments/queue.md` |
| Compute — process pool vs Workers / Lambda-via-Floci | Documentation-only | No like-for-like run exists: Workers needs Leo's Cloudflare account; Floci Lambda is container-backed and `podman run` is blocked here (re-verified today: netavark). Workload shapes differ regardless (process spawn vs isolate invocation). `segments/compute.md` |
| Storage/cache — theSix vs Floci-S3 | Half-measured | Floci-S3 baseline on record (PUT p50 1.52 ms, GET p50 1.38 ms, N=2000×256 B sequential). theSix has no S3-shaped interface to point the harness at — mismatch is the result; adapter run owed. `segments/storage-cache.md` |
| Messaging — theMQL/daf-messaging vs Floci-SNS | Documentation-only | Semantics differ (queryable message log vs fire-and-forget fanout) and no local theMQL counterpart exists to run. `segments/messaging.md` |

## Method, in one paragraph

Surface map first (`SURFACE-MAP.md`): for each surface, the exact
workload shape that makes the comparison like-for-like, with matching
semantics (size, rate profile, persistence, delivery guarantee) — or
the mismatch named as the result. Measured segments ran **identical
profiles on both sides in the same session on the same host**: the
queue segment's two runs are minutes apart, because this pack's own
evidence shows the same Floci harness on the same profile produced a
~19× different wall time in an earlier, contended session — only
same-session pairs carry comparative weight.

## Host and execution record (scope for every number)

Sandbox VM, 4 vCPU / 8 GiB at run time. Floci 2.7.0 ran as its
extracted native binary (no container — `podman run` blocked,
netavark; same execution mode as the parent pack, labelled
everywhere). Apalis 1.5.0 ran in-process (new `queue-bench/` crate).
All runs single-run, N=2,000, payload parameter 256 (260 B on the
wire for the queue body construction — see `segments/queue.md`).
**No number in this pack is a claim about any provider's production
performance.** A real cloud run needs Leo's AWS and Cloudflare
accounts and spend — his gate.

## Files

- `SURFACE-MAP.md` — the segment definitions and comparators.
- `segments/queue.md`, `segments/compute.md`,
  `segments/storage-cache.md`, `segments/messaging.md` —
  per-surface verdicts, numbers, mismatches, owed runs.
- `queue-bench/` — Apalis-side queue harness (Rust, edition 2024).
- `scripts/bench_sqs.py` — Floci-SQS harness (unchanged copy of the
  parent pack's), `scripts/bench_s3.py` — Floci-S3 harness (new).
- `evidence/` — KPI JSONs and raw run logs for all three measured
  runs, plus the queue-bench build log.

## Push record

Pushed to theDAF draft PR [#69](https://github.com/Metis-Avionics/theDAF/pull/69)
under `tools/per-surface-benchmarks-2026-12-30/` as a lossy-labelled
snapshot chunk (no git history, no binaries — `queue-bench/target/`
and the Cargo.lock of the bench crate excluded as build artefacts;
the pack locally is the full record). PR #69 remains an open draft
whose own text says do not merge — left unmerged.
