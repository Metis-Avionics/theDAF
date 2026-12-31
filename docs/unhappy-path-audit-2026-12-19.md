# Unhappy-path audit — theDAF, 2026-12-19

Programme rule: always walk the unhappy path — loom, negative/fail-closed,
fuzz, proptest, soak, contract tests. A battery counts only if named tests
exist **and execute in a gate**; unexecuted is a gap. Honest zeros stated.

## Scope

- Audited tree: `~/workspace/metis/finish/theDAF` at `3e24dea` (main; 12
  crates incl. daf-messaging/daf-resilience) — the more current local line.
  `~/workspace/metis/theDAF` is the older 2026-12-11 snapshot
  (`feat/daf-security-hardening` `b12a3b2`, no messaging/resilience crates)
  and was not audited. The GitHub frontier differs; nothing here claims
  equivalence with it.
- Work: local branch `unhappy-path/thedaf-2026-12-19` in an isolated
  worktree. Nothing pushed, merged or published. No theDAF bundle existed
  in `~/workspace/your_files/metis-finish-bundles/` (mitred + directus-rs
  only), so none was created.
- Before-counts are grep/CI-derived (211 `#[test]`/`#[tokio::test]` fns;
  CI ran only `cargo test --workspace`, default features). After-counts are
  from the gate runs recorded at the end.

## Matrix — before

| Discipline | Existed | Executed in CI gate? | Gap |
|---|---|---|---|
| loom | messaging pool model, resilience breaker model (feature `loom`) | **No** — clippy `--all-features` compiled them; `cargo test --workspace` (default) never ran them | unexecuted battery |
| loom (daf-six) | none | — | re-export-only facade; no scheduling surface (not warranted) |
| negative: crypto | ML-DSA tamper, AEAD tamper, identity expiry/foreign/wrong-suite/malformed-DER, unknown signer | yes | ML-KEM ct/nonce tamper, signed-entry field matrix, empty/truncated/extended signatures untested |
| negative: agents | unknown tool, fail-closed no-access, rig refusal | yes | **no signed-tool-call surface exists** (unsigned `Subject`); duplicate tool registration shadowed silently in release (debug_assert only); malformed input / non-object args untested |
| negative: http | TLS/mTLS matrix strong (TLS1.2, foreign CA, no cert, edge slot) | yes | **router had zero tests** — auth routes, malformed JSON, wrong method/route, missing resource all unproven; empty `resource_type` panicked in debug (debug_assert on caller input) |
| negative: FFI/CLI | double-free, PQC round-trip + sig tamper | yes | null/invalid-UTF-8/missing-resource/error-code contract untested; `daf_query` family broken in debug (runtime static asserted before init; null-arg assert); parity CLI malformed lines untested |
| negative: messaging | envelope tamper/unknown identity, topic grammar, pool ladder | yes | secure-receive foreign/unsigned/field tamper, empty recipient key (debug panic), config bounds (2 of 18), over-cap job body (debug-only) |
| negative: core | signed subject tenant tamper, policy refusal | yes | identity/role/admin/signature tamper, unsigned/wrong-type/unlisted authorizer, keyless verification |
| negative: small crates | fib happy path; runtime/repository **0 tests** | yes | fib negative/overflow (debug-only guard, wrapped/panic in release), runtime entry points panicked in debug (static never initialised), repository CAS edges, facade absent keys |
| fuzz | **0** cargo-fuzz/libFuzzer targets | — | no arbitrary-input battery at HTTP/messaging/config/codec boundaries |
| proptest | identity codec, envelope codec, bucket, retry | yes | no HTTP, config, topic, canonical-codec arbitrary, subject-canonical injectivity |
| soak | 3 flag-gated storms (TLS, worker, resilience) | **No** — flags never set in CI; tests passed by skipping | unexecuted battery |
| contract | `theDAF.toml` 72 bindings + Python machine check, parity differential | yes | no unhappy-path clauses; gate wiring itself uncontracted |

## Gaps filled

### Gate wiring (adopt existing batteries, execute them)
- CI `rust-test-all-features`: `cargo test --workspace --all-features --locked`
  — loom models + token-bucket tests execute.
- CI `soak`: all three `DAF_*_SOAK=1`, `cargo test --workspace --locked soak`.
- Both added to `build` needs. Contracted in `theDAF.toml [unhappy]` +
  `TestUnhappyClauses` (clauses bound; CI lanes asserted present).

### Bugs found by walking the unhappy path (fixed, each with a named test)
1. `daf-ffi` runtime: `debug_assert!(RUNTIME.get().is_some())` before
   `get_or_init` — first `daf_query/post/put/delete` panicked in debug
   (caught as InternalError). Same disease in `daf-runtime`: static never
   initialised, every entry point panicked in debug.
2. debug_assert as the only guard on caller input: HTTP empty
   `resource_type`, application empty resource/type, FFI null string,
   messaging empty recipient key / empty signature, fib negative input.
   All now typed refusals in every profile.
3. `FibonacciDP`: negative returned a negative "result" in release;
   `fib(93)+` overflowed/wrapped; huge `n` recursed to stack overflow.
   Now `0..=92` typed range + checked addition.
4. `AgentBuilder::build`: duplicate tool names silently shadowed in
   release (allowlist confusion). Now asserts in every profile.
5. `JobEnvelope::seal`: over-cap body sealed into an envelope the codec
   refuses to decode. Now typed refusal before sealing.
6. **HTTP param routes were unreachable**: axum 0.7 path params are
   `:resource_id`; the router registered the 0.8 form `{resource_id}`,
   a literal segment — query/put/delete 404'd for every real id (only
   `POST /data` ever matched). Found by the new router battery's first
   run (anonymous query 404, not 403); fixed to `:resource_id`.
7. **Breaker/runner debug_asserts on reachable states** (found only when
   the all-features + soak lanes first executed): a stale success while
   Open cleaned the failure count (next `consecutive_failures()` panicked
   in debug); a half-open probe falling forward below threshold tripped
   a threshold assert; a reserved claim executing during shutdown drain
   tripped the runner assert and lost the job. All three reachable-state
   asserts fixed; regression tests
   `success_while_open_neither_recovers_nor_cleans_the_count` +
   `half_open_probe_failure_below_threshold_reopens_loudly`.
8. **Resilience soak stack-overflowed in debug**: its `TransientFault`
   `failure_class()` debug_asserted by calling itself — infinite
   recursion, stripped in release, hidden while the soak lane never
   executed. Removed.

### New named proving tests (default gate unless stated)
- HTTP router: `unauthenticated_requests_are_forbidden_on_every_route`,
  `malformed_json_and_wrong_shapes_are_client_errors_never_500`,
  `unknown_routes_wrong_methods_and_missing_resources_are_4xx`,
  `identity_resolution_failure_projects_by_error_class`,
  `arbitrary_post_bodies_never_produce_a_500` (proptest),
  `arbitrary_query_paths_never_produce_a_500` (proptest).
- FFI: `ffi_error_code_values_are_the_stable_contract`,
  `ffi_null_arguments_are_invalid_argument_never_a_crash`,
  `ffi_invalid_utf8_and_empty_names_are_validation_failures`,
  `ffi_missing_resource_is_not_found_and_post_query_round_trips`,
  `c_abi_null_and_invalid_arguments_are_status_codes_never_crashes`,
  `c_abi_tampered_and_foreign_sealed_records_fail_closed`,
  `parity_cli_survives_malformed_lines_and_answers_each` (CLI).
- Crypto: `ml_kem_ciphertext_and_nonce_tamper_fail_closed`,
  `signed_entry_every_field_tamper_fails_closed`,
  `ml_dsa_empty_and_truncated_signatures_are_rejected`,
  `arbitrary_bytes_never_panic_the_sealed_json_codec` (proptest),
  `arbitrary_bytes_never_panic_the_identity_codecs` (proptest).
- Messaging: `secure_receive_refuses_foreign_unsigned_and_tampered_frames`,
  `secure_send_refuses_an_empty_recipient_key`,
  `oversized_job_body_is_refused_before_sealing`,
  `every_worker_pool_config_bound_refuses_typed` (18 bounds),
  `arbitrary_bytes_never_panic_the_canonical_envelope_codec` (proptest),
  `arbitrary_topic_strings_never_panic_and_round_trip_when_valid` (proptest),
  `config_validation_ok_implies_every_bound_holds` (proptest).
- Core: `signed_subject_tamper_matrix_fails_closed`,
  `signed_authorizer_refuses_unsigned_wrong_type_and_unlisted`,
  `subject_canonical_bytes_are_injective_over_fields` (proptest),
  `lock_registry_serializes_the_same_resource_under_contention`.
- Agents: `duplicate_tool_registration_is_refused_not_shadowed`,
  `empty_and_case_shifted_tool_names_are_unknown`,
  `malformed_tool_input_is_a_typed_refusal`,
  `non_object_arguments_are_refused_on_the_application_leg`,
  `a_subject_without_tenant_meets_the_policy_boundary`.
- Small crates: `fib_refuses_negative_overflowing_and_wrong_type_inputs`,
  `runtime_block_on_and_handle_spawn_actually_run`,
  `handle_current_inside_a_runtime_resolves`,
  `handle_current_outside_a_runtime_fails_loudly`,
  `cas_edges_refuse_missing_and_stale_without_side_effects`,
  `facade_absent_keys_and_repeated_invalidation_are_safe`.

### Adopt-vs-build
- tower `ServiceExt::oneshot` adopted for router tests (already in lock
  via axum/hyper-util; no new version). proptest adopted for bounded fuzz
  (already a workspace dev-dependency discipline). daf-http dev-deps also
  gained `async-trait` + `serde_json` (existing workspace deps, new edges
  only) and daf-core dev-dep `proptest`; no new crate versions entered
  the lock.
- cargo-fuzz/libFuzzer **not** adopted: nightly toolchain + out-of-workspace
  target crate = a battery that would not execute in the stable gate,
  recreating the unexecuted-gap. Bounded proptest fuzz in the default gate
  instead; a scheduled nightly fuzz lane is the follow-up if wanted.
- Loom for daf-six/LockRegistry **not** built: facade is re-export-only;
  registry is a thin tokio-Mutex stripe — contention invariant test is the
  honest gate. Pool/breaker loom models already exist and now execute.

## Closures (honest, not papered over)
- **No signed-tool-call surface in daf-agents.** Tools receive an unsigned
  `Subject`; there is no per-call signature, expiry, nonce or allowlist
  beyond the registry (unknown name = typed refusal, now also collision-
  safe). The signed boundary is daf-core `SignedSubject`.
- **`SignedSubject` has no expiry/nonce**: replay of a valid signed subject
  verifies again; freshness is not checked anywhere in this tree. Recorded
  here and in `theDAF.toml [unhappy].closures`; adding expiry is a design
  change for Leo, not a test.
- Sealed/signed entries likewise carry generation/tenant binding (tamper
  proven) but `verify_entry` alone is not a freshness check — generation
  comparison is the caller's (application cache path does it).
- Fuzz is bounded proptest (256/64 cases), not coverage-guided fuzzing.
- Soak storms are bounded (25 handshakes / 96 jobs / seeded ops), executed
  in the CI soak lane; no long-duration soak exists.

## Verification (exact commands, this worktree, 2026-12-19)

- `cargo fmt --check` — clean.
- `cargo test --workspace --locked` (default features, workspace scope):
  **247 passed / 0 failed / 0 ignored**, 54 suites. (Soak tests pass by
  skipping here, by design; they execute in the soak lane.)
- `cargo test --workspace --all-features --locked` (workspace scope):
  **254 passed / 0 failed / 0 ignored**, 54 suites — both loom models
  execute and pass (`pool_state_machine_preserves_invariants_under_every_interleaving`,
  `breaker_transition_table_under_every_interleaving`).
- `DAF_TLS_SOAK=1 DAF_WORKERS_SOAK=1 DAF_RESILIENCE_SOAK=1 cargo test
  --workspace --locked soak -- --nocapture`: all three storms execute
  and pass (`soak_handshake_storm_bounded_and_flag_gated`,
  `soak_worker_storm_bounded_and_flag_gated`,
  `soak_resilience_storm_bounded_and_flag_gated`). Worker soak also run
  3× standalone (`-p daf-messaging --test worker_runner`) after the
  breaker/runner fixes: 3/3.
- `cargo clippy --workspace --all-targets --all-features --locked --
  -D warnings` — clean. `python3 scripts/power_of_ten_rust.py` — all
  checks pass. `uv run --frozen --group dev pytest
  tests/unit/test_architecture_contract.py -q` — 15 passed.
- Not run: full Python suite, parity-differential, supply-chain
  (cargo-deny/machete/audit), rustdoc — untouched by this change except
  the contract file, whose machine check is the pytest above.
