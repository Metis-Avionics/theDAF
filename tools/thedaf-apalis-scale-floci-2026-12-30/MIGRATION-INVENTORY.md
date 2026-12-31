# MIGRATION-INVENTORY — hand-rolled worker/pool logic in the current trees

Pack: `thedaf-apalis-scale-floci-2026-12-30/`, 2026-12-30. **Inventory
only — no migration performed or authorised by this pack.** Each entry
is a future migration candidate onto the compute orchestration
substrate (SUBSTRATE.md) and, per SPEC.md §0.4, may only move after a
differential proof against the substrate implementation.

Method: targeted inspection of the full trees on this host
(`~/workspace/metis/finish/theDAF/` is the full theDAF clone;
`~/workspace/metis/theDAF/` is a snapshot whose workspace has no
messaging crate; `~/workspace/metis/mitred/crates/` in the local clone
is largely Leo's by-design scaffolds — the wired mitred job code lives
in the 2026-12-25 finish worktrees). Whole-tree recursive search over
`~/workspace/metis` is too slow on this host (target/ artefacts), so
this inventory is scoped to the trees named per entry and does not
claim org-wide exhaustiveness.

## Candidates

| # | Where | What it hand-rolls | Size / evidence | Migration note |
|---|---|---|---|---|
| M1 | `finish/theDAF/crates/daf-messaging` (full theDAF clone) | Complete worker substrate: `src/worker/pool.rs` (1,140 lines), breaker ladder, sealed envelopes, `(producer, job_id)` dedupe, dead letters, typed shedding, `loom_model.rs` | src 4,770 lines total in this tree (6,558 incl. tests); 2026-12-25 count recorded 4,464 lines — counts differ by tree/date, both cited | The reference semantics for the substrate. **Do not rip out.** Migration, if ever, is semantics-first: substrate must reproduce pool/breaker/dedupe/dead-letter behaviour under differential proof. Highest value, highest care. |
| M2 | `finish/native-scan-apalis-2026-12-25/wt/crates/mitred-jobs` + `finish/apalis-durable-postgres-2026-12-25/wt` | Apalis job lanes (native scan, verify, quantify, recon) with their own admission/shedding (bound 256), wall-clock caps, durable Postgres queue (`durable.rs`) | Proven 2026-12-25: durable tests 3/3 on real PostgreSQL 16.16, crate gates as recorded in those packs | Already Apalis-shaped; this is the substrate's reference implementation rather than a migration target. Candidate for formal adoption AS the substrate's job layer, pending the composition placement decision. |
| M3 | `theSix/src/governor/mod.rs` | Own background task spawn/lifecycle (`GovernorHandle`, `task::spawn(self)`) for cache governance | Inspected 2026-12-30, local theSix clone | Small, self-contained; candidate for substrate lifecycle management only if theSix ever needs job semantics — otherwise leave; not every spawned task is a job. Recorded to prevent an unconsidered sweep. |
| M4 | `mitred/crates/mitred-core/src/parallel.rs` (local mitred clone) | Own Rayon fan-out helper | Inspected 2026-12-30 | Aligns with substrate T1 by shape; candidate for replacement by the substrate's T1 entry point when mitred's wired tree lands. Low risk. |
| M5 | `economic-prv/crates/cli/src/main.rs` | Ad-hoc parallelism in the CLI (Rayon direct) | Inspected 2026-12-30 | Monte Carlo belongs on T1 via the substrate when economic-prv composes through theDAF (daf-prv); CLI-local parallelism is a candidate, not a defect. |
| M6 | Crossfyre engine adapters (mitred) | Short-lived subprocess invocation per engine, wall-clock kill, hand-managed per adapter | Daemonless pack, 2026-12-25 | Natural future consumers of the substrate's **process pool** (Lane D): process lifecycle, caps and kill discipline are exactly what the adapters re-implement per engine. Strong candidate once procpool is proven. |

## Explicitly NOT candidates

- theSix/theDAF Tokio usage in IO tiers — Tokio alone is not a pool;
  the 2026-12-25 compute audit already ruled CPU work does not belong
  in cache/framework tiers.
- Evidence hashing / Merkle (mitred-proof) — serial by contract;
  Rayon-over-leaves is a T1 call inside the substrate, not a pool.
- Anything in Leo's by-design scaffold crates — scaffold vs wired is
  decided per crate before any migration discussion.

## Rule going forward (per Leo's substrate positioning)

New worker/pool/queue code in any Metis repo is written against the
substrate API (SUBSTRATE.md §2) or recorded here as a new candidate
with a reason. The inventory is the debt register; the differential
proof is the only door through which an entry leaves it.
