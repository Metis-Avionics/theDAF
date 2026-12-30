"""Lane 5 invariant harness — bronze -> silver -> gold, full stop.

Standalone, stdlib-only. Takes any bronze/silver/gold dataset triple
(JSONL files of record dicts, the shape used by the mitred cycle packs)
and enforces Leo's ruling (2026-12-30):

  (a) every gold record names a silver parent hash that exists in silver;
  (b) gold input set is a subset of the silver output set, by record hash;
  (c) silver input set is a subset of the bronze output set, likewise;
  (d) violations are QUARANTINED (returned / written with reasons),
      never silently accepted and never silently dropped.

Plus the CI-evidence leg of the ruling's intent:

  (e) a CI-evidence gold record passes ONLY when its silver parent is
      distinctly typed as CI-evidence at the silver-record level
      (silver field `mode`/`silver_type`/`record_type` == "ci_evidence").
      Typing that exists only on the gold record, or only inside an
      untyped payload, does not satisfy this.

Record-hash conventions (covers both dataset generations found locally):
  - a record's own hash is its `content_hash` field when present, else
    sha256 over the canonical JSON of its payload (or of the record).
  - a gold record's silver parent is, in precedence order:
    `silver_parent_hash`, then `lineage.silver_hash`, then
    `lineage.silver_id` resolved against silver `silver_id`s, then —
    legacy 2026-12-29 shape only — the gold record's own `content_hash`
    when `lineage.bronze_hash` equals it (the original producer set the
    gold hash := the silver report record's hash). Legacy resolution is
    reported in the result (`parent_resolution`) so it is never hidden.
  - a silver record's bronze parent is `lineage.bronze_hash` when
    present, else its own `content_hash` (the cycle producer's silver
    keeps the bronze content hash).

Usage:
  python3 gold_lineage_validator.py --bronze B.jsonl --silver S.jsonl \
      --gold G.jsonl [--quarantine-out Q.jsonl] [--results-out R.json]
Exit code 0 iff no violations; 1 when any record is quarantined.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import sys
from pathlib import Path

CI_TYPES = {"ci_evidence", "ci_evidence_only", "ci-evidence"}


def sha(obj) -> str:
    return hashlib.sha256(
        json.dumps(obj, sort_keys=True, default=str).encode()).hexdigest()


def record_hash(rec: dict) -> str:
    if isinstance(rec.get("content_hash"), str):
        return rec["content_hash"]
    if "payload" in rec:
        return sha(rec["payload"])
    return sha(rec)


def silver_parent_ref(gold: dict) -> tuple[str | None, str]:
    """(parent hash/id, resolution method) for one gold record."""
    if isinstance(gold.get("silver_parent_hash"), str):
        return gold["silver_parent_hash"], "silver_parent_hash"
    lineage = gold.get("lineage") or {}
    if isinstance(lineage.get("silver_hash"), str):
        return lineage["silver_hash"], "lineage.silver_hash"
    if isinstance(lineage.get("silver_id"), str):
        return lineage["silver_id"], "lineage.silver_id"
    # Legacy 2026-12-29 cycle shape: gold.content_hash IS the silver
    # report record's content_hash, and lineage names only bronze_hash
    # (which the producer set to the same value). Resolvable, but the
    # parent is named as a *bronze* hash — reported, not hidden.
    if isinstance(lineage.get("bronze_hash"), str) and \
            lineage["bronze_hash"] == gold.get("content_hash"):
        return lineage["bronze_hash"], "legacy_content_hash_eq_bronze_hash"
    return None, "none"


def bronze_parent_ref(silver: dict) -> str | None:
    lineage = silver.get("lineage") or {}
    if isinstance(lineage.get("bronze_hash"), str):
        return lineage["bronze_hash"]
    if isinstance(silver.get("content_hash"), str):
        return silver["content_hash"]
    return None


def is_ci_gold(gold: dict, parent: dict | None) -> bool:
    mode = str(gold.get("mode", "")) + "|" + str(gold.get("gold_type", ""))
    if any(t in mode for t in CI_TYPES):
        return True
    if parent is not None:
        payload = parent.get("payload") or {}
        if isinstance(payload, dict) and "ci_evidence" in str(payload.get("mode", "")):
            return True
        if str(parent.get("mode", "")) in CI_TYPES:
            return True
    return False


def silver_distinctly_typed_ci(silver: dict) -> bool:
    for field in ("mode", "silver_type", "record_type"):
        if str(silver.get(field, "")) in CI_TYPES:
            return True
    return False


def validate(bronze: list[dict], silver: list[dict],
             gold: list[dict]) -> dict:
    """Returns {accepted_gold, quarantine, counts}. Quarantine entries
    carry the offending record plus `reason` and `leg`."""
    bronze_hashes = {record_hash(r) for r in bronze}
    silver_by_hash: dict[str, dict] = {}
    silver_by_id: dict[str, dict] = {}
    for rec in silver:
        silver_by_hash.setdefault(record_hash(rec), rec)
        if isinstance(rec.get("silver_id"), str):
            silver_by_id[rec["silver_id"]] = rec

    quarantine: list[dict] = []

    def hold(rec, leg, reason):
        quarantine.append({**rec, "_leg": leg, "_reason": reason})

    # (c) silver subset of bronze, by record hash.
    silver_orphans = 0
    for rec in silver:
        parent = bronze_parent_ref(rec)
        if parent is None:
            silver_orphans += 1
            hold(rec, "silver", "no_bronze_parent_named")
        elif parent not in bronze_hashes:
            silver_orphans += 1
            hold(rec, "silver", f"bronze_parent_absent:{parent[:16]}")

    # (a)+(b)+(e) gold subset of silver, by named parent hash.
    accepted = []
    resolutions: dict[str, int] = {}
    for rec in gold:
        ref, method = silver_parent_ref(rec)
        resolutions[method] = resolutions.get(method, 0) + 1
        if ref is None:
            hold(rec, "gold", "no_silver_parent_named")
            continue
        parent = silver_by_hash.get(ref) or silver_by_id.get(ref)
        if parent is None:
            # A parent hash that exists in bronze but not silver is the
            # bronze->gold direct bypass; anything else is orphan/tamper.
            reason = ("bronze_to_gold_direct_parent_is_bronze_not_silver"
                      if ref in bronze_hashes else
                      "silver_parent_absent_orphan_or_tampered")
            hold(rec, "gold", reason)
            continue
        if is_ci_gold(rec, parent) and not silver_distinctly_typed_ci(parent):
            hold(rec, "gold",
                 "ci_evidence_gold_silver_parent_not_distinctly_typed")
            continue
        accepted.append(rec)

    return {
        "accepted_gold": accepted,
        "quarantine": quarantine,
        "counts": {
            "bronze": len(bronze), "silver": len(silver), "gold": len(gold),
            "gold_accepted": len(accepted),
            "gold_quarantined": sum(1 for q in quarantine if q["_leg"] == "gold"),
            "silver_quarantined": silver_orphans,
            "parent_resolution": resolutions,
        },
    }


def load_jsonl(path: Path) -> list[dict]:
    return [json.loads(line) for line in
            path.read_text().splitlines() if line.strip()]


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--bronze", required=True)
    ap.add_argument("--silver", required=True)
    ap.add_argument("--gold", required=True)
    ap.add_argument("--quarantine-out")
    ap.add_argument("--results-out")
    args = ap.parse_args(argv)
    res = validate(load_jsonl(Path(args.bronze)),
                   load_jsonl(Path(args.silver)),
                   load_jsonl(Path(args.gold)))
    if args.quarantine_out:
        Path(args.quarantine_out).write_text(
            "\n".join(json.dumps(q, default=str) for q in res["quarantine"]))
    summary = {"counts": res["counts"],
               "quarantine_reasons": sorted(
                   f"{q['_leg']}:{q['_reason']}" for q in res["quarantine"])}
    if args.results_out:
        Path(args.results_out).write_text(json.dumps(summary, indent=1))
    print(json.dumps(summary, indent=1))
    return 0 if not res["quarantine"] else 1


if __name__ == "__main__":
    sys.exit(main())
