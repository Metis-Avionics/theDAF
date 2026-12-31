# Fail-open audit — 2026-12-19

Branch `failopen/thedaf-2026-12-19`, base `54e0651` (finish-clone main
`3e24dea` + unhappy-path audit). Local only; nothing pushed/merged/published,
no bundles regenerated.

## Fixed (named regression tests in `crates/*/tests/fail_open.rs` unless noted)

### Critical / High
- `daf-application`: `authorizer: None` allowed all anonymous CRUD →
  deny-by-default; explicit `allow_unauthenticated()` opt-in (FFI/parity
  name it at the embedding site). Unsigned cache was ambient default →
  keyring or explicit `allow_unsigned_cache()`. Empty `UserId` refused.
  Post authorization binds resource type (was `None`).
- `daf-core` `SignedSubject`: no expiry/nonce/replay, empty identity
  signable, label fields unbound → expiry + 16-byte nonce in canonical
  payload, 24h max window, sign/verify refuse empty identity / zero
  nonce / zero expiry / expired / label tamper; authorizer consumes
  nonce once (bounded replay cache, shared across clones, full = refuse).
  `DataAccess::query_signed` wired end-to-end (tenant+identity cache key,
  cache-hit re-authorizes, replay refused).
- `SignedPolicyAuthorizer`: unknown operation folded into mutation,
  missing resource defaulted `""`, pre-epoch clock defaulted 0 → exact
  operation vocabulary, missing/empty resource refused, clock refused.
- Duplicate policy rows first-wins (weaker could widen) → strictest wins.
  Duplicate domain rows / mutation capabilities were `debug_assert`-only
  → panic in every profile. Global-admin with empty identity admitted →
  refused. `belongs_to_tenant("")` matched empty tenant → refused.
- Generation authority: verification failure silently reset to `Missing`
  (stale projection resurrection) and committed-mutation advance failure
  swallowed → both propagate; saturated generation refuses mutation.
- `PostgresCache`: table name interpolated unvalidated (SQL injection) →
  ASCII identifier validation. Moka/Postgres `health()` fabricated
  healthy → recorded-failure health. `MokaCache::new(0)` → panic.
- `daf-crypto` sealed records: signer mismatch verifiable, unminted
  metadata (`tenant`/`key`/`generation`/`kem_suite`, not signature-bound)
  trusted, unknown JSON fields tolerated → minted-shape + signer binding
  at sign/verify/open/JSON. Empty/oversized (>512B) `key_id` → typed
  `BadKeyId` refusal.
- CA/DER/PEM: zero-validity CA, leaf-as-CA (no basicConstraints/keyUsage
  check), DER trailing bytes / extra elements / nonzero BIT STRING
  unused-bits / time-suffix garbage / impossible dates, PEM leading
  garbage / unknown bundle sections / chainless bundle / mismatched key,
  expiry-boundary disagreement → all refused typed.
- `daf-ffi`: foreign/use-after-free handles dereferenced (only null
  checked), keyring handles had no live registry (double-free), poisoned
  lock `unwrap`, `CString::new().unwrap()` on NUL in error message,
  empty `user_id` became `Some("")` → live-handle registries for both
  handle types, poison/NUL-safe error path, empty user refused. Parity
  CLI: unknown command fields tolerated, write errors ignored → strict
  fields, write failure breaks.
- `daf-messaging`: `receive` ignored version/signer/suite vs sealed
  record → all bound + minted shape. Fabric profile transport/envelope
  identity unvalidated → validated. Worker pool: empty registry/key
  `debug_assert`-only, missing breaker ladder = Allow, pre-epoch clock
  = 0 (expired jobs admitted), empty sealed key on dispatch, envelope
  open without identity check, runner claiming after shutdown latch,
  ignored complete/fail errors → refused/logged/latch-checked.
- `daf-http`: empty ALPN stored empty (docs promised placeholder), HSTS
  `max_age=0` silently deleted policy, connector didn't verify
  negotiated ALPN / no timeouts / IPv6 endpoint split, pre-epoch clock
  = 0, internal error strings leaked in response bodies → placeholder
  resolution, zero-HSTS refusal, ALPN verification + 5s timeouts +
  bracketed-IPv6 parsing, typed clock refusal, generic error bodies.
- `daf-resilience`: `from_validated(0,0)` silently clamped, invalid
  `RetryPolicy` debug-only (zero base = immediate retry), zero-weight
  bucket/token-bucket granted → panic / Exhausted+`u64::MAX` / refused.
- `daf-agents`: empty agent/tool names debug-only, access wired twice
  silently overwrote, rig name mismatch unchecked, schema
  `additionalProperties: true` → asserts + closed schema.
- `daf-repository`: empty resource id debug-only → typed refusal at
  every verb; create collision overwrote → regenerate-until-fresh.
- Unknown JSON fields tolerated in `Subject`, generic + core
  query/mutation info types → `deny_unknown_fields`.
- `subject_json_key` serialization failure hashed empty bytes (key
  collapse) → loud panic. `_projection_bytes` failure → propagated.

## Typed closures (not fixed, with reasons)

- **No signed per-tool-call surface in daf-agents; no BetterAuth /
  even_better_auth integration exists in this clone** (grep-verified
  absence, not scaffold success). Tools receive caller-supplied unsigned
  `Subject`; the signed boundary is `SignedSubject` at the
  authorizer/`query_signed`. Per-call signing is a design addition, not
  a fail-open patch.
- **Existence oracle**: query/put/delete check repository existence
  before authorization, so an unauthorized caller can distinguish
  missing vs existing. Data-dependent authorizers need the existing
  record; closing this needs a double-authorize design decision.
- **Legacy cache key has no tenant** (`UserId` carries none): legacy
  lane assumes one `DataAccess` per tenant; the signed lane is
  tenant-bound. Documented assumption, not silently widened.
- **FFI post/put payload**: the C ABI has no payload parameter, so
  empty data crosses; success does not mean caller data was stored.
  ABI change is a versioned decision, not a patch.
- **EKU role separation**: profile carries no intended role; webpki
  handshake rejects wrong EKU, but a wrong-role profile builds.
- **Edge cert expiry/type** fails at handshake, not profile build.
- **Poisoned worker-pool infallible APIs** return empty/default on lock
  poisoning (loud paths added where the API returns `Result`).
- **Fuzz** remains bounded proptest, not coverage-guided; soak storms
  bounded but CI-executed (verified at base: default, all-features and
  soak lanes run; no `#[ignore]` tests).
- **QueryAccess `None` arguments** become JSON `Null` — documented
  optional-argument semantics.
- Native thesix `L0Stub`–`L5Stub` tiers are real in-memory sharded
  tiers despite the names (registry source checked) — not scaffold.

## Round two (2026-12-19 rerun, Leo-directed)

Round-one verification first: workspace default-features scope rerun
green at the round-one head before any round-two edit (counts in the
round-two commit message). Hunt focus: remaining fail-open, round-one
fix interactions, and API-break fallout (callers bypassing the new
deny defaults, opt-in misuse).

### Fixed round two (named tests in `crates/*/tests/fail_open.rs`)

- **High — opt-in misuse at the network boundary**: `DataAccessRouter`
  accepted a facade built with `allow_unauthenticated()` and no
  authorizer, turning the trusted-local opt-in into anonymous network
  CRUD. New `DataAccess::admits_unauthenticated()`; router construction
  panics on such a facade.
- **High — FFI handle use-after-free race**: round-one registries were
  check-then-deref on raw pointers; a concurrent free dropped the
  handle under an in-flight call. Registries now hold `Arc`s and every
  operation clones out before use (both handle types).
  `daf_bytes_free` was the one unregistered free (double-free / foreign
  / wrong-length all dropped) → minted-`(ptr,len)` registry, refused
  no-op otherwise. C strings are copied out, not borrowed `'static`
  across the async call.
- **High — replay state was per-authorizer-instance**: a freshly
  constructed `StaticPolicyAuthorizer` re-admitted a spent
  `SignedSubject`. Replay registry is process-global now.
- **Medium — cache-key framing collisions**: algorithm `None` vs
  `Some("")` shared a slot (empty-algorithm query served the
  no-algorithm projection as a hit); anonymous vs a user named
  `anonymous` shared a slot; a crafted legacy user id could mimic the
  signed lane's framing. All lane/option-framed now.
- **Medium — unminted projection shape served as success**: a cached
  projection missing `transformed`/`raw` (or carrying extra fields)
  was served as successful `Null`. Decode requires exactly the minted
  `{raw, transformed, generation}` shape, else miss + re-fetch.
- **Medium — round-one interaction break**: `InternalMtlsProfile::
  transport_identity()` minted `common_name: ""`, which round-one
  `FabricProfile::validate` refuses — the intended pairing could never
  connect. It now takes the issuer-record name and refuses empty.
  (API break: `transport_identity(common_name)`.)
- **Medium — sealed suite/length disagreement**: `kem_suite` is outside
  the canonical signing bytes and ciphertext length was unchecked;
  relabelled/truncated/extended records are now unminted shape
  (KEM ciphertext length per suite, AEAD ≥ tag, `key_id` ≤ 512).
- **Medium — extraction bypasses**: `DataAccess::get_components` and
  `PolicyAccess::access` handed out the raw repository/cache/adapter,
  bypassing authorizer + generation authority. Both removed.
  (API breaks, noted.)
- **Low/Medium**: `SignedSubject` empty tenant refused at sign/verify;
  `subject_from_legacy_user` empty identity refused;
  `StaticPolicyAuthorizer` empty resource refused typed (was
  debug-only; an `""` policy row could have matched);
  `DafCacheExt` empty key refused at every verb (was debug-only);
  idempotency replay keys namespaced by resource (two domains deriving
  the same key replayed each other's result from a shared store);
  cache-key serialization failure panics instead of collapsing onto
  the empty-encoding key; debug-only panics on caller input removed
  (unknown algorithm name, empty tool resource — typed refusals in
  every profile, found by the new tests failing in debug).

### Typed closures round two

- **C ABI has no authorizer configuration**: `daf_data_access_new`
  always builds the unauthenticated + unsigned-cache facade, so the
  deny-by-default posture is unreachable from C and `user_id` is
  decorative. Adding a configured-handle ABI is a versioned decision.
- **`DataAccessRouter`'s `get_current_user` takes no request**: identity
  cannot be bound to headers/session by construction; an embedder
  closure returning an ambient user makes every caller that user.
  Signature redesign is an API decision (the unauthenticated-facade
  case is now refused, above).
- **Cross-process / restart replay**: the replay registry is
  process-global, not shared; a second process (or restart) within the
  validity window re-admits. Needs a shared consumed-nonce store.
- **FFI address-reuse (ABA)**: a freed handle's address reused by a new
  handle validates a stale pointer as the new instance; the borrowed
  `daf_keyring_key_id` pointer dangles after free. Inherent to the
  opaque-pointer ABI without tombstoned shells (unbounded leak).
- **Idempotency replay does not re-authorize**: `MutationAccess`
  returns the recorded result without running the domain (revocation
  bypass if the key derivation is subject-stable), record-failure
  after a committed run invites duplicate execution on retry, and
  concurrent same-key calls both run. Needs a CAS store + auth hook.
- **`SecureMessaging` replay**: no freshness/nonce on the frame;
  `receive` is repeatable. Wire-format decision.
- **Policy semantics**: `AdmissionMode` never checks roles; `Tenant`
  admits any non-empty tenant (no resource↔tenant binding); `Public`
  admits empty identity by design. Role/tenant-bound modes are a
  policy-surface addition.
- **Cache sharing across tenants**: generation keys are not
  tenant-scoped; the legacy lane assumes one facade per tenant AND a
  cache not shared across tenants (cross-tenant generation coupling).
- **Tier TTL**: `MokaCache`/`PostgresCache` ignore the tier `ttl`
  argument; expiry enforcement is the thesix manager's entry layer,
  direct tier users get none. Postgres table is search-path-unqualified.
- **Remaining extraction surfaces** (in-process trust, kept):
  `QueryAccess`/`MutationAccess::domain()`/`pool()` (macro-required),
  `WorkerPool::keys()`, direct `Repository::save`/`delete` bypassing
  the facade. Holders of these handles are server code, not callers.
- **Parity harness** is an unauthenticated stdin CRUD binary with
  unbounded line length: local differential harness only, never deploy
  or network-expose it.
- **Breaker over-refusal** (fail-closed, availability only): a
  sub-threshold transient failure sets state `Open` until the probe
  window. Not fail-open; left as-is, flagged for Leo.
- Round-one closures stand (existence oracle, per-tool-call signing
  absence, BetterAuth absence, FFI payload ABI, EKU role, legacy cache
  tenant assumption, fuzz/soak bounds).
