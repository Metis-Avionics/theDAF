# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [1.0.0] - 2026-12-25

Major version bump by Leo's decision 2026-12-25: the intentional API breaks
accumulated on the finishing line are declared, not slipped out under a minor.
Workspace and every `daf-*` crate move to 1.0.0 together (previously workspace
0.3.4, daf-core/daf-crypto 0.3.5, daf-agents/daf-resilience 0.1.0); internal
dependency requirements updated to match. Nothing published by this change.

### Breaking
- `DataAccess` denies by default: no authorizer means refusal; unsigned cache
  requires a keyring. Explicit `allow_unauthenticated()` /
  `allow_unsigned_cache()` opt-ins replace the old permissive defaults.
- `DataAccessRouter` refuses an unauthenticated-admitting facade (anonymous
  network CRUD is no longer constructible through the router).
- `SignedSubject` gains expiry + nonce; authorizers refuse replayed
  credentials process-globally, and empty-tenant subjects are refused.
- `transport_identity` now takes the identity name it validates.
- `get_components` and `PolicyAccess::access` extraction removed.
- FFI handles are registry-bound: foreign/stale handles and unminted
  `(ptr, len)` pairs are refused instead of dereferenced/freed.
- Empty tenant/identity/resource/cache-key inputs are typed refusals where
  they previously succeeded or silently defaulted.
- `QueryResult.timestamp` / `MutationResult.timestamp` are `jiff::Timestamp`,
  not `chrono::DateTime<Utc>` (RFC 3339 wire format unchanged).
- Duplicate policy rows resolve strictest; generation-authority failures
  propagate instead of resetting; idempotency keys are namespaced by resource.

### Migration
- Add an authorizer (or the explicit opt-in, knowingly) at every `DataAccess`
  construction site; supply a keyring for cache use.
- Mint `SignedSubject`s with expiry + nonce; treat replay refusal as terminal.
- Pass the expected name to `transport_identity`; replace `get_components` /
  `PolicyAccess::access` call sites with the typed accessors.
- Swap `chrono::DateTime<Utc>` for `jiff::Timestamp` in result handling.

### Fixed
- **Fail-open sweep round two (2026-12-19 rerun).** Round-one fixes re-verified (292/0/0 default-features workspace scope at round-one head), then fix-interaction/opt-in-misuse hunt: `DataAccessRouter` refuses an unauthenticated-admitting facade (anonymous network CRUD); FFI handle registries hold `Arc`s (concurrent-free use-after-free race) and `daf_bytes_free` only drops minted `(ptr,len)` pairs; signed-subject replay registry is process-global (new authorizer instances no longer re-admit spent credentials); cache-key lane/option framing (algorithm `None` vs `Some("")`, anonymous vs `anonymous`, signed vs crafted legacy); unminted projection shape is a miss, not Null success; `transport_identity(common_name)` names the identity round-one validation required; sealed KEM ciphertext length must match suite; `get_components`/`PolicyAccess::access` extraction removed; empty tenant/identity/resource/cache-key typed refusals; idempotency keys namespaced by resource. 16 new named tests; workspace 308/0/0 default-features scope. API breaks: `transport_identity` takes a name, `get_components`/`PolicyAccess::access` removed, empty-tenant `SignedSubject` refused. Closures in `docs/fail-open-audit-2026-12-19.md` round-two section.
- **Fail-open sweep (2026-12-19).** `docs/fail-open-audit-2026-12-19.md` is the inventory. Headlines: `DataAccess` denies by default with no authorizer and refuses unsigned cache without a keyring (explicit `allow_unauthenticated()` / `allow_unsigned_cache()` opt-ins); `SignedSubject` gains expiry + nonce with authorizer single-use replay refusal and `query_signed` wired end-to-end; FFI foreign/stale handles refused by live-handle registries; sealed-record signer/metadata binding; CA-shape (basicConstraints/keyUsage) verification; duplicate policy rows resolve strictest; generation-authority failures propagate instead of resetting; Postgres table-identifier validation; HSTS-zero/ALPN/connector verification; zero-weight limiter and invalid-retry refusal. Remaining items are typed closures in the audit doc (no signed tool-call surface, no BetterAuth in this clone, existence oracle, FFI payload ABI).
- The supply-chain green-block heal, jiff leg (the RUSTSEC-2026-0543 cure): the workspace-direct chrono surface — grep-proven clock-only, exactly the ticket's scope — migrated to jiff 1.x and chrono is absent from `Cargo.lock` (`cargo tree -i chrono` empty). Crate pick, recorded for the review: jiff over time — it is the successor crate the advisory names and its successor-model is designed to carry the chrono-shaped surface; over the proven usage (clock generation + typed instants + serde, no parsing/formatting anywhere) `jiff::Timestamp` is the exact behavioral match for `chrono::DateTime<Utc>`: zone-independent by construction, serialized as RFC 3339 UTC by the `serde` feature, so UTC is explicit in the type; `Timestamp::now()` is the strict match for `Utc::now()` with no process-TZ environment lookup (`Zoned::now()` would resolve the local zone — an environment-dependent read where the former `Utc::now()` was deterministic). Per-call map: daf-core `QueryResult.timestamp`/`MutationResult.timestamp` (`chrono::DateTime<chrono::Utc>` -> `jiff::Timestamp`), the 4 `chrono::Utc::now()` constructions in tests/contract_tests.rs -> `jiff::Timestamp::now()`, daf-application's 7 `Utc::now()` result constructors (query/mutation flows, src/lib.rs) -> `Timestamp::now()`. Consumers (daf-http handlers, daf-ffi) touched nothing — the types flow through and the RFC 3339 wire format is unchanged (the differential-parity battery excludes the timestamp field by design; the contract tests re-ran green). `deny.toml` `[advisories].ignore` is now an empty list: the decision-of-record row for RUSTSEC-2026-0543 is deleted per its own law — the row MUST NOT outlive the cure it documented.
- **The publish timer's tail band: `daf-crypto` + `daf-core` re-banded 0.3.5.**  The 0.3.4 index rows of both crates pin `thesix =0.6.1` as *normal* rows —
  published 16:00–16:21 on 2026-12-15, before the workspace's thesix row healed
  to `=0.6.2` (97a9a79). Every tail crate publishing afterwards alongside that
  `=0.6.2` row carries an unresolvable dual pin: `daf-messaging` 0.3.4's
  manifest (dev `thesix =0.6.2`, normal `daf-crypto ^0.3.4` → index 0.3.4 →
  `thesix =0.6.1`) is the first casualty, journal-proven by the live
  metis-publish unit failing its tick on exactly that conflict
  (2026-12-16T00:00Z). daf-crypto 0.3.5 + daf-core 0.3.5 re-publish with
  `thesix =0.6.2` index rows; the queue (crypto → core → six → runtime →
  repository → algorithms → resilience → **messaging** → application → http →
  ffi → agents) self-heals in order. This is the same dual-pin disease the
  platform-pins wave killed in mitred — at the *index* level now: the
  registry's thesix lines agree with the workspace's (0.6.2), and the
  sibling-path workaround has no registry half left to contradict.
- **Thesix row goes full registry (`E1` manifest-level, the platform-native
  directive).** The band's workspace row dropped its last sibling path
  (`../theSix`) for `thesix = { version = "=0.6.2", default-features = false,
  features = ["pqc"] }` — the registry is the one source CI (no sibling in
  the runner workdir) and the index (the published manifests' =0.6.2 rows)
  agree on; CI workspace-load failed on exactly that path (rust-test/
  supply-chain runs 49686851477, "failed to read /theSix/Cargo.toml"). The
  2 E501 line-length wraps in the architecture-contract test ride the same
  commit (the ruff leg of CI caught them; the cargo-only local battery
  cannot).

### Added
- **Unhappy-path audit + gate wiring (2026-12-19).** `docs/unhappy-path-audit-2026-12-19.md` is the matrix; `theDAF.toml [unhappy]` contracts it. CI now EXECUTES the previously unexecuted batteries: `rust-test-all-features` (`cargo test --workspace --all-features --locked` — loom models + token bucket) and `soak` (all three `DAF_*_SOAK=1` storms), both in `build` needs. New named proving tests across HTTP router (previously zero route tests), FFI/CLI, crypto tamper matrix, messaging frames/config bounds, signed-subject matrix, agents registry, fib range, runtime, repository CAS, cache facade, plus bounded proptest fuzz at HTTP/codec/config/topic boundaries. Bugs fixed en route: debug_assert as the only guard on caller input (FFI runtime init, HTTP/application empty names, empty recipient key, unsigned frame, fib negatives), `daf-runtime` entry points panicking in debug (static never initialised), fib overflow/stack-overflow range, silent tool-name shadowing in release, over-cap job bodies sealing into undecodable envelopes, HTTP param routes registered in axum-0.8 `{resource_id}` syntax on axum 0.7 (query/put/delete unreachable, 404 for every real id), and breaker/runner debug_asserts on reachable states (stale success while Open cleaning the failure count, half-open probe falling forward below threshold, reserved claim executing during shutdown drain) exposed only when the all-features/soak lanes first executed, plus a self-recursive debug_assert in the resilience soak fault that stack-overflowed in debug. Closures recorded honestly: no signed-tool-call surface in daf-agents; `SignedSubject` has no expiry/nonce (replay is not freshness-checked); cargo-fuzz not adopted (nightly + out-of-gate battery), bounded proptest fuzz instead.
- **Docs wave: real cargo docs for the crates.io batch.** `missing_docs = "warn"`
  as a workspace lint with the sweep driven to **zero** across all 12 crates (lib
  + all targets + all features): every module opens with an inner doc comment and
  every pub item carries an honest `///` — the sealed job envelope's typed
  rejections, the worker pool's outcome/error enums field by field, the
  resilience primitives' policy errors, the FFI ABI surface, the generic macros.
  The rustdoc gate is contractual and strict: `RUSTDOCFLAGS="-D warnings" cargo
  doc --workspace --no-deps --all-features` passes (five broken intra-doc links
  it exposed are fixed; each pointed at a private item or a crate alias, and
  every fix states which). CI gains a `rustdoc` job running exactly that
  command; docs.rs posture committed pre-batch: `[package.metadata.docs.rs]
  all-features = true` on every crate. daf-crypto decision recorded: its
  `aws-lc-rs` dependency is unconditional, so `aws-lc-sys` must build on docs.rs
  for this crate either way. CORRECTION (verification pass, same day): aws-lc-sys
  0.48.0's prebuilt-NASM path is Windows-only (`use_prebuilt_nasm` gates on
  target_os == windows); on Linux the default build path is the CC builder with
  pregenerated bindings (the local build ran "Building with: CC", no NASM, no
  Go, bindgen not needed at build time) — which is precisely docs.rs's Linux
  builder posture, verified green locally. Feasibility evidence recorded at
  the daf-crypto manifest. The
  publish script records that docs quality does not block the batch timer and
  that a crate whose docs land after publication may be thin-patched (documented
  at its next version bump) since same-version republishing does not re-render.
- **Resilience primitives (`daf-resilience` 0.1.0) — ONE authority per concept.** The user directive held as a contract clause: **leaky-bucket tokens, exponential backoff + retries, and circuit breakers are theDAF primitives**, now one crate (`crates/daf-resilience`, tokio-free sync core, `#![forbid(unsafe_code)]`, policy-sized configs with NO `Default`, injected `clock::Clock` — `MonotonicClock` in production, `FrozenClock` for the deterministic synthetic timelines). `theDAF.toml [resilience]` binds it (26 slots, 19 strict gate rows); the consumer map is `docs/daf-resilience-consumer-map.md`.
  * **`bucket::LeakyBucket`** — burst = capacity, steady-state leak in integer-exact arithmetic (no float, no drift: the sub-token fraction rides an anchor), ops `try_acquire` (unit) / `acquire_at(weight)` (batch) / `available()`; proptest-pinned invariants: allowance never negative, never over capacity, monotone leak under a monotone clock, exact fractions under arbitrary intervals; `weight > capacity` is the loud-typed `BucketError::BucketOverflow`; zero policy forms are typed refusals (`BucketConfigError::Capacity`/`LeakRate`; unsigned fields make negatives unrepresentable).
  * **`retry::RetryPolicy` + `RetryClass`** — bounded, overflow-checked, saturating exponential backoff (`backoff_millis(attempt)`, the attempt is the 1-based consumed count; `EXPONENTIAL_FACTOR` = classic doubling); `decide()` → `Retry{delay} | Exhausted | DeadlineExceeded` — the consumer-supplied deadline (the NIS2/CER horizon lane) is a hard stop checked BEFORE the budget; failures classify `Transient | Terminal | DeadlineExceeded` so retries AND breakers key on ONE taxonomy; deterministic jitter via seeded SplitMix64 (the suite's only-randomness convention — golden vectors pinned, non-cryptographic by design, at most +50%, never shortens).
  * **`breaker::CircuitBreaker`** — Closed → Open → HalfOpen with the worker's exact ladder semantics: any transient failure opens the rung's probe window (a cool-down; the loud `Opened` fires at the threshold, or when a half-open probe falls forward), Open refuses until the window, HALF-OPEN grants EXACTLY ONE probe, probe success recovers LOUDLY (`Recovered`), probe failure falls back open with the window RESTARTED; every transition is a timestamped `BreakerEvent` on the injected clock; only RetryClass-transient failures feed it (payload faults never do, as a CONSEQUENCE of the class).
  * **`token_bucket::TokenBucket` (feature `token-bucket`)** — the fork-parity limiter: the probed directus rate limiter (rate-limiter-flexible 7.2.0 `RateLimiterMemory` + `MemoryStorage`) is a FIXED-WINDOW counter (`points`/`duration`; lazy window anchor at the first hit; FULL reset at expiry; rejected consumes still recorded), NOT a leaky bucket — the mapping (points → points, duration(s) → window_ms, `consume` → `try_acquire_weighted_at`, `remainingPoints` → `remaining`, `msBeforeNext` → `retry_after_ms`/`window_reset_ms` — one-to-one onto `Retry-After` / `HitRateLimitError` / `REQUESTS_EXCEEDED`) is pinned in `[resilience].directus_limiter_mapping` with the probe evidence; ONE owned deviation (a weight over `points` is the typed overflow, the fork record-and-rejects). The default surface stays the steady-leak `LeakyBucket`.
  * **Testing discipline:** proptest at every boundary (bucket storm invariants + exact fractions, backoff bounds/overflow under arbitrary policies, worker byte-identity, deadline hard stops, SplitMix64/jitter determinism), negative configs typed loud everywhere, the loom model of the breaker transition machine (feature `loom`: two racers for the one probe, racers inside the window, the full ladder — `cargo test -p daf-resilience --features loom loom_model`; loom's compile-time five-thread budget documented), the `DAF_RESILIENCE_SOAK=1` flag-gated bounded seed-reproducible storm (default off). Zero-debt POT modulo the known rule-1 false positive (the `#![forbid(unsafe_code)]` attribute line itself).
- **Worker substrate (`daf-messaging::worker`, 0.3.3).** The platform ruling held as a contract clause: **daf-messaging is the job substrate wherever the Directus Node app ran background workers** — `api/src/schedules` cron jobs → `schedule.<name>` lanes (metrics, oauth-cleanup, project, retention, telemetry, tus — the pinned map), `flows.ts` async operations → `flow.<operation>`, the mailer queue → `mail.send`, export/bulk → `export.<shard>` (fan-out = dispatch, fan-in = the per-shard acks + the generation hook). No new bespoke queues; later `directus-rs` waves consume this map exactly like every other daf-* seam. `theDAF.toml [workers]` binds it.
  * **Sealed at rest:** the queue stores `JobEnvelope` — a daf-crypto `SealedEntry` body (ML-KEM→AEAD) with the routing meta chained INTO the seal (`JobMeta::chain_bytes`, attempts-free; the attempt counter evolves through retries without breaking the tamper binding). Open only at claim, with the node keyring, typed rejections on any tamper (`UnknownIdentity` | `SealTampered` | `MetaChainMismatch` | `SealedMalformed`). Canonical envelope codec (fixed layout + FNV-1a-64 integrity trailer) for at-rest copies and drain residue.
  * **The Inbox/Outbox spec, verbatim:** at-least-once delivery, idempotent consume keyed `(producer, job_id)` — the `DedupeKey` derived from the meta (one authority), duplicate dispatches suppressed loudly, duplicate acks safe no-ops. `JobTopic` is a typed taxonomy with a fail-closed grammar and one reserved lane (`worker.dead-letter` — producers reach it typed, never dispatch it).
  * **Delivery ladder:** dispatch (validated, fabric-identity-bound, backpressured) → claim (bounded concurrency permits, breaker-gated, attempt-bumped, deadline-checked) → consume (`handle(&SealedJob, &WorkerCx)`, the ONLY route to the body) → ack → `GenerationHook` (the cross-layer glue: a completed job can bump theSix generations; a panicking hook cannot lose the ack). Typed failure → bounded exponential backoff retry → `worker.dead-letter` with the sealed payload preserved verbatim + loud `WorkerEvent`s. Per-worker circuit breaker (closed → open → half-open one probe → recovered, loudly; payload faults never feed the ladder). Graceful drain on shutdown: in-flight resolves, in-memory pending residue returns SEALED for durable re-dispatch (a fresh pool on the same node keys replays it).
  * **Async, object-safe `Worker`** (async-trait boxed futures) + a build-time registry gate (duplicate names/topics, reserved lanes, malformed names are `RegistryError`s — misconfiguration never parks silently). Policy-sized `WorkerPoolConfig` — no `Default`: concurrency, queue depth, backoff, breaker thresholds and retention budgets are operator decisions that `validate()` fails closed. The tokio `PoolRunner` is thin glue: bounded per-claim spawns, `job_timeout_millis` per attempt typed as `TimedOut`, graceful drain report.
  * **Testing discipline:** proptest at the envelope codec boundary (arbitrary payloads → seal → canonical bytes → open; ANY single-byte flip decodes as a typed rejection); the negative matrix (unknown identity, meta-chain tamper, AEAD tamper, duplicate delivery, dead-letter paths, fabric-identity parity); the loom model of the pool state machine (feature `loom`: `cargo test -p daf-messaging --features loom loom_model` — bounded concurrency permits, dedupe keys queued-or-in-flight, one resolution per claim, no invented breaker rungs, under every interleaving); `DAF_WORKERS_SOAK=1`-gated bounded worker storm (default off); the compile-visible tripwire — a `compile_fail` doctest on `WorkerPool::dispatch` proves unsealed dispatch does not type-check; the MCP-lane doctrine mirrored internally — a `Fabric(fabric profile)` pool binds every envelope's identity and never descends to a plaintext lane (the local lane is always the named decision, as loud as `PlaintextConnector`).
  * `Cargo.toml`: daf-messaging adds `async-trait` + pinned tokio (runner layer only, no default features) + `loom` (optional, feature-gated); `#![forbid(unsafe_code)]` crate-wide. The theSix side-by-side pin moved `=0.6.0`→`=0.6.1` (the sibling's generation/continuity release; the wrapper surface re-verified).
- **Version planning (workers wave).** The wave is purely additive → shipped at **0.3.3** (uniform workspace bump: every crate is `version.workspace = true` and the `[spec].version == [workspace.package].version` machine-check enforces the table). Breaking `0.4.0-pre` was considered and declined — nothing in the existing surface changed (the pre-existing messaging/TLS seam tests pass byte-identically).
- **Test matrix results (workers wave).** Rust: 137 → **+44 daf-messaging worker tests** green (topics 6, envelope 10 incl. 2 proptest properties, pool 14, transport 3, runner 3, loom model 1 under `--features loom`; pre-existing messaging tests byte-identical); doctests incl. the `compile_fail` tripwire green. Pytest: 225 → 227 (`TestWorkersClauses` joins the contract machine check). Soak evidence (`DAF_WORKERS_SOAK=1 cargo test -p daf-messaging --release`): 96-job storm, 4 permits, mixed ladder — every job accounted (completed + dead-lettered + pending-returned = 96), the drain leaves nothing in flight.
- **Pre-existing baseline (not this wave).** `scripts/power_of_ten_rust.py` already reports violations at HEAD before this wave (rule-5 density across older crates plus the checker's rule-1 text matcher flagging the `#![forbid(unsafe_code)]` attribute line itself — the same false-positive class present at HEAD, e.g. `daf-crypto/src/lib.rs:33`, `daf-six/src/lib.rs:21`: the matcher flags the word `unsafe`, not unsafe blocks). This wave ships the substrate at zero POT debt modulo that attribute-line false positive; flagged for the POT-owner wave.
- **`theSix` 0.6.0 upgraded side-by-side.** `thesix` `0.5.0`→`0.6.0`, dependency `=0.5.0`→side-by-side sibling `../theSix` (`path`, `pqc`; release pin `=0.6.0`); `theDAF.toml cache.generation.counter_pin` `=0.5.0`→`=0.6.0`.
- **TLS 1.3-only termination (`daf-http::tls`).** The edge and internal-fabric profiles on the pinned **stable** post-quantum stack: `rustls =0.23.49` (defaults off, re-selected `aws_lc_rs`+`std`+`logging`+`prefer-post-quantum` — no `tls12` feature in the library build), `aws-lc-rs =1.20.0`, `rustls-pki-types =1.16.0`, `rcgen =0.14.12`, `tokio-rustls =0.26.6` (dev-tests), `base64 =0.23.1` (exact pins per the crypto/framework rule; all stable — `rustls 0.24` remains `0.24.0-dev.3`, deliberately not taken: the hybrid `X25519MLKEM768` key exchange and `SignatureScheme::ML_DSA_65` (0x0905) ship on 0.23.49 with the aws-lc-rs backend).
  * `EdgeTlsProfile` — TLS 1.3-only server config (a TLS 1.2 ClientHello is rejected loudly — pinned `tls12_client_hello_is_rejected_loudly`), hybrid `X25519MLKEM768` pinned FIRST (missing hybrid is a typed `PqUnavailable`, never a silent classical downgrade), classical **ECDSA** public certificate slot (`EdgeSlotClassicalOnly` typed refusal for anything else — browsers cannot validate ML-DSA certs), `ALPN_PLACEHOLDER = "daf-http/1"`, HSTS-safe defaults (`max-age=63072000; includeSubDomains`, **no preload** — that list is an irreversible operator action). `with_hsts(router)` applies the header to an axum Router.
  * `InternalMtlsProfile` — internal fabric mTLS over **ML-DSA-65** identities issued by `daf_crypto::InternalCa`; **client certificates required** (foreign-CA, cert-less and wrong-suite clients fail loudly, pinned); trust anchors pinned to the internal CA root; client view for fabric connectors.
  * Real-socket proofs: edge termination serves the axum router with HSTS on the wire (`edge_termination_serves_the_axum_router_with_hsts_on_the_wire`, tokio+tokio-rustls+hyper dev plumbing); the fabric connector proves an mTLS channel reports `TransportKind::Mtls` with the negotiated `daf-http/1` ALPN.
  * Soak: `DAF_TLS_SOAK=1`-gated bounded handshake storm (default off); loom compile-gate decision documented (no scheduling-sensitive connector state machine exists).
- **Certificate/identity authority (`daf-crypto::identity`).** The self-managed `InternalCa`: self-signed ML-DSA-65 root (rcgen's `PKCS_ML_DSA_65` via the aws-lc backend — verified rcgen natively supports ML-DSA certificates), issuing server (`serverAuth`) / client (`clientAuth`) leaf identities with unix-second validity windows; loud refusals (empty name, zero validity, leaf outliving the root); `reissue` rotation hook (fresh key/serial, same record, prior generation stays valid to its own expiry — overlap rotation). `MlDsa65KeyPair` (PKCS8-owned, `Clone` is a codec copy, no secret in `Debug`), `MlDsa65Certificate` (DER newtype with shape + suite pin at the boundary), `IdentityMaterial` (leaf+chain+key), PEM bundle codec (`to_pem_bundle`/`from_pem_bundle`), `verify_issued_by` chain verification (suite pins both sides, issuer=subject, validity windows, ML-DSA-65 signature over the **full TBS element** — the message contract the TLS suite pins). Negative suite: tampered TBS/signature, foreign CA, same-DN impostor, wrong suite, expired/not-yet-valid, malformed DER, bad PKCS8 — all typed (`IdentityError`), no panics. Proptest battery over arbitrary valid identities (bundle round-trip byte-stability; rotation keeps the record with fresh material). Sync + `#![forbid(unsafe_code)]` held; dependency-minimal (every new declaration is used — machete enforces).
- **Fabric TLS connector seam (`daf-messaging::transport`).** `FabricProfile` combines the transport side (`TransportIdentity`: ML-DSA-65 leaf+chain) with the sealed-envelope side (`EnvelopeIdentity`: exactly the `key_id`+`version` fields at the tail of the canonical bytes); `FabricConnector` trait + the explicitly-named `PlaintextConnector` (reports `TransportKind::Plaintext` — nothing impersonates mTLS); `SecureMessaging::fabric_profile` pairs the keyring with a transport identity. **Send/receive and the `kem_ct ‖ aead_ct ‖ key_id ‖ version` canonical bytes are unchanged — the existing round-trip/tamper tests pass byte-identically.** daf-http's `MtlsConnector` implements the seam (profile-parity check: a foreign transport identity must never ride our channel — `ProfileMismatch`).
- **`theDAF.toml` `[tls]` — the machine-checked TLS contract.** Pin table (`[tls].rustls_pin`…) cross-checked against the workspace manifest by the new pytest gate; semantics slots (`tls13_only`, `hybrid_first`, `client_cert_required`, `aws_lc_rs_fips=false` + owned `fips_deferral` ledger slot, loom compile-gate decision, soak flag). Fourteen new `[[gates.binding]]` rows naming the real proof tests (TLS 1.2-rejected, hybrid-negotiation, internal-mTLS-handshake, tamper-rejection-over-fabric, ML-DSA-chain-verify, …) in the strict `file: name + name` form.
- **`tests/unit/test_architecture_contract.py` — the contract machine check.** Asserts `[spec].version == [workspace.package].version`; every gate `proof` names a real file; strict-form proofs name real `fn`s; the `[tls]` pin table matches `Cargo.toml` exactly; the TLS semantic slots are pinned loud. (The contract file claimed machine-checking since W0 — now it is.)

### Notes
- **Version planning (resilience wave, 0.3.4).** Uniform workspace bump **0.3.3 → 0.3.4** (the established convention: every sibling crate is `version.workspace = true` and the `[spec].version == [workspace.package].version` machine-check enforces the table — [crypto]/[daf_six]/[tls]/[workers] contract rows ride it); **daf-resilience ships at 0.1.0** (the leaf-crate precedent daf-agents set: a new crate's own versioning line). The wave is additive + delegation: daf-messaging's worker surface (`WorkerPool`, `Worker`, `WorkerEvent`, envelope/topic/failure shapes) is unchanged, the ladder's constructor now takes the pool's validated breaker bounds (`BreakerLadder::new(threshold, probe_millis)` — no external caller existed, grep-proven), and `BreakerLadder::default()` was retired with the policy-sized doctrine (no ambient breaker policy). crates.io batching remains owner-deferred; the publish-order annotation moved `daf-resilience` to the FRONT of `scripts/publish_crates_io.sh` (leaf-of-leaves; publishes before/alongside daf-crypto, every daf-* consumer follows).
- **The bucket-semantics decision vs the fork's rate limiter (the probe).** `TokenBucket` is ONLY feature-gated onto the surface because the probe demanded it: `rate-limiter-flexible@7.2.0`'s `RateLimiterMemory`/`MemoryStorage` is a fixed-window counter (points/duration; full reset at window expiry; `msBeforeNext` on rejection; still-recorded overshoot), so the directus-rs core rate-limiter port needs fixed-window semantics, NOT the steady leak — the mapping + evidence live in `[resilience].directus_limiter_mapping` and `docs/daf-resilience-consumer-map.md`. A leaky bucket CANNOT reproduce the fork's mid-window burst behavior; pretending otherwise would ship two drift-prone authorities.
- **A debug-belt correction the loom model surfaced (behavior unchanged).** The inherited breaker assert ("opening is only by threshold on the closed state": `count == threshold`) is provably wrong past a threshold-1 opening with repeat transient failures (reachable by two racing job failures) — the machine's debug belt now pins the true invariant (the loud open fires on the THRESHOLD CROSSING or a probe falling forward; `count >= threshold`); release behavior byte-identical (asserts are not behavior), no observable change anywhere.
- **Test matrix results (resilience wave).** Rust: workspace green, pre-existing suites byte-identical (the messaging worker battery = the parity spec: pool 14 incl. the breaker proofs, envelope 10 incl. 2 proptest, topics 6, runner 3 incl. the soak skip, transport 3, secure 8; loom models pass for BOTH crates under `--features loom`; daf-resilience +31 (default: lib 9, bucket 6, retry 9 incl. 6 proptest properties, breaker 6, soak 1 — +37 with `--features token-bucket,loom`: the loom model, the token-bucket unit pair, and the fork-parity 3), the byte-identity property against the ARCHIVED worker computation pins the delegation). Feature-gated gates: `cargo test -p daf-resilience --features loom`, `--features token-bucket`, `cargo test -p daf-messaging --features loom`. Pytest: 227 → **231** (the `[resilience]` machine check adds `TestResilienceClauses` ×2 + the re-pointed-powers check + the workspace-declaration check; 227 baseline unchanged). Soak evidence (`DAF_RESILIENCE_SOAK=1 cargo test -p daf-resilience --test soak --release`): 50k bounded ops, seed `0xDAF_5EED_0000`, four bucket policies + two breaker policies — every invariant held for the whole storm, both lanes exercised. POT: daf-resilience zero-debt modulo the rule-1 attribute-line false positive; daf-messaging unchanged (pre-existing `dispatch` rule-5 note and the rule-1 false positive remain the pre-existing baseline).
- **Stable-line decision (no dev pins).** Verified against crates.io on 2026-12-15: newest stable `rustls` = `0.23.49` (0.24 in flight at `0.24.0-dev.3`), `rustls-post-quantum` stable = `0.2.4` (not needed — its X25519MLKEM768 provider content ships in rustls 0.23.30+ via `prefer-post-quantum` + aws-lc-rs; the crate would only add a duplicate provider), `aws-lc-rs` = `1.20.0`, `rustls-pki-types` = `1.16.0`, `rcgen` = `0.14.12`, `ml-dsa` stays `=0.1.2` (theSix's pin — untouched). **Deviation ledger: none taken** — `dev_pin_taken = false` in `[tls]`.
- **FIPS posture (owned, deferred).** `aws-lc-rs`'s `fips` feature exists on the pinned version but a FIPS module build (`aws-lc-fips-sys`) pulls a BoringSSL FIPS module build requiring Go+cmake — a heavy, separately-verified build on shared machines. The current profile is non-FIPS with the same PQ hybrid; the flip is a feature change, not a code change, and lives in `[tls].fips_deferral` until a FIPS wave takes it.
- **Test matrix results (this wave).** Rust: 104 → **137** green (daf-crypto +3 lib PEM codec +13 identity incl. 2 proptest properties; daf-http +12 TLS; daf-messaging +5 seam — pre-existing messaging tests byte-identical). Pytest: 219 → **225** (the contract machine check adds 6). Handshake matrix evidence: TLS 1.2-only client → server-side `peer is incompatible: Tls12NotOfferedOrEnabled`; mTLS client/server on ML-DSA-65 → complete, ALPN `daf-http/1`, negotiated kx `X25519MLKEM768`, TLS13 cipher `TLS13_AES_256_GCM_SHA384`.

- **ML-KEM (FIPS-203) / ML-DSA (FIPS-204) post-quantum support, native in `thesix::crypto`.** RustCrypto `ml-kem` + `ml-dsa`, `pqc` default-on; `MlKem512/768/1024`, `MlDsa44/65/87`; default `MlKem1024` + `MlDsa87`; pure ML-DSA (no HashML-DSA); `SharedSecret(32B)->KDF(HKDF-SHA256)->AEAD(AES-256-GCM)`; `Keyring`; `key_id` + `version`; `SignedEntry`; `SealedEntry`; `PqcError`; `zeroize`; no secret `Debug`; no panic; `forbid(unsafe)`. `thesix::crypto::Cryptographic`; `ContentDigest::signed`; `theSix.toml` `cia.integrity`/`cia.confidentiality` + `[pqc]`.
- **`thesix` invalidation additions.** `CacheManager::bump_generation`; `CacheManager::invalidate_resource`; `thesix::ByteValue` for `SignedEntry`/`SealedEntry` (serde round-trip).
- **`daf_core::DafCacheValue`.** `Generation` | `Signed(thesix::crypto::SignedEntry)` | `Sealed(thesix::crypto::SealedEntry)`; `Clone+Hash`; no `Arc<dyn Any>` for native `thesix::CacheManager`. `DafCache` alias `thesix::CacheManager<String,DafCacheValue,thesix::StrictPolicy>`. `daf_core::Generation` now `Hash`.
- **`daf_core::native_cache`.** Native `thesix::CacheManager<String, DafCacheValue, thesix::StrictPolicy>` ladder (L0..L5 + memory pool); `cache_context` (authenticated service identity, stable tenant framing); `DafCacheExt` (`daf_get`/`daf_set`/`daf_remove`/`daf_invalidate`/`daf_bump_generation`/`daf_generation`). `DafCacheValue::Plain(Vec<u8>)` is the unsigned non-sensitive projection used only when no keyring is configured.
- **`daf-application` native cache.** `DataAccess`/`DataAccessFactory` now hold `Arc<DafCache>` (no `Arc<dyn Cache>`). `_daf_gen` is `DafCacheValue::Generation` or ML-DSA `Signed` when a keyring is configured; `_build_cache_value` signs projections; `_decode_cache_value` verifies before deserialization/serving and rejects unsigned `Plain` values as a miss when a keyring is set (fail-closed against cache injection); `_invalidate_caches` uses `bump_generation` + `invalidate` (no `delete_prefix`/`shake`/`clear`).
- **`daf-ffi` PQC C ABI.** `daf_keyring_generate`/`daf_keyring_free`/`daf_keyring_key_id`; `daf_ml_dsa_sign`/`daf_ml_dsa_verify`/`daf_ml_dsa_verifying_key`; `daf_ml_kem_seal_self`/`daf_ml_kem_open_self`/`daf_ml_kem_encapsulation_key`; `daf_bytes_free`; no panic across FFI.
- **`theSix.toml` machine check.** `contract_version_and_pqc_match_the_crate` asserts the contract version matches `CARGO_PKG_VERSION` and pins the PQC invariants (`required`, `default_on`, `MlKem1024`, `MlDsa87`, pure ML-DSA, KDF-before-AEAD, `forbid(unsafe)`).
- **`deny.toml`.** Documented four-field disposition for `RUSTSEC-2026-0543` (`chrono` unmaintained, timestamps only, migrate in 0.4); `cargo deny check advisories` green.
- **`daf-messaging`.** stub `Messaging` -> `SecureMessaging`; ML-KEM key establishment + ML-DSA sign/verify; sealed payloads; `MessagingError`. `thesix::crypto`. (W-P5.) Round-trip + tamper-rejection integration tests.
- **FIPS parameter conformance.** `thesix` asserts the normative FIPS-203 ML-KEM (ek/ct) and FIPS-204 ML-DSA (vk/sig) byte lengths for every suite, so a silent suite/default drift fails even without the unpublished ACVP KAT files.
- **`daf-ffi`.** `DafErrorCode::Crypto`; `pub use thesix::crypto`; PQC re-export; `catch_panic`; no panic across FFI. `daf-parity` re-pointed.
- `theDAF.toml` `[thesix]`, `[pqc]`, `[daf_cache]`.

### Removed
- **`daf-cache` crate retired.** `crates/daf-cache` removed; workspace member removed; `daf-application`/`daf-ffi` `daf-cache` dep removed; `daf-cache` `MokaCache`/`PostgresCache`/`RedisCache`/`SledCache`/`HierarchicalCache`/trie/DFS/BFS/A* removed. `daf_core::Cache`/`CacheEntry`/`Tier`/`MemoryCache` retired; there is no `delete_prefix`/`shake`/`clear` surface — invalidation is generation-based.

### Notes
- **Completed in this revision.** `daf_core::Cache`/`CacheEntry`/`Tier`/`MemoryCache` retired; `daf-application` re-pointed to `Arc<DafCache>`; PQC `Signed`/`Sealed` cache wiring; ML-DSA-signed `_daf_gen`; generation-based invalidation; signed `Subject` + `StaticPolicyAuthorizer`/`SignedPolicyAuthorizer`; `daf-ffi` `daf_ml_kem_*`/`daf_ml_dsa_*` C-ABI; `theSix.toml` machine check; `cargo deny check advisories`.
- **Still external/blocked.** Publishing `thesix=0.6.0` to crates.io (credentials/registry) — the workspace resolves the sibling at `path = "../theSix"`, so a fresh CI checkout must provide that sibling until the published `=0.6.0` lands; NIST FIPS-203/204 known-answer vectors (not shipped by the RustCrypto crates; the normative parameter-size conformance test is in place); a live Postgres integration test (no database); `cargo audit`/`cargo machete` binaries (not installed in this environment); the full `tests/contract` gate (the published `thesix` strips the `testkit::coverage` module it needs — the lib-level `contract_machine_check` covers the PQC/version invariants); and a `thesix` `IntegrityCheck::Cryptographic` enum variant (the trait is sealed by a blanket `Hash` impl; the `Cryptographic` marker + `ContentDigest::signed` are the non-breaking surface).

### Added
- `docs/daf-utilization-flag.md` + `docs/daf-utilization-flag.json` — the 0.3
  utilization flag: an AST-grade structural-resolution pass (use-path symbol
  sets, body-verified references with string literals blanked, macro-keyed use
  sites, one-hop barrel crediting) over the `daf-*` / `themql-*` / `prv-*`
  engine surface against a downstream consumer's resolved tree. Per-engine
  utilization (`daf-core` 19.5%, `themql-core` 17.2%, `prv-filter` 27.3%,
  `prv-optimizer` 24.3%, `prv-evaluation` 20.0%; the transport/runtime/FFI/
  messaging legs 0%), the unused-capability groups (types/traits/macros/
  adapters/policy), and the sanitized value cases. No source change.
- `docs/proposals/daf-production-readiness.md` — the production-readiness
  program (design-first): the per-crate gap audit across 8 axes
  (tenancy/resilience/persistence/observability/config/hot-path
  latency/assertion gates/supply-chain), the 0.2-facade retirement arc
  (0.3.x deprecated-in-place → 0.4.0 feature-gated → 0.5.0 removed), the
  six-wave plan, and the "what only a downstream integration test proves"
  row.
- `docs/daf-graphql-seam-design.md` — the GraphQL-seam annex: the
  `crates/daf-graphql` adapter member (the transport-blind law preserved),
  the typed-schema thesis (the declaration macros author the field and its
  wired types — one line per resource), the SDL/DDL agreement artifacts,
  the generation-driven subscription design, and the eval-surface fit.
  No source/manifest/lock change.

### Changed

- Supply-chain hygiene: `daf-messaging`'s manifest no longer declares its four
  unused dependencies (`daf-core`, `daf-algorithms`, `async-trait`, `tokio` —
  the 2-line shell references none of them, which is exactly what
  `cargo machete` now proves in CI). The crate's role disposition (the
  generation-watch subscription home or retirement) is W-P5/W-P6 and re-adds
  only what that wave requires. No API or lock-graph change.
- The supply-chain green-block heal, graphify legs, test contract: `tests/unit/test_graphify.py` pinned the strict non-empty `source_file` contract the CI graphify job disproved (`test_source_file_must_be_non_empty_string` failed on main run 49669042796 the moment the validator matched real output). Replaced with the measured reality as regression tests: `test_symbol_node_empty_source_file_is_accepted` (empty string = the symbol-node marker), `test_source_file_must_be_string_type` (a non-string source_file remains corruption), and `test_symbol_node_without_source_file_key_and_real_node_alongside` (the snapshot's coexistence shape). Unit run 21/21 green.
- The supply-chain green-block heal, graphify leg (the last blocker): the CI `graphify` job has failed since its first live run (Nov 14 run 43654154100 — masked ever since because the job sits behind `build` ← `supply-chain`, which stayed red until the advisory heal). Root cause: `graphify_affected.py`'s schema validator demanded a non-empty `source_file` on every node, but graphify's real extract emits symbol nodes (types, traits, macros) with `source_file: ""` — 394/1811 measured fresh, 392/1809 in the committed snapshot. Contract corrected to the tool's actual output: `source_file`, when present, must be a string (the empty string is the symbol-node marker; a wrong type is corruption), with the exact-equality path matching and the `_canonical_node_id` fallback warning keeping tracing honest. CI flow reproduced locally end-to-end (`graphify_report.py` extract/diagnose/cap/tree/callflow + `graphify_affected.py --base origin/main`), both green.
- The supply-chain green-block heal, url leg: lock bump 2.5.8 -> 2.5.9 clears cargo-audit's remaining vulnerability — RUSTSEC-2026-0592 (stack overflow in Url::origin() on nested blob: URLs, denial-of-service, patched >=2.5.9; servo/rust-url#1186: origin() now takes the inner URL's origin only for http/https/file schemes, opaque otherwise). Discovered in the CI cargo-audit step after the deny leg cleared — cargo-audit is a second, independently-syncing RustSec scanner the deny advisory gate does not cover; triage by deny alone must not be treated as authoritative. form_urlencoded 1.2.2 -> 1.2.3 rode along as url 2.5.9's dep-graph refresh; `cargo deny check` all four legs green and `cargo audit` (v0.23.0, fresh DB clone) exits 0 locally.
- The supply-chain green-block heal, serde_json leg: lock bump 1.0.151 -> 1.0.157 clears all three advisories the gate proved — RUSTSEC-2026-0649 (RawValue-from-Map skips JSON validation, patched >=1.0.157), RUSTSEC-2026-0650 (untrusted-input stack overflow via "$serde_json::private::RawValue", patched >=1.0.157) and RUSTSEC-2026-0659 (bool map-key non-UTF-8 error message, patched >=1.0.156; 1.0.157 clears it). Lock-only, semver-compatible inside the "1" request; `cargo deny check` all four legs green.
- The chrono unmaintained decision (RUSTSEC-2026-0543): `cargo deny` advisories carried the "chrono is unmaintained" error — an unbounded maintenance-status advisory (ALL versions affected, no patch text exists), so a bump cannot clear it. Decision-of-record recorded in `deny.toml` `[advisories].ignore` with the four-field disposition (why | not-exploitable | path | reassess): unmaintained-not-vulnerable (no vulnerable code path named); theDAF's chrono surface is clock generation only (Utc::now() + typed DateTime<Utc> fields in daf-core/daf-application, no untrusted-input parsing); the jiff/time migration is the ticketed cure — re-review at its landing or the 2027-03 quarterly supply-chain review, and the row MUST be deleted when chrono leaves the lock.

### Added
- The machete cure, full inventory: the 11 unused dependency declarations left in the brought-up tree dropped across daf-cache (serde, serde_json), daf-application (daf-algorithms, lru), daf-http (async-trait, tokio, serde, serde_json, thiserror), daf-ffi (async-trait, libc, thiserror) and daf-repository (serde_json, thiserror) — zero source/test references (grep + macro-name-proofed), lock pruned by the resolver; scoped checks for the five crates + deny all four legs green.
- The machete cure: thiserror left unused in the brought-up daf-cache/daf-application manifests (zero source references, grep-proven) — the two workspace lines dropped, the lock pruned by the resolver; scoped -p daf-cache / -p daf-application checks green; deny advisories/bans/licenses/sources green.
- The supply-chain gate lock cure: the brought-up lock re-resolved to the non-yanked graph (rand 0.10.2 -> 0.10.3, chacha20 0.10.1 (yanked) -> 0.10.2, ulid 3.0.0 verified latest; the merge hashbrown/foldhash artifacts repaired to the crate-manifest truth). The advisories verdict green with lru 0.18.5 + tokio 1.53.3 carried through the merge.

- Supply-chain gate (W-P2 of `docs/proposals/daf-production-readiness.md`):
  `deny.toml` (cargo-deny advisories/bans/licenses/sources over the committed
  `Cargo.lock`, with the four-field advisory-disposition policy:
  `why | not-exploitable | path | reassess`) and the CI `supply-chain` job
  (`cargo deny check`, `cargo machete`, `cargo audit`), wired into
  `build.needs`.

- Advisory fixes the gate's first run proved (three pre-existing RustSec
  advisories on `main`'s lock, all real, none of them introduced here):
  `lru` 0.12.5 → 0.18.x (RUSTSEC-2026-0002 fixed ≥0.16.3; RUSTSEC-2026-0253
  has the binding bar ≥0.18.2 — the workspace req moves "0.12" → "0.18" and
  the three call sites in `daf-cache` compile unchanged:
  `new(NonZeroUsize)`/`unbounded()` signature-stable across the bump), and a
  tokio lock-update 1.53.1 → 1.53.3 (RUSTSEC-2026-0386, `AsyncFd`
  I/O-safety — semver-compatible within the `"1"` request, lock-only).
  Ignoring any of the three was rejected: each has a patch, and the gate's
  own disposition law reserves `ignore` for advisories without one.
- The `daf-cache` L4 battery: `tests/sled_cache_tests.rs` runs the full
  `Cache` trait contract against real ephemeral sled stores (`temporary(true)`
  — every test owns its pages, no external service): set/get roundtrip with
  the L4 origin marker, get-miss, overwrite-last-write-wins, the pre-I/O
  `Vec<u8>` value contract, delete-exact and absent-delete-is-ok, LITERAL
  prefix deletes (sled's `scan_prefix` never treats `%`/`_` as wildcards —
  the same contract the L3 Postgres tier upholds with `ESCAPE '\'`),
  `shake` counting-and-emptying, `clear`, and the tier pin (L4 orders
  strictly between L3 and L5). Authored 2026-10-25 with the L3 leg; lands
  2026-11-14 as the stacked recovery leg. No source or manifest change (the
  L4 rung body was already real-in-tree per the utilization-flag erratum).

## [Unreleased]

### Added
- **`daf-crypto` 0.3.2 — the ML-KEM/ML-DSA sealed-envelope authority.** The single crypto surface: `DafKeyring` (generate/`key_id`/sign/verify/keys/`seal_self`/`open_self`/`seal_to` recipient-ek), the canonical-bytes contract `kem_ct ‖ aead_ct ‖ key_id ‖ version` (big-endian), sign/verify over canonical bytes (`sign_sealed`/`verify_sealed`), the portable `SealedEntry` JSON codec, and the `sign_entry`/`verify_entry` routing daf-core and daf-application consume. `daf-ffi` keeps only C-ABI status-code marshalling (`pub use daf_crypto::DafKeyring`; `daf_ffi::crypto` unchanged); `c_abi_ml_dsa_and_ml_kem_round_trip` is unchanged and green. Wire behavior byte-identical (the moved logic is the same code).
- **`daf-six` 0.3.2 — the thesix-facing cache façade.** Re-export only (daf-core keeps its 0.3.x definitions): `Generation`, `DafCache`, `DafCacheValue`, `cache_context`, `native_cache`, `DafCacheExt`, `MokaCache`, `CacheError` + `From<thesix::CacheError>`. The plan-of-record name mitred consumes.
- **`daf-agents` 0.1.0 — the agentic skeleton on rig.** `rig-core =0.48.0-rc.2` (default features off), daf-core/daf-application beneath it. `Tool::call(&input, &ToolAccess, &Subject)` with a compile-enforced data-access-only invariant (`ToolAccess` wraps `AccessSource::Generic` JSON-boundary rows or `AccessSource::Application` `DataAccess::query/post/put/delete` by identity; no keyring/storage/transport surface exists for a tool); `AgentBuilder`/`Agent` keyed on `Tool::name`; unwired source fails closed through an empty `DomainDataAccess`; `NoopTool`; the rig bridge (`RigTool` + `RigToolName`, `ToolContext` ignored so no host capability crosses).
- **`theDAF.toml` `[crypto]`, `[daf_six]`, `[agents]`.** Machine-checked keys with gate bindings to the new-crate tests.

## [0.3.2] - 2026-10-25

### Changed

- Seam composition law: the declaration macros adopt the hand-written access adapters at birth — `daf_query!`/`daf_mutation!` build their access rows by wrapping `QueryAccess`/`MutationAccess` instead of re-authoring the JSON boundary (route refusal, replay ordering, output encoding), and `daf_row!` delegates to `typed_access_row`. One author per pattern; the generated access surface is unchanged — no new public symbols, no signature or macro-grammar change (patch-band release).
- Access hygiene: dropped the dead `duplicate` shadow loop in `DomainDataAccess::new` (its construction-time duplicate check was running the comparison twice and kept an unused flag), the unused `std::any::Any` import and its trailing no-op const, and restored the garbled 0.3.1 pool-ordering comment.
- Release band: workspace `0.3.1` → `0.3.2` (manifests, `theDAF.toml`, lockfile, intra-workspace version reqs). The content delta lives in `daf-core`'s generic module; the other eight crates are same-content band carriers and re-publish in the `scripts/publish_crates_io.sh` dependency order.

## [0.3.1] - 2026-10-20

### Changed

- query/mutation domain functions receive `Option<&P>` so tenant scoping owns its own B-281 pool gate; DAF still never imports a storage/transport crate.
- `0.3.1` keeps the tenant-before-pool ordering domain-owned: domain functions receive `Option<&P>` and decide the B-281 denial after scope rules. The published contract now matches the migration pin behavior.

## [0.3.0] - 2026-10-20

### Added

- `daf-core::generic`: `Subject`, `QueryDomain`/`MutationDomain`, object-safe
  `QueryAccess`/`MutationAccess`, `DomainDataAccess`, static policy tables and
  declaration macros.
- Compatibility bridge: `subject_from_legacy_user` moves the legacy 0.2 user
  identity into a tenant-scoped typed subject.

### Changed

- `UserId`, the old `Algorithm` and the old `Authorizer` are deprecated; the
  0.2 JSON/FFI facade remains available, while the generic contract is the 0.3
  surface.

### Deprecated

- The 0.2 JSON/FFI-facing `UserId`, `Algorithm`, and `Authorizer` contracts.

## [0.2.2] - 2026-08-17

### Added

- `scripts/power_of_ten_rust.py` — NASA/JPL Power of Ten Rust checker with CI integration
- `debug_assert!` instrumentation across all Rust functions in 8 crates (Power of Ten Rule 5)
- `power-of-ten-rust-ratchet-debt.txt` — ratchet debt tracking file

### Changed

- `put` function in `daf-application` refactored: extracted `_build_put_merger` helper (63→45 lines)
- All 8 Rust library crates suppress `clippy::assertions_on_constants` warnings for intentional `debug_assert!` instrumentation
- `.gitignore` now excludes `node_modules/`, `package.json`, `package-lock.json`, and KiloCode artifacts

### Fixed

- Rule 4 violation: `put` exceeded 60-line limit; resolved via helper extraction
- Rule 5 compliance: `_build_put_merger` now includes `debug_assert!` for assertion density
- Clippy warnings: redundant closures in `daf-ffi`, non-canonical `partial_cmp` in trie, unused variables/imports
- Commit history: removed `node_modules/`, `package.json`, `package-lock.json` from git tracking
- Rule 5 assertion remediation: replaced all broken `debug_assert!(true, ...)` placeholders with meaningful invariants across `daf-core`, `daf-cache`, `daf-application`, and `daf-ffi`; eliminated all `assertions_on_constants` clippy warnings

## [0.2.2] - 2026-08-16

### Added

- Global `LockRegistry` in `daf-core` with 16-shard striped locking and `OnceLock` singleton
- `LockGuard` RAII guard for scoped lock acquisition
- `tokio` dependency to `daf-core/Cargo.toml`
- `debug_assert!` instrumentation across all Rust functions (Power of Ten Rule 5)
- `Default` impl for `LockRegistry`

### Changed

- `daf-application` uses global `LockRegistry` instead of per-`DataAccess` generation locks
- `_current_generation`, `_advance_generation`, `_superedge_invalidate` operate on `Generation` enum directly
- `HierarchicalCache::get` promotes L2/L3/L4 hits into L1, preserving originating `CacheEntry.tier`
- `HierarchicalCache::delete`, `delete_prefix`, `clear` propagate tier errors with `?`
- `HierarchicalCache::shake` sums tier counts authoritatively (L2-L4 errors propagate)
- `MokaCache::delete_prefix` and `shake` always call `invalidate_all()`; return `Err(CacheError::new(...))` for non-empty prefixes
- `daf-cache/src/lib.rs` feature-gates `pub mod redis;` and `pub mod postgres;`
- `daf-ffi/src/lib.rs` uses `thread_local!` error state; validates null pointers and UTF-8 on all entrypoints
- `daf-ffi/src/lib.rs` tracks live `DataAccess` handles via `LIVE_HANDLES: OnceLock<Mutex<HashSet<usize>>>`; `daf_data_access_free` returns `c_int`
- `_execute_cache_miss` serializes `Generation` as symmetric JSON mapping: `Missing` → `Null`, `Valid(n)` → `Number(n)`
- `query()` deserializes cached `"generation"` back to `Generation` enum for direct comparison
- `.github/workflows/ci.yml` adds `parity` to `build.needs`
- `.github/workflows/ci.yml` adds `power-of-ten-rust` job
- All 8 Rust library crates suppress `clippy::assertions_on_constants` warnings for intentional `debug_assert!` instrumentation

### Fixed

- `_superedge_invalidate` silently ignored `delete_prefix` and `shake` errors via `let _ =`; now propagates with `?`
- `HierarchicalCache::shake` silently swallowed L2-L4 errors; all tiers now authoritative
- `test_concurrent_mutations_generation_monotonic` assertion corrected to `gen >= 1` (CAS serialization limits advance to 1)
- `MokaCache::shake` returns accurate entry count for empty-prefix invalidation via `entry_count()` snapshot before `invalidate_all()`
- Generation assertions in integration tests downcast `daf_core::Generation` and call `.as_u64()`
- `daf_data_access_free` returns `InvalidArgument` on null pointer or double-free instead of undefined behavior
- 4 redundant closures in `daf-ffi/src/lib.rs` (`|s| UserId::new(s)` → `UserId::new`)
- `thread_local!` initializer in `daf-ffi` converted to `const { ... }`
- Unused `repo` variable in `hierarchical_delete_prefix_propagates_moka_error` test
- Unused `MokaCache` import in `traversal_tests.rs`
- Non-canonical `partial_cmp` allow attribute placement in `daf-cache/src/trie.rs`
- Indexed loop variable warning in trie `_delete_prefix_impl`

## [0.2.1] - 2026-08-16

### Added

- Tier-aware cache hierarchy: `Tier` enum (`L1`–`L4`), `CacheEntry` struct with `value` and `tier` fields
- `Cache::get` returns `Option<CacheEntry>` instead of `Option<Arc<dyn Any>>`
- `MokaCache` L2 backend wrapping `moka::future::Cache` with `Tier::L2`
- `RedisCache` L3 stub (feature-gated behind `redis` Cargo feature)
- `PostgresCache` L4 stub (feature-gated behind `postgres` Cargo feature)
- `HierarchicalCache` with L1→L2→L3→L4 miss propagation; `set` writes to L1 only
- `DataAccessFactory` in `daf-application` with `new()` and `create()` methods
- `MemoryRepository::values_equal` uses `PartialEq` directly when `T: PartialEq`, JSON fallback otherwise
- Python parity tests: `tests/unit/test_rust_parity.py` with 20 tests (contract round-trip, trie traversal, Fibonacci parity, generation advancement, cache invalidation)
- Rust contract tests: `AlgorithmStats` serde round-trip, `Generation::Missing`/`Valid` round-trip, `QueryInfo` empty defaults
- Rust traversal tests: `CacheEntry` round-trip with `Tier::L1`, `delete_prefix` integration, `shake` count
- Rust fibonacci tests: `Arc<i64>` input, multi-execute stats tests
- Rust integration tests: factory creation, post-then-query, concurrent queries, generation missing init, hierarchical cache
- `daf-application/tests/factory_tests.rs` with 2 tests
- CI jobs: `rust-lint`, `rust-test`, `daf-core-contract`, `parity`

### Changed

- `MemoryCache` wraps stored values in `CacheEntry { value, tier: Tier::L1 }`
- `DataAccess` unwraps `CacheEntry.value` for generation and cache operations
- `daf-cache/Cargo.toml` adds optional `moka`, `redis`, `postgres` dependencies
- `daf-core/src/lib.rs` adds `Tier`, `CacheEntry` types
- `.github/workflows/ci.yml` `build` job depends on new Rust jobs

### Security

- `PartialEq` fast path in `MemoryRepository` preserves existing CAS semantics; JSON fallback maintains compatibility for non-`PartialEq` types
- `HierarchicalCache` miss propagation does not bypass authorization; `DataAccess` handles auth independently per tier

## [Unreleased]

### Added

### Removed

### Notes

### Added

- crates.io publishing metadata (`description`, `repository`, `keywords`) for all 9 workspace crates (0.1.0-era, re-homed here from the retired top-level Unreleased section)
- `scripts/publish_crates_io.sh` — ordered, rate-limit-aware crates.io publisher (dependency order, 429 backoff with server-provided retry time, index-propagation settling, idempotent skip of already-published crates)
- `daf-core v0.1.0` published to crates.io; remaining 8 crates scheduled via `scripts/publish_crates_io.sh`
- theDAF-LLVM Rust workspace with 9 crates (`daf-core`, `daf-application`, `daf-cache`, `daf-repository`, `daf-algorithms`, `daf-runtime`, `daf-messaging`, `daf-http`, `daf-ffi`) implementing the same data-access semantics as the Python reference
- `Generation` enum (`Missing` / `Valid(u64)`) preventing sentinel-`0` conflation from Python
- C-compatible FFI boundary (`daf-ffi`) with opaque pointers and `i32` error codes for reverse compatibility
- 23 Rust integration tests covering authorization, cache isolation, generation monotonicity, prefix invalidation, filter semantics, and conflict behavior
- `MemoryCache` terminal-only prefix trie translated from Python with O(prefix_length + K) prefix ops
- `MemoryRepository` CAS semantics (`try_update` / `try_delete`) using `Arc` clone isolation
- `FibonacciDP` algorithm with typed `AlgorithmStats`
- `DataAccessRouter` Axum adapter with 403/404/500 error translation
- `trie_delete_prefix` off-by-one fix and ancestor cleanup regression coverage
- `_handle_cache_hit` downcast fix (serde_json::Value + .as_object()) preventing auth bypass on cache hit
- `_superedge_invalidate` double-delete fix preventing generation-key panic
- `DenyAllAuthorizer` test fixture for explicit deny-all scenarios
- Concurrent mutation generation monotonicity test (per-resource lock serialization)
- Authorization prevents mutation side effects test (denied mutations do not advance generation)
- Query after successful POST roundtrip test
- Query filters return matching data / Null on mismatch test
- `test_trie_collect_matches_bruteforce_prefix` reference-model test
- `test_canonical_node_id_*` and `test_changed_files_raises_on_missing_base` in `tests/unit/test_graphify.py`
- `test_main_exits_one_on_missing_base`, `test_graphify_schema_validation_*`
- `test_astar_collect_regression_mismatching_prefix` — A* depth-tracking regression test
- `test_astar_collect_property_based_random` — property-based A* LCP test (200 random instances)
- `test_memory_cache_lru_eviction_prefix_sharing`, `test_memory_cache_lru_eviction_near_duplicate`
- `test_memory_cache_set_after_prefix_delete` — set after prefix deletion under bounded LRU
- `test_canonical_node_id_returns_lexicographically_first_when_no_exact_match` — deterministic canonical ID
- `test_graphify_schema_validation_*` — type, non-empty, uniqueness, non-dict entry validation
- `test_changed_files_raises_on_git_diff_failure` — git diff failure normalized to RuntimeError
- `test_non_dict_root_raises` — verifies `RuntimeError` when graph JSON root is not a dict
- `ResourceMemo(max_size=N)` bounded with `OrderedDict`-based LRU eviction on insertion

### Changed

- Intra-workspace path dependencies now pin `version = "0.1.0"` alongside `path` (required by `cargo publish`) — 0.1.0-era, re-homed here
- `DataAccess._resource_namespace` computes SHA-256 inline (no `_namespace_cache` dict)
- `MemoryCache._trie_delete` tracks insertion path and prunes empty branches bottom-up
- `MemoryCache._trie_insert` and `_trie_delete` include root node in key tracking
- `delete_prefix()` and `shake()` use `_trie_delete_prefix` instead of looping `_trie_delete`
- `graphify_affected.py` canonical node-ID lookup queries `graph.json` before falling back to `file_to_node_id()`
- `graphify_affected.py` validates base SHA availability via `git rev-parse --verify` before diffing
- `MemoryCache._TrieNode` stores only terminal `key`; intermediate nodes carry only `children`
- `MemoryCache._trie_collect` uses `_dfs_collect` DFS over terminal keys
- `MemoryCache._trie_delete_prefix` returns collected keys; callers remove from `_cache`/`_lru` directly
- `MemoryCache` complexity updated to O(prefix_length + subtree_nodes) for prefix operations
- `MemoryCache` added `_bfs_collect` and `_astar_collect` traversal helpers for prefix-key enumeration
- `graphify_affected.py` `changed_files()` raises `RuntimeError` on missing base instead of returning `[]`
- `graphify_affected.py` `main()` validates graph JSON schema before processing
- `httpx>=0.27` upgraded to `httpx2>=0.27` in both dependency sections
- `graphify_affected.py` `_canonical_node_id` sorts matching nodes by `id` for deterministic selection
- `graphify_affected.py` `_validate_graph_schema` validates node types, non-empty strings, and uniqueness
- `graphify_affected.py` `changed_files()` wraps `git diff` in try/except and raises `RuntimeError` on failure
- CI graphify job uses `fetch-depth: 0` checkout and single `graphify_report.py` invocation

### Removed

- `DataAccess._namespace_cache` (unbounded dict eliminated as P1 memory-growth risk)
- `TestDataAccessNamespaceCache` (2 tests; cached-namespace behavior no longer exists)
- Duplicate silent `graphify diagnose multigraph` invocation from `scripts/graphify_report.py`

### Fixed

- Empty-prefix semantic regression in `MemoryCache` prefix trie: `shake("")` and `delete_prefix("")` now operate on entire cache (P0)
- Trie never pruned empty branches after key deletion, causing unbounded structural memory growth (P1)
- Unbounded `_namespace_cache` dict in `DataAccess` grows without limit (P1)
- Duplicate `graphify diagnose multigraph` invocation in `graphify_report.py` masks first-call failures (P2)
- `graphify_affected.py` `affected()` swallows subprocess failures, printing "No impacted test files detected" on error (P2)
- `graphify_affected.py` `file_to_node_id()` hand-rolls node-ID mapping; canonical lookup now queries graph JSON (P2)
- `graphify_affected.py` `--base` handling assumes base SHA exists locally; now validates before diffing (P2)
- Barrel test `test_daf_is_strict_subset_of_core` renamed to `test_daf_is_subset_of_core` to match `issubset()` assertion (P2)
- `_canonical_node_id()` returns hand-rolled ID even when graph has matching node with different ID (P1)
- `changed_files()` returns `[]` on missing base SHA, causing silent "No Python files changed" exit 0 (P1)
- `graphify_affected.py` `main()` does not validate graph JSON schema; malformed output causes misleading "no impacted tests" (P2)
- `MemoryCache.__init__()` accepts negative `max_size` without complaint (P2)
- `_trie_collect()` does not match brute-force prefix scan for all key sets (P2)
- `_astar_collect()` does not reset match score on mismatch, causing post-mismatch child characters to incorrectly extend the LCP (P1)
- `_canonical_node_id()` returns non-deterministic node ID when multiple graph nodes share `source_file` and none matches hand-rolled ID (P2)
- `graphify_affected.py` `changed_files()` wraps only `git rev-parse` in try/except; `git diff` failure raises raw `CalledProcessError` (P2)

### Added

- `GenerationKeyError(CacheError)` raised when `_daf_gen:<namespace>` key is absent
- `test_generation_eviction_forces_cache_miss` — bounded LRU eviction of generation metadata forces cache miss
- `test_malformed_graph_schema_returns_none` — `_canonical_node_id` returns `None` on malformed graph JSON
- `TreeCollector._bfs` uses `collections.deque` + `popleft()` for O(1) queue operations
- `_bfs_collect` and `_astar_collect` docstrings note "**Experimental** — no production consumer yet."
- `graphify_affected.py` module docstring documents `.py`-only scope and CI full-suite guarantee
- `_validate_graph_schema` validates that the JSON root is a `dict` before structural checks
- `test_non_dict_root_raises` — verifies `RuntimeError` on non-dict graph JSON root

### Changed

- `_current_generation` raises `GenerationKeyError` instead of silently returning 0 for missing generation keys
- `_execute_query` catches `GenerationKeyError` → delegates to `_execute_cache_miss`
- `_execute_cache_miss` catches `GenerationKeyError` → treats as gen=0 and writes generation key
- `_advance_generation` raises `GenerationKeyError` when generation key is present but not `int`
- `_superedge_invalidate` raises `GenerationKeyError` when generation key is present but not `int`
- `DataAccess` concurrency docstring replaced with formal cache-correctness invariant
- `_canonical_node_id` calls `_validate_graph_schema` after `json.loads`; returns `None` on validation failure
- `test_missing_nodes_key` updated: fail-closed behavior returns `None` instead of warning + fallback
- `ResourceMemo` accepts `max_size: int = 0` with `OrderedDict`-based LRU eviction on insertion
- `DataAccess` configures `_generation_locks_memo` with `max_size=256` for bounded lock striping
- `_validate_graph_schema` validates that the JSON root is a `dict` before structural checks

### Fixed

- Unbounded `_generation_locks: dict` replaced with fixed-size `ResourceMemo` lock striping (N=16)
- Bounded LRU eviction of `_daf_gen:*` could serve stale data; missing generation now forces cache miss
- `_canonical_node_id` fell back to hand-rolled ID on malformed graph; now fail-closed returns `None`
- `graphify_affected.py` scope implied "changed files" without `.py`-only filter; docstring now explicit
- `ResourceMemo` was unbounded despite PR docs claiming bounded lock striping; now bounded with `max_size=256`
- `graphify_affected.py` accepted non-dict JSON roots (arrays, strings, numbers); now validates root type
- `_advance_generation` and `_superedge_invalidate` silently defaulted malformed generation keys to 0; now raise `GenerationKeyError`
- `ResourceMemo` was unbounded despite PR docs claiming bounded lock striping; now bounded with `max_size=256`
- `graphify_affected.py` accepted non-dict JSON roots (arrays, strings, numbers); now validates root type
- `_advance_generation` and `_superedge_invalidate` silently defaulted malformed generation keys to 0; now raise `GenerationKeyError`

### Security

- Generation metadata shares cache namespace with query entries; eviction forces correct cache miss rather than serving stale data
- Fail-closed canonicalization prevents malformed graph JSON from producing plausible but unverified node IDs

### Security

- Removed unbounded in-process cache of `resource_id → sha256` mappings (memory-growth / potential DoS vector)
- Subprocess failures in CI tooling now propagate as errors instead of being silently ignored
- LRU eviction bounds memory for `MemoryCache` in production deployments
- Prefix-based subtree detachment is now O(prefix_length + K) instead of O(N × key_length)
- Terminal-only trie eliminates O(N × L) redundant key-string references across trie nodes
- `MemoryCache` BFS and A* traversal helpers enable ordered and best-first prefix-key enumeration
- Missing base SHA no longer produces false-green CI (green from invalid baseline)
- Malformed graphify JSON now fails fast instead of producing misleading "no impacted tests" output
- Negative `max_size` rejected explicitly; invalid configuration cannot create unbounded cache silently
- `httpx2` replaces `httpx` as the test HTTP client (starlette deprecation fix)

### Added

- `test_memoize.py` — 10 direct tests for `Memo` (6) and `ResourceMemo` (4)
- `test_recursion.py` — 8 direct tests for `TreeCollector` (5) and `walk_tree` (3)
- `test_no_barrel_defines_own_public` — asserts no barrel `__init__.py` defines its own `_public`

### Changed

- `daf/utils/__init__.py` barrel pattern added: imports `_public` from `daf._barrel`
- `FibonacciDP._compute_fib` uses `Memo` for explicit memoization with iteration and hit tracking
- `MemoryCache._dfs_collect` delegates to `TreeCollector` with `strategy="dfs"`
- `DataAccess._generation_locks` replaced with `ResourceMemo` for bounded lazy-init lock striping

### Removed

- Broken `astar` strategy from `TreeCollector`; `_astar` method and `heapq` import deleted
- Unused `memoize` decorator and `PureMemo`/`_make_key` from `daf/utils/_memoize.py`
- Unused `heapq` import from `daf/cache/_trie.py`

### Fixed

- `TreeCollector` type args: `Iterable[Any]` and `deque[Any]` added in `_recursion.py`
- `memo.get(n)` return annotated with `# type: ignore[no-any-return]` in `dynamic_programming.py`
- `ResourceMemo.get()` `no-any-return` returns annotated with `# type: ignore[no-any-return]`
- `_memoize.py` docstring rewritten to list only `Memo` and `ResourceMemo`

## [0.2.0] - 2026-08-14

### Added

- GitHub Actions CI workflow (`.github/workflows/ci.yml`)
- GitHub Actions PyPI publish workflow (`.github/workflows/publish.yml`)
- Package renamed to `thedaf` for PyPI distribution
- `twine` verification step in publish script
- `Authorizer` protocol for pluggable access control
- `AuthorizationError` exception for denied access
- Optional `authorizer` parameter on `DataAccess` and `DataAccessFactory`
- Optional `user` parameter on `DataAccess.query`, `post`, `put`, `delete`
- FastAPI adapter closure-based ownership authorizer
- HTTP 403 translation for authorization failures
- HTTP 404 translation for missing resources in adapter
- `tests/integration/test_authorization.py` for IDOR prevention scenarios
- `TestAuthorization` class in `tests/integration/test_fastapi_adapter.py`
- `TestAuthorizerProtocol` class in `tests/unit/test_components.py`
- `pydantic.mypy` plugin configuration for mypy strict compliance
- `py.typed` marker for PEP 561 typed package distribution
- `tests/integration/test_security_invariants.py` for security and cache interaction tests
- Structured logging (`logging.getLogger(__name__)`) to `DataAccess`, `DataAccessRouter`, `MemoryRepository`, and `MemoryCache`
- `DataAccess.get_components()` public method to decouple adapter from private state
- Cache-aware canonical key generation including `filters`, `algorithm`, and `user_id`
- In-memory filter application in `_apply_filters`
- Per-resource cache invalidation in `post()`, `put()`, and `delete()`
- Input validation guards for `resource_id`, `data`, and `resource_type`
- `resource_type` preservation in `MutationResult.data` for POST operations
- GET query parameter support for `filters` (JSON) and `algorithm` in FastAPI adapter
- `Repository.try_update` and `Repository.try_delete` CAS primitives
- `MemoryRepository.try_update` and `try_delete` with coarse lock and identity comparison
- SHA-256 canonical JSON cache keys to prevent delimiter-collision attacks
- Re-authorization on cache hit before returning cached data
- POST authorizer receives proposed creation `data` for pre-persistence policy checks
- Fail-closed authorization: non-dict resource data is denied access
- `conflict` error_type for CAS failures in PUT and DELETE
- Core operations raise typed exceptions instead of returning error envelopes
- Cache keys include `resource_id` prefix for scoped invalidation
- `MemoryRepository.get()` and `MemoryCache.get()` return deep copies for all value types
- `MemoryRepository.save()` and `create()` store deep copies (no caller reference retention)
- `MemoryCache.set()` stores deep copies (no caller reference retention)
- `DeprecationWarning` for `str(user)` fallback when user lacks `.id` attribute
- `Repository` and `Cache` protocols document ownership/value-isolation contract
- `Authorizer` protocol documents `user.id` stability requirement
- FastAPI adapter `_handle_daf_error` helper for consolidated error translation
- Cache entries store `{"raw": ..., "transformed": ...}` to preserve raw data for re-authorization
- `MemoryCache.shake(prefix) -> int` removes all keys under a prefix and returns removal count
- `Cache` protocol exposes `shake()` for proactive stale-branch pruning
- `DataAccess._superedge_invalidate()` atomically collapses query keys, generation key, and generation advancement under per-resource lock
- `put()` and `delete()` replace two-step `delete_prefix + _advance_generation` with single `_superedge_invalidate()` call
- `MemoryCache._delete_prefix_impl()` factors key-scan logic shared by `delete_prefix` and `shake`
- `graphifyy>=0.9.42` runtime dependency for graph extraction and multigraph diagnostics
- GitHub Actions `graphify` CI job running `graphify extract` and `graphify diagnose multigraph --json`
- `graphify-out/` and `graph.json` in `.gitignore`
- `_public(*names)` helper added to all 7 barrel `__init__.py` files for mechanical consistency
- `tests/unit/test_barrels.py` with subset and import-invariant assertions
- `DataAccess._namespace_cache` for cached SHA-256 namespace hashing
- `MemoryCache._TrieNode` prefix trie for O(prefix_len) prefix collection
- `scripts/graphify_report.py` automates graphify extract → diagnose → tree → callflow pipeline
- `scripts/graphify_affected.py` maps changed files to impacted test files using graphify `affected`
- CI graphify job uploads `diagnose.json`, `GRAPH_TREE.html`, and `theDAF-callflow.html` as artifacts

### Changed

- `DataAccessRouter` now requires `get_current_user` at construction time; raises `ValueError` if missing
- `DataAccess.query()` now validates `resource_id` before executing
- `_apply_filters` returns `{}` when filters are present but data is not a dict
- `_cache_key` raises `ValidationError` for non-JSON-serializable filters instead of crashing
- FastAPI adapter authorizer skips existence check to prevent resource enumeration side-channel attacks
- FastAPI PUT endpoint constructs new `PutInfo` instance instead of mutating validated model in-place
- `MutationResult.data` now includes `resource_type` for POST operations
- Cache invalidation uses prefix-based deletion (`delete_prefix`) instead of tracked key map
- PUT and DELETE perform single repository read for auth and mutation (atomic auth+read)
- Cache keys now use `query:{resource_id}:{digest}` format for scoped invalidation
- QUERY performs single repository read on cache miss (auth after read, not before)
- FastAPI adapter maps `AuthorizationError`→403 and `NotFoundError`→404 in all route handlers
- Core `DataAccess` methods raise exceptions for auth/not-found instead of returning error envelopes
- `MemoryRepository.try_update`/`try_delete` use equality comparison for dict values to preserve CAS with deep copies
- `_execute_query` authorizer receives raw repository data on both cache-miss and cache-hit paths
- `post()` no-op `delete_prefix` removed (no prior query cache entries exist for a new resource)
- FastAPI adapter error translation consolidated into single `_handle_daf_error` method
- `MemoryRepository.try_update()` returns an independent deep copy of the updated value
- `MemoryRepository` and `MemoryCache` document deepcopy-able value constraint
- `Repository` and `Cache` protocols document deepcopy-able value constraint
- `Algorithm` protocol documents immutability contract (execute() must not mutate input)
- `DataAccess` module docstring documents write-through-DAF consistency boundary
- `DataAccess.__init__` docstring documents existence-disclosure behavior (404 vs 403)
- README Authorization Boundary documents existence-disclosure and masking layer option
- README Architecture section documents write-through-DAF consistency boundary
- Cache entries extend to `{"raw": ..., "transformed": ..., "generation": N}` for temporal invalidation
- Per-resource generation counters scoped in shared cache via reserved `_daf_gen:{namespace}` keys
- `_generation_lock` helper with lazy per-resource `asyncio.Lock` creation for generation advancement serialization
- Controlled-concurrency tests for stale query interleaving and concurrent mutation generation monotonicity
- Cache key format uses `query:{sha256(resource_id)}:{digest}` to prevent delimiter-collision attacks
- Invalidation prefixes use hashed namespace so `a:b` and `a:b:c` are structurally isolated
- `_execute_cache_miss` deepcopies repository data before algorithm execution to prevent auth-snapshot poisoning
- `post()` advances per-resource generation for newly created resources
- `Cache` protocol now requires `shake()` method (breaking interface change; acceptable pre-1.0)
- Mutation invalidation uses atomic `_superedge_invalidate` instead of two-step `delete_prefix + _advance_generation`
- `_advance_generation` read-modify-write moved inside `_superedge_invalidate` under per-resource lock to prevent lost increments when generation key is absent
- 6 new tests: `shake` unit tests (4) and `_superedge_invalidate` integration tests (2); 127 tests total
- All 7 barrel `__init__.py` files use `_public` helper instead of raw `__all__ = [...]`
- `daf/__init__.py` documents design intent: curated public subset of `daf.core`
- `_resource_namespace` caches SHA-256 hashes for repeated calls
- `MemoryCache` uses prefix trie for O(prefix_len) prefix collection
- 9 new tests: 5 trie tests, 2 namespace-cache tests, 2 barrel-consistency tests; 136 tests total

### Fixed

- Core operations return typed exceptions instead of error envelopes (R1)
- QUERY performs two reads on cache miss; cache hits miss data-aware auth (R2)
- Cache invalidation does not cover all derived projections (R3)
- Cache key format is opaque SHA-256 hash without resource_id scope (R3)
- `_cache_key_map` is local to each DataAccess instance, breaking shared caches (R3)
- `MemoryRepository.get()` and `MemoryCache.get()` return mutable direct references (R4)
- `_user_id()` falls back to `str(user)` with no stability or uniqueness guarantee (R5)
- POST authorization policy is implicit; authorizer receives no data for creation decisions (R6)
- Resource enumeration via authorizer existence check (R1)
- GET endpoint hardcoded `filters=None, algorithm=None` (R2)
- `_apply_filters` returning non-dict data when filters present (R3)
- `_cache_key` crash on non-JSON-serializable filters (R4)
- Missing input validation on query/post/put/delete (R5)
- `post()` dropping `resource_type` from result (R6)
- `DataAccessRouter` reaching into `DataAccess` private state (R7)
- PUT endpoint mutating validated Pydantic model (R8)
- No structured logging in core components (R9)
- POST ownership bypass due to `None` resource_id short-circuit (R11)
- TOCTOU race between authorization and mutation in PUT/DELETE (R12)
- Cache-key collision via delimiter injection (R13)
- Stale authorization grants on cache hits (R14)
- Query pre-authorization without data causes redundant repository reads (R15)
- Cache hit re-authorization without data on cache misses (R16)
- Non-dict mutable values (list, set, custom objects) escape deep-copy isolation (R17)
- `save()`/`create()` retain caller object references in MemoryRepository (R17)
- `set()` retains caller object reference in MemoryCache (R17)
- Authorizer receives transformed/post-algorithm data on cache hit instead of raw repository data (R18)
- No-op `delete_prefix` in `post()` after creating new resource (R19)
- FastAPI route handlers duplicate error translation logic (R20)
- `try_update()` returns direct reference to new value, allowing caller mutation of stored state (R21)
- Existence-disclosure behavior (403 vs 404) undocumented as intentional security model (R22)
- Direct repository writes bypass DAF cache invalidation (R23)
- Stale cache resurrection after mutation via concurrent query repopulation race (R24)
- Deepcopy-able value constraint undocumented for Repository/Cache/Memory implementations (R25)
- Algorithm immutability contract undocumented; in-place mutation can corrupt raw auth data (R26)
- Generation counter local to DataAccess instance; stale cache resurrection across instances sharing cache (R19b)
- Cache invalidation prefix collides when resource_id contains `:` delimiter (R3b)
- Algorithm input and raw_data share reference; in-place mutation poisons authorization snapshot (R21b)
- Global generation counter advances on any mutation, invalidating unrelated resource caches (R19c)
- `_advance_generation` read-modify-write is non-atomic; concurrent mutations can lose increments (R22)
- Query/mutation interleaving untested; stale query can repopulate cache after mutation (R23)
- Empty-prefix semantic regression in `MemoryCache` prefix trie: `shake("")` and `delete_prefix("")` return empty set instead of all keys (P0)
- Trie never prunes empty branches after key deletion, causing unbounded structural memory growth (P1)
- Unbounded `_namespace_cache` dict in `DataAccess` grows without limit (P1)
- Duplicate silent `graphify diagnose multigraph` invocation in `graphify_report.py` masks failures (P2)
- `graphify_affected.py` `affected()` swallows subprocess failures, printing "No impacted test files detected" on error (P2)

### Security

- Core raises AuthorizationError/NotFoundError; FastAPI maps to 403/404
- Removed timing side channel in authorizer that allowed distinguishing missing vs forbidden resources
- Added input validation to prevent malformed requests from reaching repository layer
- Added structured logging for audit trail and debugging
- Fail-closed authorization rejects non-dict resources instead of silently granting access
- POST creation payloads are inspectable by authorizer before persistence
- Cached query results are re-authorized on every hit to prevent revoked-access bypass
- CAS mutations prevent lost-update races between auth and persistence
- Repository and cache return independent copies to prevent mutation of internal state
- user.id contract documented; str(user) fallback emits DeprecationWarning
- Prefix-based cache invalidation prevents stale entries across filter/algorithm projections
- Authorizer always receives raw repository data, ensuring consistent ownership decisions regardless of cache state
- `try_update()` returns independent deep copy, formalizing mutation-return ownership boundary
- Existence-disclosure behavior documented as intentional security model property
- Write-through-DAF consistency boundary documented; direct repository writes bypass invalidation
- Generation counter prevents stale cache resurrection after mutations
- Per-resource generation scoped in shared cache prevents cross-instance stale resurrection
- Algorithm immutability contract documented; algorithms must not mutate their input snapshot
- Cache key namespace hashing prevents delimiter-collision attacks on invalidation prefixes
- Deep copy of repository data before algorithm execution prevents auth-snapshot poisoning
- Per-resource asyncio locks serialize generation advancement within a single process, eliminating RMW races
- Concurrency model documented: delete_prefix is authoritative invalidation, generation is best-effort fast-path
- Controlled-concurrency tests prove stale query interleaving is rejected and concurrent mutations are monotonic
- Superedge collapse reads generation under lock before deletion, preventing lost increments and ensuring atomic invalidation
- AST tree shaking enables proactive stale-branch pruning via `shake()` on cache backends that support prefix traversal
- graphifyy multigraph diagnostics in CI detect same-endpoint edge-collapse risk in dependency graph
- CI enforces `directed_same_endpoint_collapsed_edges` threshold at 30 (first-run baseline 26); diagnose output written to `graphify-out/diagnose.json`

## [0.1.0] - 2026-08-13

### Added

- Initial production-ready release
- Core `DataAccess` orchestration layer with async CRUD operations
- `DataAccessFactory` for dependency composition
- `Repository` protocol with `MemoryRepository` reference implementation
- `Cache` protocol with `MemoryCache` reference implementation
- `Algorithm` protocol with `FibonacciDP` (explicit memoization)
- Pydantic v2 data contracts: `QueryInfo`, `PostInfo`, `PutInfo`, `DeleteInfo`, `QueryResult`, `MutationResult`
- FastAPI adapter (`DataAccessRouter`) with rate limiting
- Domain exception hierarchy: `DataAccessError`, `NotFoundError`, `ValidationError`, `RepositoryError`, `CacheError`, `AlgorithmError`
- 50 passing tests (17 unit + 25 integration + 8 end-to-end)
- Comprehensive type hints with mypy strict mode compliance
- Ruff linting configuration (E, F, I, B, UP, SIM rules)
- MIT License
- Full documentation in README.md
- Build artifacts: wheel + source distribution
- PyPI submission infrastructure (PUBLISH.sh, PYPI_SUBMISSION.md, BUILD_REPORT.txt)

### Architecture

- Zero FastAPI imports in core layer
- Protocol-based dependency injection
- Factory pattern for composition
- Explicit memoization (not functools decorator)
- Pydantic contracts at boundary only
- Rate limiting isolated to FastAPI adapter
- PEP 695 generic syntax (Python 3.12+)
- Power of Ten safety-critical coding rules adapted for Python

### Power of Ten Python Adaptation

- Rule 1: No recursion (AST-checked)
- Rule 2: Loop bounds (AST-checked for unbounded while)
- Rule 3: No dynamic allocation after init (AST-checked + Bandit S rules)
- Rule 4: Function length ≤ 60 lines (AST-checked)
- Rule 5: Validation density ≥ 1 per non-trivial function (AST-checked)
- Rule 6: Smallest variable scope (AST-checked)
- Rule 7: Return values and parameters validated (ARG/RET rules)
- Rule 8: Preprocessor limited (N/A for Python, exec/eval banned)
- Rule 9: No pointer-like operations (AST-checked for ctypes/id)
- Rule 10: Zero warnings (Ruff + mypy + pytest + custom checker)

### Quality Assurance

- mypy strict mode: 0 errors across 17 source files
- Ruff linting: 0 errors
- pytest: 50/50 tests passing
- Power of Ten checks: All pass
- Build verified in clean environment
- Installation verified from wheel

[0.1.0]: https://github.com/RAliane-REBORN/theDAF/releases/tag/v0.1.0
