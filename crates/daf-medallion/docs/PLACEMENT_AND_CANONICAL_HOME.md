# Placement: canonical home of the medallion/policy substrate

2026-12-30. This PR is the canonical home of the build-list
execution work (B1–B10, 2026-12-30): the medallion quarantine gate,
the `cycle_id` record schema, receipt-key persistence, the
gold-lineage invariant, and the `policy_evidence` stage design.

## Why here

The medallion pipeline, the DAG receipt machinery and the policy
substrate are **theDAF's** — `daf-medallion` is a theDAF crate, the
cycle dataset is its ingestion contract, and the gate is its
silver-stage filter. The work was first archived to mitred draft
PR #5 (`tools/build-list-execution-2026-12-30/`) by the push-all
programme because that was the open snapshot branch at the time.
That placement was wrong: mitred *consumes* this substrate, it does
not own it. Leo corrected the placement on 2026-12-30; this PR is
the correction.

- The copies on mitred PR #5 remain as a mitred-side evidence
  archive. They are **not** the canonical source and should not be
  edited or cited as such.
- A cross-reference note dated 2026-12-30 was added to mitred PR #5
  pointing here.

## Layout in this crate

| Path | Contents |
|---|---|
| `src/quarantine.rs` | Quarantine gate v2, Rust port (new) |
| `src/lib.rs` | + `pub mod quarantine;` (only change) |
| `Cargo.toml` | serde_json gains `float_roundtrip` (only change — see the parsing note in `quarantine.rs`) |
| `tests/quarantine.rs` | The port spec's 17 named tests |
| `tests/fixtures/` | Lane-1 regenerated dataset + conformance corpus (test split) |
| `docs/RUST_PORT_SPEC.md` | The port spec the implementation follows |
| `docs/THREAT_MODEL.md` | Invariants I1–I8, attack/benign classes |
| `docs/CYCLE_SCHEMA_AND_KEYS.md` | B2 `cycle_id` schema + B3 key persistence |
| `docs/POLICY_EVIDENCE_STAGE.md` | B5 `policy_evidence` stage design |
| `docs/BUILD_LIST_EXECUTION_2026-12-30.md` | The B1–B10 execution record |
| `reference/` | The validated Python reference implementations (gate, gold-lineage validator, policy-evidence stage) |

## Base branch

This PR is stacked on `snapshot/finishing-2026-12-25` (PR #69's
branch) because `daf-medallion` exists only on that line — it is
not on `main`. When the finishing line lands with full history
(bundle route), this PR rebases onto `main` unchanged.
