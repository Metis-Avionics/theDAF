# Comparison — documentation-based, NOT measured performance

Pack: `thedaf-apalis-scale-floci-2026-12-30/`, Lane A (docs/design), 2026-12-30.

> **This is a documentation comparison.** Every figure in the cloud
> columns is a published service limit or documented behaviour from the
> vendor's own documentation, checked 2026-12-30 (sources below). Every
> figure in the theDAF column is a design constant from `SPEC.md` /
> the 2026-12-25 packs. **No system here was benchmarked against any
> other.** Nothing in this table is a measured performance claim, a
> throughput promise, or evidence that one shape is faster than another.
> Limits change; re-check vendor docs before relying on any figure.

## Feature / architecture table

| Dimension | theDAF + Apalis (this design) | Cloudflare Workers + Queues | AWS SQS + Lambda | AWS Kinesis Data Streams (class) |
|---|---|---|---|---|
| Shape | Single native binary / library in your own process; queue in your Postgres | Managed edge runtime (V8 isolates) + managed queue; consumer is a Worker script | Managed queue + managed function runtime; Lambda polls via event source mapping | Managed append-only sharded log; consumers poll or use enhanced fan-out push |
| Deployment / ops owner | You: host, Postgres, upgrades | Cloudflare | AWS | AWS |
| Delivery semantics | At-least-once; effects idempotent by `(tenant, lane, idempotency_key)`; exactly-once **refused as a claim** | At-least-once; messages may be delivered more than once; consumer must be idempotent | Standard: at-least-once, best-effort ordering. FIFO: exactly-once processing, strict order per message group, 5-minute deduplication window | At-least-once per shard; strict ordering per partition key within a shard |
| Message / record size | Payload oversize refused typed at admission; large artefacts by reference (spec §2; no fixed byte cap in the design — pool slot size is the operative bound, 64 KiB spec default) | **128 KB** max message size | **256 KiB** max message size (long-standing documented maximum; S3-pointer pattern for larger) | **1 MB** max record by default (documented payload ceiling now up to 10 MiB for intermittent large records) |
| Throughput ceiling (documented) | Bounded by your Postgres + host; per-lane bounds are config (queue bound 256/lane as built 2026-12-25). No vendor ceiling; no measured figure claimed here | **5,000 msg/s per queue**; exceeding it makes `send()` throw `Too Many Requests` | Standard: nearly unlimited TPS. FIFO: 300 TPS per API action (3,000 msg/s batched); high-throughput mode up to 70,000 TPS non-batched in the largest regions (incl. Europe (Ireland)) | Per shard: **1 MB/s or 1,000 records/s in**, **2 MB/s out** shared (2 MB/s per consumer with enhanced fan-out); scale by adding shards |
| Consumer concurrency | Per-lane worker concurrency, your config | Up to **250 concurrent consumer invocations** (push-based) | Lambda scaling managed by event source mapping; account concurrency quotas apply | Per-shard read transactions: 5 `GetRecords` calls/s shared by standard consumers |
| Max processing time | Per-lane wall-clock cap set at lane registration (recovered constants: 60 s / 120 s / 600 s by lane class) | Consumer wall time **15 min**; CPU time default 30 s, configurable to **5 min** | Lambda max timeout **15 min**; visibility timeout up to **12 h** (default 30 s) | n/a (consumer-paced; records retained for replay) |
| Retries / dead letter | Apalis `RetryPolicy` + attempt bound; dead-letter with typed reason; release refunds attempt | Up to **100 retries**; dead-letter queue supported | Redrive policy to a DLQ; Lambda partial-batch failures supported | No DLQ concept; failed records are re-read from the shard iterator (consumer-managed) |
| Retention | Postgres rows until completed/dead-lettered per your policy; evidence ledger is yours | Configurable up to **14 days** (24 h fixed on Workers Free); backlog cap **25 GB per queue** | 60 s to **14 days** (default 4 days) | 24 h default, extendable up to 365 days (documented feature) |
| Backpressure shape | Bounded admission; typed shed (`Shed{depth, bound}`) returned to the producer; per-tenant quotas; shed counted as a KPI | Producer-side exception at the per-queue throughput limit; consumer `max_concurrency` optional, otherwise auto-scales | Effectively unbounded intake on Standard queues (backpressure is cost/age-of-oldest-message monitoring); FIFO TPS limits throttle with errors | `ProvisionedThroughputExceededException` on hot shard; partition-key hotspots are the classic failure mode |
| Ordering | Per-lane claim order via Postgres leases; no global FIFO claimed | No ordering guarantee | FIFO queues only; per message group | Per partition key, per shard |
| Compute beyond the handler | In-process tiers: Rayon CPU pool, wgpu where detected (CPU fallback, identical verdicts), Polars aggregation — same binary, no extra service | Worker CPU limits above; heavier compute means another service | Lambda memory/CPU coupled (128 MB–10 GB documented range); heavier compute means another service | Stream processing is a separate consumer app (or Kinesis Data Analytics / Lambda) |
| Data locality / sovereignty | Your host, your Postgres; nothing leaves the machine unless you send it | Cloudflare's edge network | AWS region you choose | AWS region you choose |
| Cost model | Host + Postgres you already run; no per-message charge | Per-operation pricing beyond plan allowances | Per-request + Lambda per-invocation/duration pricing | Per-shard-hour (provisioned) or per-GB ingested (on-demand) |

## Reading the table honestly

- The managed services win on operated scale and on not owning a
  database. The theDAF shape wins on data locality, per-message cost at
  estate scale, embedding inside an existing Rust binary, and on
  semantics the managed queues do not offer (policy re-derivation in
  the handler, sealed evidence, typed shed taxonomy as a first-class
  KPI). Those are architecture statements, not benchmarks.
- The closest managed analogue to this design is SQS FIFO + Lambda
  (dedupe window, DLQ, per-group ordering) — with the difference that
  this design refuses the exactly-once *claim* and keeps dedupe
  identity for the life of the evidence ledger, not a 5-minute window.
- Kinesis is a different class (ordered replayable log, not a job
  queue); it is included because Leo's directive named the class, not
  because it is interchangeable with a work queue.
- Floci (this pack's local-emulation lane) exists so the managed-shape
  behaviours can be exercised locally; emulation is not equivalence,
  and nothing in this table rests on it.

## Sources (checked 2026-12-30)

- Cloudflare Queues limits — message size 128 KB, 5,000 msg/s per
  queue, batch 100, retries 100, retention up to 14 days, backlog
  25 GB, 250 concurrent consumer invocations, consumer wall 15 min /
  CPU up to 5 min: https://developers.cloudflare.com/queues/platform/limits
- Amazon SQS message quotas — FIFO 300 TPS / 3,000 msg/s batched,
  high-throughput mode regional TPS (70,000 in US East (N. Virginia),
  US West (Oregon), Europe (Ireland)): https://docs.aws.amazon.com/AWSSimpleQueueService/latest/SQSDeveloperGuide/quotas-messages.html
- Amazon SQS documented parameters — max message size 256 KiB,
  retention 60 s–14 days (default 4 days), visibility timeout 0–12 h
  (default 30 s), FIFO 5-minute deduplication: AWS SQS Developer Guide
  / SetQueueAttributes reference, via AWS documentation.
- Amazon Kinesis Data Streams quotas — per-shard 1 MB/s or 1,000
  records/s write, 2 MB/s read, payload up to 10 MiB:
  https://docs.aws.amazon.com/kinesis/latest/dev/service-sizes-and-limits.html
  and the Kinesis Data Streams FAQ (1 MB record, shard throughput):
  https://aws.amazon.com/kinesis/data-streams/getting-started/
- theDAF column: `SPEC.md` and `DESIGN-RECOVERY.md` in this pack, and
  the 2026-12-25 packs cited there. Design constants, not measurements.
