# Surface map — like-for-like comparison segments

2026-12-30. Leo's correction to the theDAF/Floci programme: comparisons
are **like-for-like, segmented per surface**. Floci was only ever a
per-surface segmentation tool — Floci-SQS is the comparator for the
queue surface, Cloudflare Workers for the compute surface, and so on.
The parent pack's single head-to-head (Apalis burst ramp vs Floci-SQS
sequential round-trip) compared unlike profiles and is superseded by
this pack (see the correction note in the parent pack's README and
COMPARISON.md).

## Rule of the pack

A segment is comparable only when **workload shape and semantics
match**: same message/object size, same rate profile, same persistence
semantics, same delivery guarantee. Where semantics cannot be matched,
the mismatch *is* the result and is reported as such. **Per-surface
verdicts only. No aggregate winner is computed or implied.**

## The segments

| # | Surface | Ours | Comparator(s) | Like-for-like workload shape | Status |
|---|---|---|---|---|---|
| 1 | Queue / job queue | Apalis 1.5.0 (theDAF substrate) | Floci-SQS (measured); Cloudflare Queues (documentation) | N=2000, body 260 B on the wire (see segment doc), 1 sequential producer, 1 consumer, batch-10 receive/delete on the SQS side, parse-only handling, completion = delete-equivalent; at-least-once both sides; no shedding either side (SQS intake is effectively unbounded, so the Apalis side also accepts everything) | **MEASURED both sides, this pack** |
| 2 | Compute / worker execution | theDAF process pool (Lane D, parent pack) | Cloudflare Workers (documentation); AWS Lambda via Floci (emulation is container-backed — unavailable in this sandbox) | A unit of code execution per invocation with a stated CPU/memory envelope and a cold/warm distinction. The process pool's measured workload (process-spawn echo jobs) is **not** the same shape as an isolate/function invocation | **DOCUMENTATION-ONLY** — no like-for-like local run exists; see segments/compute.md |
| 3 | Storage / cache | theSix tiers (L0–L6) | Floci-S3 / Floci-DynamoDB (emulation) | Object storage shape: PUT/GET of fixed-size objects, sequential single client, N=2000 × 256 B — measured on the Floci-S3 side. theSix exposes an in-process cache API, not an object-store HTTP API, so there is no honest theSix run under this shape today | **HALF-MEASURED** — Floci-S3 baseline recorded; theSix run OWED via an S3-shaped adapter; mismatch named in segments/storage-cache.md |
| 4 | Messaging / pub-sub + query | theMQL / daf-messaging | Floci-SNS (+SQS fanout) | Publish/subscribe fanout with topic semantics vs theMQL's message-query runtime semantics — the surfaces overlap (message movement) but the guarantees differ (queryable message log vs fire-and-forget fanout). No theMQL clone exists locally to run | **DOCUMENTATION-ONLY** — semantic mismatch named in segments/messaging.md |

## What a real cloud run would need (all segments)

Leo's own cloud accounts and spend: a real Cloudflare account
(Workers + Queues deployed), a real AWS account (SQS, Lambda, S3 in a
named region), and the same harnesses pointed at real endpoints. That
is Leo's gate. Nothing in this pack substitutes for it, and no number
here is a claim about any provider's production performance — every
measured number is same-host, local-emulator or in-process, and is
labelled at its source.
