# Build List Execution — B1–B10 + Gold-Lineage Ruling — 2026-12-30

Master pack. Source list: `medallion-cycles-insights-2026-12-30` §5 (B1–B10),
plus Leo's 2026-12-30 ruling (bronze → silver → gold, full stop) added
mid-execution. Six lanes: five planned + one independent audit lane (Lane 5)
and one defect-fix lane it spawned (Lane 6). Every item closes with named
tests and scope-labelled numbers or is downgraded in plain language.
Merged ledger: `win_loss_ledger.jsonl` — 23 entries, `suppression_allowed=false`
on every entry (verified mechanically at merge).

## Per-item status

| Item | Status | Evidence (scope-labelled) |
|---|---|---|
| B1 gold binds substance | DONE | Lane 1 re-run, 9-repo dataset scope: 6 full repos `mode=full, report_ready=true`; theMQL/seven/Metis-Avionics distinct `mode=ci_evidence` gold; seven `report_ready=false`, ledger `settled=false`. Empty-full-cycle refusal proven at synthetic unit scope (no real full repo was payload-empty). |
| B2 cycle_id in schema | DONE | cycle_id on 81/81 bronze, 81/81 silver, 9/9 gold, 81/81 receipts (lane dataset). Quarantine eval regenerated corpus, test split: attacks 100/100 cases, 96/96 records (identical to pre-B2 v2 — no regression); benign 32/32; **boundary cases 0, boundary-quarantined 0** (was 12). Real-dataset quarantine 0. |
| B3 persist cycle keys | DONE | `cycle_key.json` persisted beside the new dataset, labelled PROTOTYPE HMAC — NOT production. New receipts verify **81/81** end-to-end. Archived 2026-12-29 receipts remain **UNVERIFIABLE** (keyless), never retro-claimed. Production ML-DSA-65 signer custody remains Leo's gate — no production key created. |
| B4 ground-truth fixture harness | DONE | Fixture programme scope (synthetic single-crate fixtures): 21 rows (19 rules, pot-10 split into pot-10c/pot-10e legs + parent) × twins = **21 TP+TN, 0 FP, 0 FN, no rule UNPROVABLE on both twins**. pot-10 legs separately reported, parent = worse leg (the insights §3b FN now FAILs via the code leg). mv-3 bootstrap = PASS-with-note; in-window PASS; stale FAIL — all three tested, plus a fourth case (aged same-commit entry) caught and fixed during the build. Deliberate tightening flagged: pot-10c now requires deny(warnings)/forbid in ALL crate roots (was any). |
| B5 pe-2/pe-5 evidence in DAG | DONE (pe-4 downgraded) | New `policy_evidence` DAG stage (HMAC receipt, NOT-PRODUCTION) recomputes evidence from corpus v8 (325 rows) + cycle dataset: TP 125 / FP 138, TN/FN explicitly unmeasured (class absent from corpus — not invented); settled negatives 15 raw / 14 deduped, matching corpus v8 README. Real mitred clone: pe-2 UNPROVABLE→PASS, pe-5 UNPROVABLE→PASS. **pe-4 NOT produced**: candidates carry no complexity matrix — missing instrumentation named (per-candidate complexity-matrix hash at creation). pe-4 stays FAIL on mitred. |
| B6 lead-labelling sample | DONE (prepared gate) | 180 leads, 30/repo × 6 full repos, stratified (unwrap 45, expect 56, test_attr 54, unsafe 22, todo 3, fixme 0 — fixme has zero leads in frame). Re-enumeration cross-check exact vs cycle counts (5,074 total). Labels blank on 180/180 — no agent labelling. Protocol in lane3 `LABELLING_PROTOCOL.md`; precision pipeline proven on SYNTHETIC labels only. Per-lead precision remains UNMEASURED until a human labels. |
| B7 corpus v8 hygiene | DONE | Corpus v8 scope (325 rows): validator (9 rules) — v8 passes 33/325. v8.1: 35 string provenances normalised (original preserved, `normalised=true`), `training.eligible` backfilled on 257 rows → 317 False / 8 True (no documented per-row criteria, so no promotions; no `primary_label` changed, verified id-by-id). v8.1 validator **325/325**. Source-only leakage **0.9231 on both v8 and v8.1** — learner STILL PARKED. |
| B8 enumerate artefact exclusion | DONE | theDAF single-repo scope: 406 files / 112,528,192 B → 361 files / 91,871,880 B; 45 paths / 20,656,312 B excluded (caches + generated .oxigraph store). Correction to the original framing: most of the anomaly was NOT build output — 86,617,249 B over 5 files is vendored threat-intel data (enterprise-attack.json 55.3 MB), now a separate `vendored_data` byte class, still inventoried. inventory_hash semantics documented. |
| B9 pot-6 attestation | DONE (option a) | Attestation intake built (HMAC, NOT-PRODUCTION): valid → PASS, forged → FAIL, expired → FAIL, missing → UNPROVABLE, incl. tree-tamper case. No attestations fabricated for real repos — pot-6 stays UNPROVABLE on all 9 until real attestations exist. |
| B10 real HelixDB | DONE (embedded mode) | Helix CLI 3.10.1 installed via official script; `cargo install helix-cli` fails (not on crates.io); v3 CLI has no HelixQL compile step (the .hx premise targets v2 — finding, .hx sources filed as NOT executed); server mode blocked in sandbox (podman /dev/fuse). Embedded engine (helix-db 0.5.0) ran the real graph (338 nodes / 603 edges): **every comparable number CONFIRMED vs networkx** — betweenness exact at 3dp (scan 0.143, enumerate 0.125, verify 0.107), SPOF = [enumerate], PASS total 52 = SPARQL sum. Recommendation: HelixDB embedded as derived analytics tier; do not adopt server mode. |
| Ruling: bronze→silver→gold | ENFORCED + AUDITED | See below. |

## Gold-lineage ruling — audit (Lane 5) and fixes (Lanes 1, 6)

Independent audit of 11 gold-producer sites + the archived 2026-12-29 dataset:

- **No literal bronze→gold bypass in the cycle pipeline** — Lane 1's `to_gold`
  already consumed only silver. But the audit found, with file:line evidence
  (all in the merged ledger as defects D1–D5):
  - **D1 (high)** archived silver is pass-through: 81/81 silver payloads
    byte-identical to bronze (original `to_silver` only filtered
    secrets/duplicates). Fixed going forward by Lane 1's typed, substantive
    silver; the archived set keeps its label.
  - **D2 (high)** CI gold minted from shell silver (`lane_closed`,
    candidates 0; seven had 0 CI runs and `report_ready=false`). Fixed by
    B1's distinctly-typed ci_evidence silver+gold.
  - **D3 (medium)** 0/9 archived gold named a `silver_parent_hash` (lineage
    was bronze_hash only, and not repo-unique — two repos share a gold hash).
    Fixed: every new gold names its silver parent.
  - **D4 (high) TRUE BYPASS** — `caldera_adapter.py` built
    `gold = redact_facts(payload)` straight from raw intake; no silver stage
    existed. **Fixed by Lane 6**: real silver stage inserted (canonicalisation
    + validation/quarantine gate), gold only via `gold_from_silver`, parent
    hash named; adapter tests 13/13 → **18/18** (5 new named lineage tests);
    Lane 5 harness on the fixed flow: exit 0, gold 3/3 via silver_parent_hash.
  - **D5 (low)** theSix rig context cache uses bronze/silver/gold as cache-tier
    tags after a whitespace-only step — rename recommended at next revision
    (position note in Lane 6 README); safe only while it never feeds a
    medallion dataset or report.
- **Coordinator cross-check (this pack):** Lane 5's invariant harness run on
  Lane 1's regenerated dataset triple — **exit 0; bronze 81 / silver 81 /
  gold 9; gold accepted 9/9, all 9 resolved via `silver_parent_hash`;
  0 quarantined** (`coordinator-checks/lane1_triple_results.json`). The same
  harness on the archived 2026-12-29 triple quarantines exactly the 3 CI gold
  records (untyped silver parent) — the defect is gone in the new run and
  stays on record for the old one.

## Re-runs and certificate status

- 9-repo cycles + medallion + Polars validation re-run after B1–B3 (Lane 1
  dataset scope): bronze 81, silver 81, quarantine 0, gold 9, receipts 81,
  chain OK; Polars 2.2.0 validation **all_pass=true** including the new
  ruling/B1/B2 checks. Payload-empty full gold: **gone** (CI repos carry
  typed ci_evidence gold instead).
- Policy checker re-run on 9 real repos (Lane 2 fixed checker 0.2.0-lane2):
  **certificates 0 issued / 9 refused → 0 issued / 9 refused** — narrowed,
  not forced. mitred blocking rules 12→10 (pe-2/pe-5 now PASS);
  theMQL/seven/Metis-Avionics 14→13 (mv-3 bootstrap fix); directus-rs pot-10
  UNPROVABLE→FAIL (unmasked; 3/23 roots carry deny(warnings)); theSix pot-10
  PASS→FAIL under the all-roots leg (1/14 roots). theDAF/theSix blocking
  counts also rose on HEAD drift since the canonical run (gate evidence now
  stale) — attributed to drift, not to the checker.

## What remains

1. **Canonical dataset regeneration** — Lane 1 patched the canonical
   `run_cycles.py`/`medallion_quarantine.py` in place but the canonical
   2026-12-29 dataset directory still holds the archived run (by design, so
   the archive stays the archive). The regenerated dataset lives in
   `lane1-medallion/dataset/`. A canonical re-run under a new date pack is
   the follow-up, not a silent overwrite.
2. **Lane 2's fixed checker is a lane copy** (0.2.0-lane2-prototype) — the
   canonical policy pack still ships 0.1.0. Promotion = replace canonical
   `policy_check.py` + spec text for pot-10 legs / mv-3 bootstrap, then
   re-issue the certification pack. Not done here; no canonical file was
   edited in place by Lane 2.
3. **pe-4 instrumentation** — per-candidate complexity-matrix hash at
   candidate creation; until then pe-4 is unproducible by construction.
4. **B6 human labelling** — worksheet + protocol ready; precision stays
   UNMEASURED until a human labels (Leo only if he chooses).
5. **Real attestations for pot-6** — intake exists; no real-repo attestation
   has been issued, so pot-6 remains UNPROVABLE on all 9 repos.
6. **HelixDB server mode** — unproven (sandbox container limits); embedded
   mode is the adopted route, server mode not owed unless deployment shape
   changes.
7. **Production signer custody (Leo gate)** — all signers in this pack are
   prototype HMAC labelled NOT-PRODUCTION. ML-DSA-65 production custody is
   Leo's decision and was not touched.
8. **D5 rename** — context-cache tier tags, at its next prototype revision.

## Push record

Pushed under Leo's all-work-to-PRs directive by the coordinator's push lane
(lossy snapshot route, no merges, no workflow files, no cargo publish) —
see the push lane's addendum below once complete.
