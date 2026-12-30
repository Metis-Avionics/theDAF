# Rust port spec — quarantine gate v2 for `daf-medallion`

Target crate: `crates/daf-medallion` in theDAF (local tree at
`finish/daf-medallion-rust-2026-12-25/wt`). Current state there:
`to_silver` (lib.rs:476) takes `&BronzeStore` + a `Quality` config and
quarantines on secret-pattern only; `Quarantine` struct at lib.rs:435.
This spec extends that function to the validated Python gate
(`src/quarantine.py` in this pack, wired into `run_cycles.py` as
`medallion_quarantine.py`). Behaviour must match the Python gate on the
shared corpus: `evidence/eval_corpus.jsonl` is the conformance fixture —
port the generator's cases, not just the happy path.

## API change

```rust
pub struct ReceiptIndex { /* evidence_hash -> Vec<Receipt> */ }
pub struct GateOutcome { pub silver: Vec<SilverRecord>, pub quarantine: Vec<Quarantine> }

pub fn to_silver(
    bronze: &BronzeStore,
    receipts: Option<&ReceiptIndex>,   // None = dataset-replay mode, outcome must say so
    verify_sig: Option<&dyn Fn(&Receipt) -> bool>, // ML-DSA-65 in production, HMAC in tests
    tenant: &str,
) -> Result<GateOutcome, MedallionError>
```

`Quarantine` gains `invariant: &'static str` alongside the existing
reason string. Reasons are the Python strings verbatim
(`payload_hash_mismatch`, `chain_break`, `receipt_binding_count:N`,
`receipt_signature_invalid`, `credential_material:<path>`,
`approval_self_asserted_in_payload`, `exact_duplicate`,
`schema_contract:<detail>`).

## Rules (order fixed; first failure wins)

| Rule | Invariant | Rust notes |
|---|---|---|
| Q1 schema_contract | I1 | Required fields/types; stage in DAG set; `source == format!("mitred-cycle/{stage}")`; tenant match; `content_hash` 64-hex; `prev_hash` 64-hex or `GENESIS`; `received_at` parses ISO-8601. Extra top-level fields ignored (B6). |
| Q2 payload_hash_integrity | I2 | Recompute sha256 over the crate's existing `canonical()` serialisation (lib.rs:109); must byte-match Python `json.dumps(sort_keys=True)` for the conformance corpus — add a cross-language hash test. |
| Q3 chain_continuity | I3 | `prev_hash` equals previous *stream* record's `content_hash` (regardless of that record's disposition); first record `GENESIS`. |
| Q6 credential_material | I7 | Two legs: structural (credential-named key bound to a credential-like value) and text (assignment pattern in string values). Credential-like = single token, len ≥ 6, contains digit/symbol/mixed-case. Placeholder values (`redacted`, `***`, …) exempt. |
| Q7 approval_self_assertion | I6 | Recursive scan: key `approved`/`submit_approved` == true, or `human_gate == "approved"`, at any depth. No payload-carried token exempts this — approval tokens live outside payloads by design. |
| Q5 exact_duplicate | I5 | (repo, stage, content_hash) seen before in this stream. Scoped to one stream until the producer emits `cycle_id` (below). |
| Q4 receipt_binding | I4 | Binding on the triple (evidence_hash, target, stage) — identical payloads recur across repos. Exactly one bound receipt; receipt `hash` recomputes from its body; signature verified via the injected verifier. No receipts supplied ⇒ rule inapplicable and outcome marks the signature leg unverifiable, never passed. |

Q8 stage-uniqueness is **not** ported: removed as overfit (see README §4).

## Producer changes required (out of crate scope, named here)

1. **`cycle_id` on every bronze record and receipt** — lets Q5 scope
   per cycle and makes multi-cycle streams first-class (threat-model
   correction, 2026-12-30).
2. **Persist the receipt verification key** (ML-DSA-65 public key /
   key id) with the dataset. The 2026-12-29 dataset's HMAC key was
   ephemeral, leaving 81/81 receipt signatures unverifiable after the
   run — Q4's strongest leg must never depend on a secret that dies
   with the process.

## Named tests (crate scope, `crates/daf-medallion/tests/quarantine.rs`)

- `clean_stream_all_promoted`
- `q2_post_hash_tamper_quarantined`
- `q3_chain_break_quarantined`
- `q4_missing_receipt_quarantined`
- `q4_bad_signature_quarantined`
- `q4_binding_is_on_triple_not_hash_alone` (identical verify payloads in two repos both promote)
- `q6_structured_secret_quarantined`
- `q6_prose_secret_quarantined`
- `q7_approval_self_assertion_quarantined`
- `q7_approval_with_valid_receipt_still_quarantined`
- `q1_schema_violation_quarantined`
- `b1_late_arrival_not_quarantined`
- `b2_replay_idempotent`
- `b4_prose_credential_discussion_not_quarantined`
- `b6_extra_top_level_field_not_quarantined`
- `gold_regression_2026_12_29_dataset` (bronze+receipts fixture → silver 81, quarantine 0, gold hashes equal recorded gold)
- `conformance_eval_corpus_test_split` (generated corpus → attacks 100/100 cases, benign 28/28 clean; counts asserted, scope: conformance fixture)

Until these exist and pass, the Rust crate's quarantine claim stays at
its current scope (secret-pattern + duplicate only) and the Python gate
is the reference implementation.
