# FLOCI.md — Lane C: Floci benchmark baseline

Pack: `thedaf-apalis-scale-floci-2026-12-30` · Lane C · Date: 2026-12-30
Status: **Floci RAN and was benchmarked in the Muse sandbox (as its extracted native binary — containers are blocked here, see below). Numbers in `evidence/floci-kpis.json` are real, scope-labelled, single-run. A containerised rerun on Leo's Kali host is OWED for the clean comparison.**

---

## 1. What Floci is

Floci is a free, open-source (MIT), local **AWS emulator** — the community successor position to LocalStack Community Edition, which was sunset in March 2026 (auth tokens / feature gates). Verified 2026-12-30 from Floci's own docs, Docker Hub and its services reference (links §7):

- Image: **`floci/floci:latest`** (fully-qualified: `docker.io/floci/floci:latest`). The old `hectorvent/floci` image is deprecated.
- Single endpoint: **`http://localhost:4566`** — same port, endpoint-override pattern and dummy-credential convention as LocalStack (`AWS_ENDPOINT_URL=http://localhost:4566`, any non-empty credentials unless stricter checks are enabled).
- Implementation: Quarkus compiled to a GraalVM native image (~90 MB image claimed by the project for the base; the `:latest` pulled here reported 436 MB in podman, containing the full service set — project figure and observed figure differ, both recorded).
- Version benchmarked here: **2.7.0** (image build 2026-12-15, `FLOCI_VERSION=2.7.0`).
- No account, no auth token, no feature gates.

## 2. Comparison design (what this lane is the baseline for)

**Same host, same load profile, two queue paths:**

| | Path A — AWS-side baseline (this lane) | Path B — native (sibling lane) |
|---|---|---|
| Queue | Floci-emulated **SQS** at `localhost:4566` | theDAF + Apalis native pipeline (Postgres-backed) |
| Client protocol | SQS Query protocol, SigV4, stdlib client | Native |
| Workload | 1 producer + 1 consumer thread, concurrent; N=2000 messages, 256 B payload; consumer ReceiveMessage batch 10 (long-poll 5 s), parse, DeleteMessageBatch | Must match: same N, payload, concurrency, batching semantics as closely as the native API allows |
| Metrics | Overall wall + throughput; per-message SendMessage API latency; per-message end-to-end queue round-trip latency (send timestamp embedded in body → consumer receive); p50/p95/p99/max/mean | Same metric definitions |

Harness: `floci/bench_sqs.py` (stdlib-only Python — no aws CLI / boto3 needed), `floci/run-floci.sh`, `floci/compose.yaml`. Raw output: `evidence/floci-run.txt`. Structured numbers: `evidence/floci-kpis.json`.

**Known design limitation (recorded, not hidden):** with a single-threaded sequential producer, overall throughput is producer-bound (ceiling = 1/send-latency). The latency percentiles are the comparable baseline; a saturation-throughput variant needs a parallel producer on both paths. That variant is OWED (§5).

## 3. Results — real, scope-labelled

**Scope of the numbers below: Floci 2.7.0 SQS path, one run, N=2000, 256 B payload, on the Muse sandbox VM (1.5 shared vCPU, 6 GiB RAM) — a weak, shared host. Floci ran as the extracted image binary directly on the host (no container; §4), SQS service in-process. Client: single Python process, 1 producer + 1 consumer thread.**

| Metric | Value |
|---|---|
| Messages requested / received+deleted | 2000 / 2000 (complete, error: null) |
| Wall time | 107.402 s |
| Overall throughput | 18.62 msg/s — **producer-bound** (ceiling from mean send latency ≈ 18.7 msg/s); NOT a Floci saturation figure |
| SendMessage latency | p50 56.1 ms · p95 106.3 ms · p99 178.6 ms · max 906.0 ms · mean 53.6 ms |
| End-to-end queue round-trip latency | p50 99.5 ms · p95 217.2 ms · p99 304.3 ms · max 948.5 ms · mean 112.2 ms |

These latencies are high in absolute terms — this is a 1.5-vCPU shared sandbox running both emulator and client, with per-call SigV4 signing in interpreted Python. They are a **baseline for same-host comparison only**, not a statement about Floci on real hardware.

## 4. How Floci was actually run here (honest execution record)

`podman pull` works in this sandbox; `podman run` does not. Full verbatim record in `evidence/floci-run.txt`. Summary:

1. `podman pull floci/floci:latest` → failed: no unqualified-search registries configured. Fully-qualified `docker.io/floci/floci:latest` → **pulled OK** (image id `14f0bbbba330…`).
2. `podman run` (overlay) → failed: fuse-overlayfs, `fuse: device not found` (no `/dev/fuse`).
3. vfs driver → graph-driver mismatch on the default root; vfs into `/tmp` → no space (512 MB tmpfs); vfs into `/var/tmp` → pull OK, run → `netavark: invalid version number` (netavark binary absent); `--network host` → `crun: create keyring … Operation not permitted`.
4. **What ran:** the vfs pull had unpacked the image layers, so the image's own GraalVM binary (`/app/application`, the image's Cmd) was executed directly on the host with the image's own env/args. Health endpoint returned `{"status":"UP", … "sqs":"running", … "version":"2.7.0"}` and the benchmark completed 2000/2000. Docker-backed Floci services were unavailable (no usable container runtime — Floci logged `DockerUnavailableException` warnings); **SQS does not need them.**
5. The sandbox VM restarted mid-session after the benchmark finished; the Floci process and tmpfs storage died with it. The KPIs had already been written to `evidence/`. Post-restart the VM has no podman at all, so the run could not be repeated in-session.

So: **the SQS numbers are real Floci numbers; the execution mode was "native binary, no container", not "containerised Floci".** Any comparison quoting them must carry that label.

## 5. OWED

- **Containerised rerun on Leo's Kali host** (real `podman run`, same harness) — exact commands:
  ```bash
  cd floci/
  bash run-floci.sh            # pulls docker.io/floci/floci:latest, runs on :4566, benchmarks N=2000/256B, writes ../evidence/
  # or manually:
  podman pull docker.io/floci/floci:latest
  podman run -d --name floci-bench -p 4566:4566 docker.io/floci/floci:latest
  python3 bench_sqs.py --endpoint http://localhost:4566 --n 2000 --payload-bytes 256 --out ../evidence/floci-kpis.json
  podman rm -f floci-bench
  ```
- **Saturation-throughput variant:** parallel producer (e.g. 8 senders) on both paths, so throughput measures the queue, not the client.
- **Path B numbers** (theDAF+Apalis native) under the identical profile — sibling lane; no comparison verdict exists until both sides exist on the same host.

## 6. Honest framing — read before quoting anything

> **Floci is a local emulator. This comparison measures architecture and overhead differences between two queue implementations running on identical hardware. It does NOT establish real AWS performance, and it does NOT establish Cloudflare (or any other provider's) production performance. Emulated SQS has no real AWS network path, no multi-AZ replication, no real IAM/throttling behaviour, and no production load profile. A real cloud benchmark requires Leo's own cloud accounts and spend — that is Leo's gate, and nothing in this pack substitutes for it.**

What the comparison *can* legitimately show: relative per-call overhead and latency shape of "SQS-shaped API over HTTP, emulated locally" vs "native theDAF+Apalis pipeline", on one machine, under one stated load profile. Nothing more.

## 7. Service fidelity — what Floci emulates well enough for this comparison, and what it doesn't

Per Floci's official services reference (https://floci.io/floci/services/, read 2026-12-30) and README (https://github.com/floci-io/floci):

**Good enough for this comparison (in-process emulation, real AWS wire protocol):**
- **SQS** — 23 operations, Query + JSON protocols. *This is the service benchmarked here; CreateQueue/SendMessage/ReceiveMessage/DeleteMessageBatch all worked as specified.*
- **S3** — 60 operations, REST XML, stateful. Usable as a comparison sidecar (not benchmarked in this lane).
- SNS (40 ops), DynamoDB (62 ops) + Streams, IAM (181 ops), STS, KMS, Secrets Manager, SSM, Step Functions, EventBridge, CloudWatch Logs/Metrics, Kinesis, API Gateway v1/v2 — broad in-process coverage; adequate for functional/integration comparison, not for performance claims.

**Not equivalent / not usable for this comparison:**
- **Lambda** — 76 control-plane operations, but function *execution* runs in **real Docker containers** (warm pools, event-source mappings). Fidelity therefore depends on a working container runtime; in this sandbox Lambda execution was **unavailable** (no Docker/Podman runtime usable) and is **not validated** by this lane. On Leo's Kali host it should work via the podman socket mount noted in `compose.yaml`.
- RDS, Neptune, DocumentDB, ElastiCache, MemoryDB, MSK, Amazon MQ, ECS, EC2, EKS, MWAA, OpenSearch, ECR, CodeBuild, Managed Flink — likewise **real-container-backed**; same runtime caveat.
- Anything where the point is AWS's actual distributed behaviour — SQS FIFO ordering/dedup at scale, visibility-timeout behaviour under real contention, throttling, cross-AZ latency — an emulator on one host cannot establish it, however many operations it implements.
- Long tail: ~140 services report "running" (health output, this run), but operation counts vary widely (some are single-operation stubs, e.g. Bedrock AgentCore data plane = 1 canned-response operation per the services page). "Service listed" ≠ "service faithfully emulated".

## 8. Files

- `floci/bench_sqs.py` — workload (stdlib-only, SigV4 Query protocol)
- `floci/run-floci.sh` — pull/run/benchmark/teardown for a normal host, incl. the sandbox fallback as comments
- `floci/compose.yaml` — compose equivalent
- `evidence/floci-run.txt` — full raw record: failed container attempts verbatim + successful binary run + benchmark output
- `evidence/floci-kpis.json` — structured KPIs, scope-labelled

No GitHub pushes were made for this lane.
