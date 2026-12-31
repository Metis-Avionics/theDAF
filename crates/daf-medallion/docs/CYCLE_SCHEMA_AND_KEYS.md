# Cycle record schema (`cycle_id`) and receipt-key persistence

Design record for build-list items B2 and B3 (2026-12-30). Producer:
`mitred.run_cycle` (mitred); gate: `daf-medallion` quarantine gate v2
(`src/quarantine.rs`, reference `reference/medallion_quarantine.py`).

## The defect this fixes

The 2026-12-29 nine-repo cycle dataset carried no cycle identifier.
A second cycle for the same repo appended to one stream was
indistinguishable from duplication: the quarantine gate's duplicate
rule (Q5) quarantined 12 records of legitimate cross-cycle replays
(the B2 boundary class), and there was no way to scope receipt
binding per run.

## Schema change

Every bronze record and every stage receipt carries:

```json
"cycle_id": "<uuid, deterministic per repo+run>"
```

- Bronze record: top-level field. It is *not* part of the payload, so
  `content_hash` (payload hash) is unchanged by it; Q1 tolerates it
  as an extra top-level field (B6 tolerance).
- Receipt: top-level field, and part of the signed receipt body
  (the body key list in the gate includes `cycle_id` when present).

Gate semantics (implemented in the Rust port and the Python
reference, identical on the shared corpora):

- **Q5** duplicate key is `(cycle_id, repo, stage, content_hash)`.
  Identical constant payloads (framework, verify stages) legitimately
  recur across cycles and are no longer duplicates. Within one
  cycle they still are.
- **Q4** receipt binding additionally matches `cycle_id` when both
  the record and the receipt carry one.
- Records without `cycle_id` (legacy corpora, the archived
  2026-12-29 dataset) fall back to the pre-B2 stream-wide behaviour,
  unchanged — the fallback is deliberate and labelled, so old
  datasets keep their original verdicts.

Result on the regenerated corpus (B2 evidence): boundary cases
12 → 0 quarantined, attacks still 100/100 cases / 96/96 records,
benign 32/32.

## Key persistence

The 2026-12-29 run signed its 81 receipts with an ephemeral HMAC key
that was never persisted: **81/81 archived receipt signatures are
UNVERIFIABLE**, permanently. That is a producer defect, recorded as
such, never retro-claimed.

Rule, from B3 onward:

- The cycle signing key (or, in production, the ML-DSA-65 public key
  / key id) is persisted **beside the dataset** it signed, in
  `cycle_key.json`, labelled with algorithm, scope and run start.
- A dataset without its key file is incomplete; the gate reports the
  signature leg `unverifiable_key_not_supplied`, never "passed".
- Prototype datasets use HMAC-SHA256 and are labelled
  `PROTOTYPE HMAC — NOT production` in the key file itself.
  Production signer custody (ML-DSA-65) is Leo's gate and is not
  created by any automated lane.

Result (B3 evidence): the regenerated 2026-12-30 dataset's receipts
verify **81/81** end-to-end in both the Python gate and the Rust
port (`gold_regression_2026_12_29_dataset`).
