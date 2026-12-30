# HANDOVER.md — theDAF

## Project: Data Access Factory (DAF)

### Current State (2026-12-15, resilience-primitives wave — bucket/retry/breaker authority)

`feat/platform-w0-recovery` + this wave: the user directive — **leaky-bucket
token algorithms, exponential backoff + retries, and circuit breakers are
theDAF primitives** — landed as `crates/daf-resilience` (0.1.0, tokio-free
sync core, `#![forbid(unsafe_code)]`, policy-sized configs with no
`Default`, injected clocks), ONE authority per concept, and
daf-messaging's worker substrate was refactored to DELEGATE to it (single
authority; the worker's own tests are the byte-identity spec and pass
unchanged). Uniform workspace bump **0.3.3 → 0.3.4** (the established
`version.workspace = true` convention + the spec-sync machine check);
`[resilience]` (version 0.1.0) joined `theDAF.toml` with 19 strict gate
rows and a pytest machine-check class.

* `bucket::LeakyBucket` — the steady-rate authority: burst = capacity,
  integer-exact leak, `try_acquire`/`acquire_at(weight)`/`available()`,
  loud-typed `BucketError::BucketOverflow`; proptest invariants (allowance
  shape, monotone leak, exact fractions, free refusals).
* `retry::RetryPolicy` + `RetryClass` — bounded overflow-checked backoff,
  attempt budgets, consumer-supplied deadlines as hard stops
  (`DeadlineExceeded` beats the budget), seeded SplitMix64 jitter (opt-in,
  deterministic, ≤ +50%). The worker pool sizes a policy from its config
  and delegates the backoff NUMBER — proven byte-identical to the archived
  in-pool computation by a proptest against a verbatim reference.
* `breaker::CircuitBreaker` — the FULL ladder (closed → open cool-down →
  window → half-open ONE probe → loud recovery / loud fall-forward with a
  restarted window), timestamped loud events, single classification
  taxonomy feeding it; `BreakerLadder` is now a thin worker-named view
  (mapping + pool-time injection + policy parity belts). Loom model under
  every interleaving (`--features loom`, reserving loom's five-thread cap).
* **The fork probe (what `limiter.ts` actually needs):** rate-limiter-
  flexible 7.2.0's memory store is a FIXED-WINDOW counter (`points`/
  `duration`, full reset at expiry, `msBeforeNext` → `Retry-After` /
  `REQUESTS_EXCEEDED`) — NOT a leaky bucket. So the directus-rs rate-
  limiter port consumes the feature-gated `token_bucket::TokenBucket`
  (`--features token-bucket`), with the mapping + evidence pinned in
  `[resilience].directus_limiter_mapping` and
  `docs/daf-resilience-consumer-map.md`; the steady-leak `LeakyBucket`
  stays the default surface for everything else.
* Gates green: workspace check/clippy (default + all-features, `-D
  warnings`), fmt, `cargo test --workspace` (205 default-features tests;
  every pre-existing suite byte-identical; daf-resilience contributes 31
  default / 37 with the feature gates), both loom models, the token-bucket
  feature suite, the resilience soak (`DAF_RESILIENCE_SOAK=1`, seed-reproducible), `cargo
  deny check` + `cargo machete` clean, pytest 227 → **231** (the
  `[resilience]` machine check), POT zero-debt in the new crate modulo the
  known rule-1 attribute-line false positive. One debug-belt correction
  landed behavior-free: the inherited breaker assert (`count == threshold`)
  was provably wrong past a threshold-1 opening — now pins the true
  crossing invariant (no release-behavior change).
* Next-agent notes: publish order moved `daf-resilience` to the FRONT of
  `scripts/publish_crates_io.sh` (leaf-of-leaves; crates.io batching stays
  owner-deferred); the router's rung-ladder and agents' retry sizing
  should consume the same authorities (`docs/daf-resilience-consumer-map.md`
  has the lanes); no pushes were made by this subagent (the orchestrator
  pushes after the green report).

### Current State (2026-12-15, TLS/PQ fabric wave — TLS 1.3-only termination)

`feat/platform-w0-recovery` + this wave: `daf-http` gains **TLS 1.3-only
termination** and `daf-crypto` gains the **ML-DSA-65 certificate/identity
authority**, wired through the `daf-messaging` **fabric connector seam** — all
on the pinned **stable** post-quantum stack (`rustls =0.23.49` with
`prefer-post-quantum` + aws-lc-rs =1.20.0; **no dev pins** — rustls 0.24 is
still dev.3 and everything the profiles need ships on 0.23.49). Evidence:

* Edge profile: TLS 1.2 ClientHellos are rejected loudly
  (`tls12_client_hello_is_rejected_loudly` — the `tls12` cargo feature is not
  even compiled into the library build); hybrid `X25519MLKEM768` is negotiated
  FIRST (`internal_mtls_handshake_completes_and_negotiates_hybrid_first`);
  classical ECDSA public cert slot with a typed
  `EdgeSlotClassicalOnly` refusal for anything else (browsers cannot validate
  ML-DSA certs); ALPN placeholder `daf-http/1`; HSTS
  `max-age=63072000; includeSubDomains` (no preload), applied via
  `with_hsts(router)` and proven on the wire
  (`edge_termination_serves_the_axum_router_with_hsts_on_the_wire`).
* Internal profile: mTLS with **ML-DSA-65** from `daf_crypto::InternalCa`
  (`daf-crypto` keeps certificate material assembly; `daf-http` keeps transport
  wiring); client certificates REQUIRED — absence, foreign CA, same-DN
  impostor and wrong-suite are all typed loud failures; `verify_issued_by`
  pins suite/issuer/validity and verifies signatures over the **full TBS
  element**.
* Fabric seam: `daf-messaging` `FabricProfile` = `TransportIdentity` +
  `EnvelopeIdentity`; `SecureMessaging::fabric_profile` pairs them; daf-http's
  `MtlsConnector` implements `FabricConnector`. The canonical bytes
  (`kem_ct ‖ aead_ct ‖ key_id ‖ version`) and send/receive are **unchanged** —
  the pre-existing messaging round-trip/tamper tests pass byte-identically.
* Testing discipline: proptest battery over arbitrary valid identities
  (bundle round-trip byte-stability, rotation keeps the record), negative
  suites (tamper/wrong-suite/foreign-CA/expired/malformed/bad-PKCS8 — all
  typed, no panics), soak harness flag-gated (`DAF_TLS_SOAK=1`, bounded,
  default off), loom compile-gate decision documented (straight-line blocking
  connector; no scheduling surface to loom).
* Governance: `theDAF.toml [tls]` (pin table + semantics slots + 14 strict
  gate bindings) is machine-checked by the new
  `tests/unit/test_architecture_contract.py` (contract version sync, proof
  resolution, `fn` presence, pin-vs-manifest cross-check). FIPS posture
  recorded as an owned deferral in `[tls].fips_deferral` + CHANGELOG Notes
  (aws-lc FIPS module build needs Go+cmake; flip is a feature change).
* Gates green this wave: workspace check/clippy(fmt pending commit) + tests
  (Rust 137, pytest 225) + contract machine check; `cargo deny check` and
  `cargo machete` re-run at commit time (see git log for the exact battery).

Next agent notes: `cargo machete`/`cargo deny` binaries — if absent,
`cargo install cargo-deny cargo-machete` before CI parity; theSix stays
`=0.6.0` side-by-side (path `../theSix`); publishing cadence unchanged
(owner's decision, token-gated).

### Current State (2026-11-14, cache tiers — L4 battery)

The L4 rung's battery is landed (`tests/sled_cache_tests.rs`, stacked on the
L3 Postgres leg): the full `Cache` contract runs against real ephemeral sled
stores — set/get with the L4 origin marker, the pre-I/O `Vec<u8>` value
contract, LITERAL prefix deletes (`scan_prefix` never wildcards `%`/`_`,
matching the L3 tier's `ESCAPE '\'`), `shake`/`clear`, and the tier pin
(L4 strictly between L3 and L5). With the L3 battery from the stacked leg,
the tier ladder's honesty gap closed: postgres/redis/sled are real bodies
with rung batteries. The remaining ladder note is unchanged — the publish
cadence stays with the owner.

### Current State (2026-10-25, cache tiers)

`main` @ `3a80b96` + this branch: the `daf-cache` remote-tier blocker is
removed. The L3 Postgres tier is real (feature `postgres`: optional
`sqlx` 0.9; session/row storage `daf_cache_entries(key, value BYTEA)`; eager
`connect` + idempotent `ensure_schema`, `connect_lazy`, `with_pool`; full
`Cache` trait contract with literal-prefix deletes), replacing the
never-compiled stub (`postgres.rs` was undeclared in `lib.rs` and
trait-incomplete). The L3 battery (`tests/postgres_cache_tests.rs`) runs
server-free legs always and live legs on `DAF_CACHE_PG_URL` (recorded skip).
The L4 rung (`SledCache`) is real-in-tree; its battery lands in the stacked
L4 leg. No version band taken — the next release band + crates.io publish
remain the owner's cadence. Consumers adopting the tier ladder no longer
face compile-time stubs on the remote slots: `postgres` and `redis` are
alternative fillers of the L3 slot, `sled` holds L4.
### Current State (2026-10-25, supply-chain gate)

`main` @ `3a80b96` + this branch: the W-P2 supply-chain panel of the
production-readiness program landed — `deny.toml` (cargo-deny policy:
advisories v2 with the four-field ignore disposition, licenses v2, bans,
sources), the CI `supply-chain` job (`cargo deny check advisories bans
licenses sources`, `cargo machete`, `cargo audit`, wired into `build.needs`),
the `daf-messaging` manifest trim (four unused declared deps dropped; no
source change beyond that entry), and the gate's first-run findings fixed:
`lru` 0.12 → 0.18 (RUSTSEC-2026-0002 ≥0.16.3, RUSTSEC-2026-0253 binding at
≥0.18.2 — call sites signature-stable) and a tokio lock-update to 1.53.3
(RUSTSEC-2026-0386). Publish cadence stays with the owner, unchanged: the
next release band re-publishes `daf-*` under the moved requests.

### Current State (2026-10-25)

`main` @ `e41558f` = the #50 merge (seam-law audit + access-kit adoption —
content in `daf-core`'s generic module only). crates.io = all 9 `daf-*` at
**0.3.1** (published 2026-10-20, 11:40–11:42 UTC). This branch
(`chore/release-0.3.2`) prepares the **0.3.2 patch band**: no new public
surface (`typed_access_row` pre-existed on the published 0.3.1), no
signature or macro-grammar change, the `Default` bound relaxed; the 0.2
facade's deprecation posture is unchanged (still available, still annotated
deprecated — no removal in this band). All nine crates re-publish
band-wide per the workspace single-version model.

Publish recipe (the owner's tokened window; nothing on this lane publishes):

1. Verify the band: 9 lock rows + 16 intra-workspace reqs + 2 manifest rows
   (`Cargo.toml`, `theDAF.toml`) at 0.3.2.
2. Per crate, dry-run first: `cargo publish -p daf-core --dry-run` (and each
   of the nine), then the scripted order with the settled runner:
   `nohup bash scripts/publish_crates_io.sh <delay> > /tmp/crates-publish.log 2>&1 &`
   — order: `daf-core` → `daf-runtime` → `daf-repository` → `daf-algorithms`
   → `daf-cache` → `daf-messaging` → `daf-application` → `daf-http` →
   `daf-ffi`; skip-if-published idempotent; 429 backoff; 120 s settle
   between crates.
3. Registry verify: the API `max_stable_version` = 0.3.2 for all nine.

Downstream re-point (a downstream consumer pins the engines exact-band):
`daf-core "=0.3.1"` → `"=0.3.2"`; the `thesix =0.5.0` engine requirement
carries over unchanged (re-verified at the site); `themql-core` and the
`prv-*` rows untouched; no API migration — the generated access surface is
unchanged and the 0.2 facade remains available.

### Current State (2026-10-07)

**All 9 `daf-*` crates are live on crates.io at 0.2.0**, published from
`Metis-Avionics/theDAF` `main` @ `7ec1114` (metadata) on top of `369c0ec`
(#46: L0–L5 hierarchical cache integrated with the thesix retrofit).

Published order (leaf first): `daf-core` → `daf-runtime`, `daf-repository`,
`daf-algorithms` → `daf-cache` → `daf-messaging` → `daf-application` →
`daf-http` → `daf-ffi`. All show `max_version = 0.2.0` on the registry API
and carry `repository = https://github.com/Metis-Avionics/theDAF` (the
per-fork URL the 0.1.0 release advertised is gone from the manifests).

### What landed today (2026-10-07), all via PRs

| PR | Content | Disposition |
|---|---|---|
| #45 | thesix =0.4.0 Generation wrap, edition 2024, MSRV 1.99, theDAF.toml | MERGED (first merge ever to run green CI — see trigger fix below) |
| #44 | L0–L5 tiers + Moka prefix index + crates.io prep | MERGED (content integrated through #46) |
| #46 | #44 content integrated post-#45 + redis/sled compile fixes + parity-harness fix + PoT green | MERGED, all 7 checks green |
| #47 | 0.2.0 metadata (workspace single-sourced, version reqs) | MERGED, 8/9 green (graphify pre-existing) |
| #43 | dependabot httpx2 | MERGED (was inside #44's branch) |
| #30 | tier-aware cache + parity | CLOSED superseded by #24/#46 |

### The CI trigger bug (root cause of "never ran")

`.github/workflows/ci.yml` used `pull_requests:` (plural) — an invalid key,
so GitHub accepted the file but no PR event ever matched, and push runs
failed at 0s with "workflow file issue" on some days. Fixed directly on main
(`4e1abc7`, sanctioned direct push because a PR cannot validate its own
trigger). Every "pre-existing red" below was invisible before this fix.

### Known reds carried forward (NOT fixed here, maintainer rulings pending)

1. **graphify `directed_same_endpoint_collapsed_edges = 68 > threshold 30`**
   — measured identical on pre-#46 code and at `646c6eb+6`; the rise came in
   the red-team/PR24 chain, not from today's merges. Raising the threshold is
   a baseline raise and needs its own reviewed ruling; it is NOT raised here.
2. None. Everything else (lint, PoT py, PoT rust, rust-test, pytest,
   parity-differential, build) is green on `369c0ec` and `7ec1114`'s run.

### Findings worth carrying

- **Parity harness was state-divergent**: each test posted into a fresh
  python DAF but sent the python-issued rid to ONE shared rust proc whose
  repo never saw it (and rids are UUID vs ULID — never interchangeable).
  Fixed by mirrored per-runtime sequences; the rule is "the rid a side
  consumes must be a rid that side minted".
- **Rule-1 recursion found by a stack overflow, not by the static gate**:
  `as_u64()`'s "right-inverse" assert called `valid()`, which called
  `as_u64()` — mutual recursion under concurrent load. Rule 1 exists
  precisely for this; asserts must not recurse through constructors.
- **Tautological asserts are gate-gaming**: first attempts wrote
  `assert!(self.tier() == Tier::L2)`-style checks (including the
  self-recursive form). Replaced with ordering post-conditions that a Tier
  renumber would actually break.

### Next steps

1. TheThing side: vendor `daf-core` 0.2.0 from crates.io per living.toml's
   "ready to vendor" — this is the point of the 0.2.0 release.
2. Graphify threshold ruling (68 vs 30).
3. `scripts/publish_crates_io.sh`'s 0.1.0-era comments now describe the
   completed 0.1.0 release — update next touch.