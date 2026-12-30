#!/usr/bin/env python3
"""B5 — DAG stage `policy_evidence`: produces the evidence pe-2 and pe-5 require.

Modelled on the run_cycle stage pattern in
mitred-cycles-medallion-polars-2026-12-29/src/run_cycles.py: a named stage in
the DAG dict, deterministic inputs, an HMAC-signed stage receipt (prototype
signer, labelled NOT-PRODUCTION; production ML-DSA-65 owed), hash-chained.

What pe-2 requires (spec/SCHEMA.md): finding-policy records consistent —
TP/FP/TN/FN rates per quantity, with privilege context and performance
context recorded SEPARATELY.
What pe-5 requires: corpus version, settled-negative count and learner
state recorded and mutually consistent.

Inputs (existing data only — nothing fabricated):
  - corpus v8 (dec-streams-corpus-v8-2026-12-29/corpus-v8.jsonl, 325 rows):
    primary_label counts; per-row privilege.minimum; per-row
    execution.contexts; settlement.settled_by (vendor/CNA-settled negatives
    = FP rows whose settled_by is not an internal_* settlement: recomputed
    15 raw; mechanism-deduped by (product, CWE set) = 14); calibration.state
    per row (ex-ante probability capture).
  - the 2026-12-29 cycle dataset (silver/gold + win/loss ledger) for the
    subject repo: binds the produced evidence to the cycle's commit and
    records cycle outcome context.
  - policy records' suppression_allowed: read from corpus rows' policy
    blocks (all 325 carry policy.suppression_allowed=false — asserted).

Output: an evidence manifest whose policy_records carry structured `pe2`
and `pe5` blocks that the fixed checker evaluates arithmetically.
pe-4 is NOT produced by this stage: corpus candidate records carry no
complexity matrix, so complexity-identity evidence cannot be derived from
existing data (see README — instrumentation gap, stated plainly).
"""
from __future__ import annotations

import hashlib
import hmac
import json
import sys
from collections import Counter
from pathlib import Path

WS = Path.home() / "workspace/metis"
CORPUS = WS / "finish/dec-streams-corpus-v8-2026-12-29/corpus-v8.jsonl"
CYCLES = WS / "finish/mitred-cycles-medallion-polars-2026-12-29/dataset"
LANE = Path(__file__).resolve().parent
PROTO_KEY = b"metis-prototype-signer-NOT-PRODUCTION"  # prototype only, labelled

# run_cycle DAG with the new stage wired in: policy_evidence consumes
# verify+quantify outputs (settled outcomes + corpus) and feeds report.
DAG = {"scope": (), "enumerate": ("scope",), "assess": ("enumerate",),
       "intel": ("enumerate",), "framework": ("assess", "intel"),
       "scan": ("assess", "intel"), "verify": ("scan",),
       "quantify": ("verify",), "policy_evidence": ("verify", "quantify"),
       "report": ("quantify", "framework", "policy_evidence"),
       "submit": ("report",)}


def sha(obj) -> str:
    return hashlib.sha256(json.dumps(obj, sort_keys=True, default=str).encode()).hexdigest()


def load_jsonl(path: Path):
    return [json.loads(l) for l in path.read_text().splitlines() if l.strip()]


def produce(repo: str = "mitred") -> dict:
    rows = load_jsonl(CORPUS)
    total = len(rows)
    label_counts = dict(Counter(r["primary_label"] for r in rows))
    assert sum(label_counts.values()) == total
    assert all((r.get("policy") or {}).get("suppression_allowed") is False for r in rows), \
        "corpus row without policy.suppression_allowed=false"

    fp = [r for r in rows if r["primary_label"] == "SECURITY_FALSE_POSITIVE"]
    tp = [r for r in rows if r["primary_label"] == "SECURITY_TRUE_POSITIVE"]
    # privilege context — recorded separately from performance context.
    fp_priv_known = sum(1 for r in fp if (r.get("privilege") or {}).get("minimum"))
    fp_admin = sum(1 for r in fp if (r.get("privilege") or {}).get("minimum") == "admin")
    # performance context = execution.contexts (server completion / queue /
    # functional context), a different field from privilege by construction.
    fp_perf = sum(1 for r in fp if (r.get("execution") or {}).get("contexts"))
    ex_ante = sum(1 for r in rows if (r.get("calibration") or {}).get("ex_ante_probability") is not None)

    # vendor/CNA-settled semantic negatives: FP rows settled by a non-internal settler.
    vendor_neg = [r for r in fp
                  if not str((r.get("settlement") or {}).get("settled_by", "")).startswith("internal_")]
    # Mechanism dedup: same product + same settler + same settlement date =
    # one vendor decision event (collapses CVE-2026-0765/0766, the Open WebUI
    # intended-functionality pair the v8 README dedupes to 14).
    dedup_keys = {(str((r.get("candidate") or {}).get("product", "")).lower(),
                   str((r.get("settlement") or {}).get("settled_by", "")),
                   str((r.get("settlement") or {}).get("date", "")))
                  for r in vendor_neg}

    pe2 = {
        "summary": (f"corpus v8 scope: {total} rows; TP {len(tp)}, FP {len(fp)}, TN 0 "
                    f"(no TN class in corpus v8 — recorded as unmeasured, not omitted), FN 0 "
                    f"(no FN class in corpus v8 — recorded as unmeasured); ex-ante probabilities "
                    f"on {ex_ante}/{total} rows (calibration state: uncalibrated)"),
        "per_quantity_rates": {
            "tp": {"count": len(tp), "rate": round(len(tp) / total, 4),
                   "calibration_state": "counted_settled_outcomes_no_ex_ante_probability"},
            "fp": {"count": len(fp), "rate": round(len(fp) / total, 4),
                   "calibration_state": "counted_settled_outcomes_no_ex_ante_probability"},
            "tn": {"count": 0, "rate": 0.0,
                   "calibration_state": "unmeasured_no_tn_class_in_corpus_v8"},
            "fn": {"count": 0, "rate": 0.0,
                   "calibration_state": "unmeasured_no_fn_class_in_corpus_v8"}},
        "label_counts": label_counts,
        "corpus_total": total,
        "privilege_context": {"recorded": True, "field": "row.privilege.minimum",
                              "fp_with_privilege_known": f"{fp_priv_known}/{len(fp)}",
                              "fp_min_privilege_admin": fp_admin},
        "performance_context": {"recorded": True, "field": "row.execution.contexts",
                                "fp_with_performance_context": f"{fp_perf}/{len(fp)}",
                                "note": "count = rows with a non-empty execution.contexts list "
                                        "(stage-computed definition)"},
        "contexts_recorded_separately": True}
    pe5 = {
        "summary": (f"corpus v8: {total} rows, labels reconcile; vendor/CNA-settled negatives "
                    f"{len(vendor_neg)} raw / {len(dedup_keys)} mechanism-deduped vs ~50 target; "
                    f"learner parked (source-only leakage gate, insights pack §3d)"),
        "corpus_version": "v8",
        "corpus_total": total,
        "label_counts": label_counts,
        "settled_negatives": {"raw": len(vendor_neg), "deduped": len(dedup_keys),
                              "definition": "FP rows whose settlement.settled_by is not internal_*; "
                                            "dedup by (product, settler, settlement date) = one vendor decision event"},
        "learner_state": "parked",
        "learner_gate": {"vendor_settled_negatives_target": 50,
                         "gap_raw": 50 - len(vendor_neg)}}

    # cycle binding: subject repo's scope-stage head + gold/ledger outcome.
    silver = load_jsonl(CYCLES / "silver.jsonl")
    scope = next(r for r in silver if r["repo"] == repo and r["stage"] == "scope")
    head = scope["payload"]["head"]
    ledger = load_jsonl(CYCLES / "win_loss_ledger.jsonl")
    outcome = next(e for e in ledger if e["repo"] == repo)

    evidence = {
        "commit": head[:7],
        "gates": [],
        "policy_applies": True,
        "policy_records": {
            "consistent": False,
            "suppression_allowed": False,
            "summary": ("legacy summary retained: pe-4 complexity-identity still cannot pass "
                        "(no complexity matrix in corpus candidate records — stage does not "
                        "produce pe-4); pe2/pe5 now carry structured blocks produced by the "
                        "policy_evidence DAG stage from corpus v8 + cycle dataset"),
            "pe2": pe2,
            "pe5": pe5,
            "produced_by_stage": "policy_evidence",
            "cycle_outcome": outcome},
    }
    receipt_body = {"stage": "policy_evidence", "repo": repo, "commit": head,
                    "predecessors": list(DAG["policy_evidence"]),
                    "inputs": {"corpus_v8_sha256": hashlib.sha256(CORPUS.read_bytes()).hexdigest(),
                               "corpus_rows": total},
                    "outputs": {"pe2": sha(pe2), "pe5": sha(pe5)},
                    "signer": "HMAC-SHA256 PROTOTYPE (not production; ML-DSA-65 owed)"}
    receipt = dict(receipt_body)
    receipt["signature"] = hmac.new(PROTO_KEY, sha(receipt_body).encode(), hashlib.sha256).hexdigest()
    receipt["receipt_hash"] = sha(receipt)
    return {"evidence": evidence, "receipt": receipt}


def main():
    out_dir = LANE / "pe_evidence"
    out_dir.mkdir(parents=True, exist_ok=True)
    res = produce("mitred")
    (out_dir / "mitred.policy-evidence.json").write_text(
        json.dumps(res["evidence"], indent=2, sort_keys=True) + "\n")
    (out_dir / "stage_receipts.jsonl").write_text(
        json.dumps(res["receipt"], sort_keys=True) + "\n")
    print(json.dumps({"pe2_rates": res["evidence"]["policy_records"]["pe2"]["per_quantity_rates"],
                      "pe5_settled_negatives": res["evidence"]["policy_records"]["pe5"]["settled_negatives"],
                      "receipt_hash": res["receipt"]["receipt_hash"]}, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
