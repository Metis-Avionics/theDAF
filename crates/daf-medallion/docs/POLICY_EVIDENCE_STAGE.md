# `policy_evidence` DAG stage — design

Build-list item B5 (2026-12-30). Reference implementation:
`reference/stage_policy_evidence.py`. Checker side: the release
certification policy checker (spec rules pe-2 / pe-5); this stage is
the *producer* those rules were missing — before B5, pe-2 and pe-5
were structurally UNPROVABLE on every repo because no cycle stage
emitted their evidence.

## What the stage produces

A named stage in the `mitred.run_cycle` DAG (same pattern as the
other stages: deterministic inputs, hash-chained, HMAC-signed stage
receipt — prototype signer labelled NOT-PRODUCTION, production
ML-DSA-65 owed). It recomputes, from existing data only:

- **pe-2 evidence** — finding-policy records: TP/FP counts with
  privilege context and performance context recorded *separately*,
  recomputed from corpus v8 rows (325): `primary_label` counts,
  per-row `privilege.minimum`, per-row `execution.contexts`,
  `calibration.state`. On the real mitred clone: TP 125 / FP 138;
  TN/FN honestly unmeasured (the class is absent from the corpus —
  not invented).
- **pe-5 evidence** — corpus consistency: corpus version,
  vendor/CNA-settled negatives recomputed (15 raw / 14 deduped by
  (product, CWE set)), learner state (parked), and
  `suppression_allowed=false` asserted on all 325 corpus policy
  blocks.

Output is an evidence manifest whose policy records carry structured
`pe2` / `pe5` blocks that the policy checker evaluates
arithmetically. Effect on the real mitred clone: pe-2 and pe-5 moved
UNPROVABLE → PASS.

## What it deliberately does not produce

**pe-4 is not produced.** Corpus candidate records carry no
complexity matrix, so the evidence pe-4 requires does not exist.
The missing instrumentation is named: a per-candidate
complexity-matrix hash recorded at candidate creation. Until that
exists, pe-4 stays FAIL on mitred — the stage does not fabricate a
neighbouring quantity in its place.

## Placement

The stage design lives here, with the medallion/policy substrate,
because its inputs and outputs are substrate records (corpus rows,
cycle receipts, evidence manifests). The stage *code* runs in
mitred's cycle runner; the reference implementation is archived in
this crate's `reference/` so the contract has one canonical home.
