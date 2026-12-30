# Segment 1 — Queue surface: Apalis vs Floci-SQS

Status: **MEASURED, both sides, identical profile, same host, same
session (2026-12-30, minutes apart).** Per-surface verdict only.

## The like-for-like profile

| Parameter | Both sides |
|---|---|
| N | 2,000 messages |
| Body | Byte-identical construction: `{send_ts_ns:020}:{seq:06}:{pad}` — the Python harness's `--payload-bytes 256` produces a **260-byte** body (28 chars of header + 232 pad); the Rust harness replicates the construction exactly and reports `body_bytes_on_wire: 260`. The "256" is a parameter name, not the wire size — recorded, not hidden. |
| Producer | 1, sequential sends, per-send latency measured |
| Consumer | 1 (SQS: 1 thread, ReceiveMessage batch 10, long-poll 5 s; Apalis: worker concurrency 1), handler = parse body only, no artificial work |
| Completion | SQS: DeleteMessageBatch. Apalis: handler return (job leaves backend) — the delete-equivalent |
| Delivery guarantee | At-least-once, both sides |
| Shedding | None either side: SQS intake is effectively unbounded; the Apalis bench therefore runs **without** the substrate's admission bound. Backpressure is a substrate property measured in the parent pack, not part of this segment. |

Harnesses: `scripts/bench_sqs.py` (unchanged copy of the parent pack's
Floci harness) and `queue-bench/` (new Rust crate, Apalis 1.5.0
VecDequeBackend). Evidence: `evidence/floci-sqs-kpis.json`,
`evidence/apalis-queue-kpis.json`, raw runs alongside.

## Results (single run each, this host: 4 vCPU / 8 GiB sandbox VM)

| Metric | Floci-SQS | Apalis (in-process) |
|---|---|---|
| Completed | 2,000 / 2,000 | 2,000 / 2,000 |
| Wall | 5.757 s | 0.016 s |
| Overall throughput | 347.4 msg/s | 126,696 msg/s |
| Send latency p50 / p99 / mean | 2.046 / 23.621 / 2.866 ms | 0.001 / 0.004 / 0.001 ms |
| End-to-end round-trip p50 / p95 / p99 / mean | 4.474 / 22.576 / 29.635 / 6.034 ms | 1.836 / 2.232 / 2.275 / 1.835 ms |

## What this does and does not establish — read before quoting

1. **The throughput gap is transport, not queue quality.** The SQS
   side pays an HTTP round-trip + SigV4 signing in an interpreted
   Python client against a JVM-native emulator, per message; its wall
   time is producer-bound (mean send 2.866 ms ⇒ ceiling ≈ 350 msg/s,
   matching the observed 347). The Apalis side is an in-process
   function call (~1 µs). Comparing the two throughput figures as
   "queue speed" would repeat the parent pack's error in a new shape.
2. **The honest comparable is the round-trip shape**: once a message
   is in, end-to-end latency p50 is 4.47 ms (emulated SQS over HTTP)
   vs 1.84 ms (in-process Apalis). Even this carries the transport
   delta; what it establishes is the *overhead shape* of an
   SQS-shaped API hop vs an embedded queue on identical hardware —
   the comparison the parent pack's FLOCI.md §6 always said was the
   legitimate one.
3. **Durability mismatch (named, unresolved):** the Apalis side ran
   its in-memory VecDequeBackend; Floci-SQS ran with a persistent
   storage path. A durability-matched Apalis run is the
   Postgres-backed lane (proven functionally 2026-12-25 on PG 16.16;
   not re-benchmarked under this profile here). This segment's
   numbers are therefore **volatile-queue vs persistent-queue** and
   must be quoted with that label.
4. **Cross-session warning:** the parent pack's Floci-SQS run
   (2026-12-30, earlier session) recorded wall 107.4 s / send p50
   56.1 ms for the identical harness and profile — on a contended,
   pre-restart VM. Same code, ~19× different wall. This is direct
   evidence that single-host emulator numbers move with host
   contention, and that only same-session pairs (like this segment's)
   carry any comparative weight at all.
5. Cloudflare Queues belongs to this surface but is documentation-only
   (limits table in the parent pack's COMPARISON.md): no local
   Cloudflare runtime exists and a real run needs Leo's account.

## Verdict (queue surface only)

Under an identical sequential round-trip profile on one host, the
embedded Apalis queue's round-trip latency is lower and far tighter
(p99 2.28 ms vs 29.64 ms) than the emulated-SQS-over-HTTP path, and
the emulated path is producer/transport-bound at this profile. No
claim is made about real AWS SQS, about either system at saturation,
or about any other surface.
