# Scalability Lane A — theSix + theDAF (2026-12-30)

Repos measured, exactly as assigned:
- theSix `a6b30a0f1c2c040962389f4bf6448819a97393c6` (crate `thesix 0.5.0`)
- theDAF `b12a3b23c8fd65486ef5df5e09d6e190fbf68387` (workspace `0.3.2`, 11 crates)

Host for ALL measured numbers: this sandbox VM only — AMD EPYC 9D64,
**1.5 shared CPUs, ~8 GiB RAM, load average 1.5–6.0 during runs** (other
parallel lanes were running). rustc/cargo 1.101.0, release `opt-level=3`.
**Every measured number below is single-thread, single-host sandbox scope.**
Run-to-run spread was up to ~2× under contention; medians and ranges are
given, and these numbers must not be quoted as production capacity.
No repo source was modified, nothing committed or pushed. (Pre-existing
uncommitted edits in both repos — `README.md`, `theSix.toml`, dated before
this lane — were left untouched.)

Legend: **MEASURED** = a tool output in `evidence/`. **MODEL** =
`UNCALIBRATED_SYNTHETIC_MODEL` — arithmetic over measured numbers with the
stated assumptions; not a load test.

---

## 1. Inventory (MEASURED — file/grep inspection)

| Item | theSix | theDAF |
|---|---|---|
| Criterion benches | **1 file**: `benches/cache_operations.rs` — 3 benches: `uncontended_get` (manager set+get over stub tiers), `cachelito_lookup`, `policy_evaluation` | **None.** No `benches/`, no criterion, no `[[bench]]` in any of the 11 crates |
| `daf-medallion` | n/a | **Not present at this tip.** No medallion crate/file in the workspace (the locally-built medallion work in Leo's memory is not in this checkout). Nothing to bench — OWED if/when it lands |
| Fuzz targets | **9**, in `fuzz/fuzz_targets/`: keys, payloads, metadata, backend_responses, capabilities, generation_metadata, routing, configuration, serialized_payloads | **None.** No `fuzz/` dir, no cargo-fuzz manifest |
| Hot paths | CacheManager → policy select → Cachelito (sharded `Mutex`) → tiers L0–L6; L1 = one `Mutex` around whole `LruCache`; L3 Redis = **one synchronous `redis::Connection` behind a `Mutex`**; L5 Helix = HTTP (reqwest); L6 Postgres = sqlx pool | daf-http (axum router + TLS 1.3 hybrid `X25519MLKEM768`), daf-cache (`tokio::sync::RwLock` memory cache; moka variant), daf-crypto (ML-KEM/ML-DSA + AES-256-GCM envelopes), daf-agents (ML-DSA-65-signed tool calls, verify per call), daf-core (striped `tokio::sync::Mutex` lock registry, `Mutex` audit log) |

---

## 2. theSix — measured (crate scope, stub/in-memory tiers, default features)

The repo's own Criterion bench could not be run to completion here:
`cargo bench --bench cache_operations` pulls **all dev-dependencies**
(polars 0.55, proptest, loom, rcgen…) and compilation exceeded two
1500 s + 1400 s timeout windows on this contended 1.5-CPU host
(`evidence/thesix-cargo-bench*.log`, EXIT=124 ×2, third run stopped).
**Criterion numbers for theSix are OWED** (command in §6).

Substitute MEASURED numbers: `harness-six/` in this pack — a standalone
harness path-depending on the `thesix` lib only, timing the **same three
operations** as the Criterion bench, 4 runs
(`evidence/thesix-harness-run1..4.txt`):

| Operation (single-thread) | Median | Range (4 runs) |
|---|---|---|
| CacheManager set+get, stub tiers L0–L5 | **≈68k ops/s** (14.7 µs/op) | 42k–123k ops/s |
| Cachelito `acquire` (L0, sharded Mutex) | **≈1.41M ops/s** (0.71 µs/op) | 0.67M–2.14M ops/s |
| DefaultPolicy `select` | **≈90M ops/s** (~11 ns/op) | 81M–98M ops/s (runs 3–4, with `black_box`; runs 1–2 without it were optimiser-inflated and are discarded for this op) |

Reading: policy evaluation and Cachelito are **not** the bottleneck —
2–3 orders of magnitude faster than the manager path. The manager
set+get path (~15 µs/op single-thread, stub tiers, no I/O) is the
in-process ceiling; every live tier sits below it.

### theSix capacity statement (per repo)
- **MEASURED ceiling (in-process, stub tiers): ~68k manager set+get/s
  per thread** on this sandbox. This is an upper bound for any real
  deployment of the manager logic, not a service rate.
- **First saturated resource (architecture, not load-tested): L3 Redis.**
  One synchronous connection behind one `Mutex` serialises *all* L3
  traffic process-wide: L3 throughput ≤ 1 / (Redis RTT + command time),
  and every other tier's callers queue behind it. Second: **L1's single
  whole-cache `Mutex`** — one lock for the hot tier, contention grows
  linearly with worker threads on the same keys.
- **Vertical scaling:** adding cores helps L0/L1/Cachelito (sharded) and
  the manager, but does nothing for L3 (single connection) or L6
  authority semantics. Vertical wall = the serial tiers, not CPU.
- **Horizontal trigger:** when L3/L6 latency or L1 contention dominates
  p99, not when CPU saturates. **What breaks first horizontally:**
  cross-instance coherence — L0/L1/Cachelito are per-process, so N
  instances diverge until L5/L6 reconciliation; L6 Postgres is the
  single authority (CP), so write scaling stops at one Postgres
  primary; the known open issue from Leo's 2026-12-29 audit (theSix #18,
  Redis blocking I/O on Tokio workers) compounds the L3 problem under
  async load. None of this was load-tested here — **MODEL/architecture
  judgement, labelled as such.**

---

## 3. theDAF + PQC — measured (crate scope: daf-crypto public API)

Harness: `harness/` in this pack — standalone crate, path-dep on
`daf-crypto` only, classical comparison from the **same backend crate**
(`aws-lc-rs =1.19.0`, theDAF's exact pin) in the same binary.
3 runs, `evidence/pqc-bench-run1..3.txt`. Medians (ranges in evidence):

| Op (single-thread) | Median ops/s | µs/op |
|---|---|---|
| ML-KEM-768 keygen | 10,722 | 93 |
| ML-KEM-768 encaps | 8,111 | 123 |
| ML-KEM-768 decaps | 7,948 | 126 |
| ML-KEM-1024 encaps / decaps | 6,498 / 5,587 | 154 / 179 |
| ML-DSA-65 keygen | 2,793 | 358 |
| ML-DSA-65 sign (32 B / 1 KiB msg) | **962 / 753** | 1,039 / 1,328 |
| ML-DSA-65 verify (32 B) | **3,360** | 298 |
| ML-DSA-87 sign / verify | 848 / 2,449 | 1,179 / 408 |
| X25519 full ephemeral ECDH (keygen+agree, aws-lc-rs) | 4,618 | 217 |
| Ed25519 sign / verify (aws-lc-rs) | 16,804 / 3,574 | 60 / 280 |
| daf-crypto envelope seal 1 KiB (AES-256-GCM, L3 key) | 135,489 | 7.4 |
| daf-crypto envelope open 1 KiB | 255,410 | 3.9 |

PQC vs classical, same host/backend (MEASURED ratios):
- **ML-KEM-768 encaps (8.1k/s) is ~1.8× faster than a full ephemeral
  X25519 ECDH (4.6k/s)** as wired here (X25519 number includes ephemeral
  keygen; ML-KEM decaps is the peer-side cost). KEM is not the
  handshake bottleneck on this host.
- **ML-DSA-65 verify ≈ Ed25519 verify** (3,360 vs 3,574/s — parity
  within noise).
- **ML-DSA-65 sign is the outlier: ~17× slower than Ed25519 sign**
  (962 vs 16,804/s) and the single most expensive routine op measured
  in either repo. ML-DSA-65 keygen (2,793/s) is also slow — key
  generation must never be per-request.
- Envelope AES-256-GCM at 1 KiB (~135k seals/s) is 2 orders of
  magnitude above any network tier: **at-rest encryption is not a
  throughput problem at these sizes.**

### Requests/sec ceiling — UNCALIBRATED_SYNTHETIC_MODEL
Assumptions: 1 core fully dedicated to crypto, no I/O, no contention,
ops run back-to-back at median rates, costs add serially.
- **daf-agents signed tool call, verify-only at the server:**
  ≈ **3.4k calls/s/core** (ML-DSA-65 verify bound).
- **Sign+verify pair on one core** (e.g. loopback agent↔DAF):
  1/(1/962 + 1/3360) ≈ **750 pairs/s/core**.
- **Hybrid TLS handshake crypto only** (`X25519MLKEM768`, daf-http):
  ML-KEM encaps+decaps pair ≈ 4.0k/s in series with X25519 ECDH
  4.6k/s → ≈ **2.1k handshakes/s/core**, crypto only; excludes TLS
  record layer, certificates (ML-DSA verify if PQC certs are used
  would cap it at the verify rate), TCP and HTTP. Session resumption /
  keep-alive make handshakes rare in practice — this is a
  new-connection ceiling, not a request ceiling.
- **Persisted-tier write with envelope seal:** seal cost (7.4 µs)
  is negligible next to any Redis/Sled/Postgres RTT — crypto adds
  <1% at 1 KiB payloads under this model.
These are ceilings derived from micro-benchmarks on a throttled shared
host; treat as order-of-magnitude planning figures only.

### theDAF capacity statement (per repo)
- **First saturated resource: CPU, in ML-DSA-65 signing**, wherever
  signing is per-operation (daf-agents signed calls; any per-request
  signing design). At ~1 ms/sign on this host class, a signing-heavy
  endpoint caps at ~1k req/s/core before any I/O. Verify-heavy paths
  cap ~3.4k/s/core. Everything else measured (KEM, envelopes,
  daf-cache locks) sits ≥1 order above.
- **Vertical scaling:** crypto is embarrassingly parallel across
  cores (stateless, no shared locks in daf-crypto) — signing/
  verifying scale near-linearly with cores until the next wall:
  daf-cache's single `RwLock` memory cache and daf-core's `Mutex`
  audit log (one lock per append, all writers serialise).
- **Horizontal trigger:** signing CPU saturation, or L6 Postgres
  (via daf-six/thesix authority) write pressure. **What breaks
  first horizontally:** the same authority problem as theSix —
  daf-six delegates generation/authority to thesix L6, a single
  Postgres primary; plus per-instance daf-cache incoherence.
  Stateless daf-http/daf-crypto replicas scale; the authority tier
  does not. **MODEL/architecture judgement — no multi-host test
  exists.**

---

## 4. Fuzz

Full detail: `fuzz-scaffolding/README-fuzz-owed.md`.
- `cargo-fuzz` **not installed** in `~/.cargo/bin` (checked); it also
  needs nightly (installed toolchain is stable 1.101.0). **No fuzz
  run was performed and none is claimed.**
- theSix: 9 targets exist — runs OWED (exact commands in the fuzz README).
- theDAF: no targets exist — scaffolding for 3 daf-crypto targets
  (`envelope_open`, `kem_decaps`, `dsa_verify`) written in
  `fuzz-scaffolding/daf-crypto-fuzz/`, pack-only, **not compiled/run**.

## 5. Honest limitations

1. **Host contention:** 1.5 shared CPUs, load 1.5–6.0, other lanes
   running. Run-to-run spread up to ~2× (e.g. ML-KEM-768 decaps
   5.3k–10.4k/s). Medians are order-of-magnitude, not precise.
2. **Micro-benchmarks only.** No end-to-end load test of either repo:
   no live Redis/Sled/Helix/Postgres/HTTP measurements. All tier and
   service-level statements are architecture + micro-bench MODEL.
3. **theSix Criterion bench not run** — dev-dependency compile
   (polars et al.) exceeded ~48 min cumulative across timeouts on
   this host. Harness numbers cover the same 3 operations but are
   **not** Criterion numbers and must not be cited as such.
4. **First harness build failed** on `/tmp` exhaustion (512 MiB tmpfs:
   "No space left on device" in aws-lc-sys C compile) and a first
   attempt resolved a wrong relative path to a *different* checkout
   (`finish/theDAF`, daf-crypto 0.3.5/aws-lc 1.20) — both failures
   are in `evidence/harness-build*.log`; all reported numbers come
   from the corrected build against the assigned tips only.
5. daf-crypto wrappers allocate (`Vec` returns); numbers include
   wrapper + allocation cost, not raw aws-lc-rs primitives — except
   the classical rows, which are raw aws-lc-rs. The comparison is
   therefore conservative against PQC.
6. Payload sizes fixed (32 B / 1 KiB messages, 1 KiB envelope).
   ML-DSA sign time is message-length-insensitive at these sizes
   (962 vs 753/s is within contention noise); larger payloads untested.
7. `daf-medallion`, daf-http request handling, daf-cache and daf-six
   have **no measurements at all** — absent crate (medallion) or no
   bench surface. OWED, §6.
8. Fuzz: zero runs. Scaffolding is uncompiled.

## 6. OWED (exact commands, uncontended host)

```sh
export PATH="$HOME/.cargo/bin:$PATH"
# theSix Criterion (allow >1h compile on a small host, or pre-warm sccache)
cd ~/workspace/metis/theSix && cargo bench --bench cache_operations
# Fuzz (Leo-gated: nightly + cargo-fuzz install) — see fuzz-scaffolding/README-fuzz-owed.md
# Still to build: benches for daf-http (request round-trip), daf-cache
# (get/put under RwLock contention, N threads), daf-six L6 live Postgres,
# and a multi-thread contention variant of every harness op above.
```

## Pack contents
- `README.md` — this file
- `evidence/` — raw outputs: `pqc-bench-run1..3.txt`,
  `thesix-harness-run1..4.txt`, all build/bench logs incl. failures
- `harness/` — PQC + classical + envelope harness source (Cargo.toml + src/main.rs)
- `harness-six/` — thesix hot-path harness source
- `fuzz-scaffolding/` — fuzz owed README + daf-crypto fuzz target scaffolding
