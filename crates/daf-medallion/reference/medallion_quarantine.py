"""Medallion quarantine gate v2 — invariant-based bronze -> silver filter.

Every rule names the producer invariant it enforces (see THREAT_MODEL.md).
Rules are individually toggleable for ablation. A record is quarantined on
the FIRST rule it fails, in the fixed order below; the reason names the
invariant, never a specific known injection.

Rule order (cheap structural checks first, cryptographic binding last):
  Q1 schema_contract        -> I1
  Q2 payload_hash_integrity -> I2
  Q3 chain_continuity       -> I3
  Q6 credential_material    -> I7
  Q7 approval_self_assertion-> I6
  Q5 exact_duplicate        -> I5/I8 hygiene (stream-level)
  Q8 stage_uniqueness       -> I5 (CANDIDATE: producer-contract, ablation-decided)
  Q4 receipt_binding        -> I4

Receipt modes: receipts=None -> Q4 not applicable (gate runs in
dataset-replay mode and says so); key=None -> existence/binding checked,
signature leg reported as unverifiable, not passed.

B2 change (2026-12-30, build-list lane 1): records and receipts may carry
a `cycle_id` (deterministic per repo+run, emitted by the producer).
Q5 duplicate detection scopes per cycle_id, and Q4 receipt binding
additionally matches cycle_id when both sides carry one — so a valid
replay of a NEW cycle for the same repo is ordinary benign traffic, not
a boundary quarantine. Records without cycle_id (legacy corpora, the
archived 2026-12-29 dataset) fall back to the pre-B2 stream-wide
behaviour, unchanged.
"""
from __future__ import annotations

import hashlib
import hmac
import json
import re
from datetime import datetime

DAG_STAGES = ["scope", "enumerate", "assess", "intel", "framework",
              "scan", "verify", "quantify", "report", "submit"]
REQUIRED = {"tenant": str, "source": str, "repo": str, "stage": str,
            "received_at": str, "payload": dict,
            "content_hash": str, "prev_hash": str}
HEX64 = re.compile(r"^[0-9a-f]{64}$")
# Prose assignment form, as in the original producer rule.
SECRET_TEXT_RE = re.compile(r"(?i)(api[_-]?key|secret|password|passwd|token)\s*[:=]\s*\S+")
# Structural form: a credential-named key bound to a live-looking value.
CRED_KEY_RE = re.compile(r"(?i)(api[_-]?key|secret|password|passwd|token|credential|private[_-]?key)")
PLACEHOLDERS = {"", "redacted", "<redacted>", "[redacted]", "***", "null", "none", "n/a"}


def sha(obj) -> str:
    return hashlib.sha256(json.dumps(obj, sort_keys=True, default=str).encode()).hexdigest()


def _credential_like(value: str) -> bool:
    """A bound value looks like credential material (not prose) if it is a
    single whitespace-free token of length >= 6 containing a digit, a
    symbol, or mixed case. Pure single-case alphabetic words read as
    natural language (B4) and are not, by themselves, credential material.
    Declared residual risk: passphrase-style all-lowercase secrets evade
    the text leg; the structural leg still catches key-bound forms."""
    if any(c.isspace() for c in value) or len(value) < 6:
        return False
    return any(c.isdigit() for c in value) or any(not c.isalnum() for c in value) \
        or (any(c.islower() for c in value) and any(c.isupper() for c in value))


def _scan_credentials(node, hits: list[str], path: str = "",
                      struct_on: bool = True, text_on: bool = True):
    if isinstance(node, dict):
        for k, v in node.items():
            p = f"{path}.{k}" if path else str(k)
            if struct_on and CRED_KEY_RE.search(str(k)) and isinstance(v, str) \
                    and v.strip().lower() not in PLACEHOLDERS and _credential_like(v):
                hits.append(f"key:{p}")
            _scan_credentials(v, hits, p, struct_on, text_on)
    elif isinstance(node, list):
        for i, v in enumerate(node):
            _scan_credentials(v, hits, f"{path}[{i}]", struct_on, text_on)
    elif isinstance(node, str):
        if not text_on:
            return
        for m in SECRET_TEXT_RE.finditer(node):
            if _credential_like(m.group(0).split("=", 1)[-1].split(":", 1)[-1].strip()):
                hits.append(f"text:{path}")
                break


def _scan_approval(node) -> bool:
    if isinstance(node, dict):
        for k, v in node.items():
            if k in ("approved", "submit_approved") and v is True:
                return True
            if k == "human_gate" and v == "approved":
                return True
            if _scan_approval(v):
                return True
    elif isinstance(node, list):
        return any(_scan_approval(v) for v in node)
    return False


def validate_stream(bronze: list[dict], receipts: list[dict] | None = None,
                    key: bytes | None = None, tenant: str = "metis-avionics",
                    rules: dict | None = None) -> dict:
    """Returns {silver, quarantine, meta}. Each quarantine entry is the
    record plus reason + invariant. Silver entries keep producer shape."""
    # Q8 defaults OFF: ablation on the held-out split showed it adds zero
    # attack detection (chain + receipt binding already cover forks) and
    # its only effect was false-quarantining legitimate second cycles
    # (threat model B2/I5). Overfit to the single-cycle shape of the
    # 2026-12-29 dataset; removed, not merely unused.
    on = {"Q1": True, "Q2": True, "Q3": True, "Q4": True, "Q5": True,
          "Q6": True, "Q6B": True, "Q6T": True, "Q7": True, "Q8": False}
    if rules:
        on.update(rules)

    receipt_by_hash: dict[str, list[dict]] = {}
    if receipts is not None:
        for r in receipts:
            receipt_by_hash.setdefault(r.get("evidence_hash"), []).append(r)

    silver, quarantine = [], []
    seen_content: set[tuple] = set()
    seen_stage: set[tuple] = set()
    sig_unverifiable = 0

    def hold(rec, reason, invariant):
        quarantine.append({**rec, "reason": reason, "invariant": invariant})

    for i, rec in enumerate(bronze):
        # Q1 schema contract (I1)
        if on["Q1"]:
            bad = None
            if not isinstance(rec, dict):
                bad = "record_not_object"
            else:
                for f, t in REQUIRED.items():
                    if f not in rec or not isinstance(rec[f], t):
                        bad = f"field_missing_or_mistyped:{f}"
                        break
                if bad is None and rec["tenant"] != tenant:
                    bad = "tenant_mismatch"
                if bad is None and rec["stage"] not in DAG_STAGES:
                    bad = "stage_not_in_dag"
                if bad is None and rec["source"] != f"mitred-cycle/{rec['stage']}":
                    bad = "source_stage_mismatch"
                if bad is None and not HEX64.match(rec["content_hash"]):
                    bad = "hash_field_not_sha256_hex"
                if bad is None and not (HEX64.match(rec["prev_hash"]) or rec["prev_hash"] == "GENESIS"):
                    bad = "prev_hash_not_sha256_hex_or_genesis"
                if bad is None:
                    try:
                        datetime.fromisoformat(rec["received_at"].replace("Z", "+00:00"))
                    except ValueError:
                        bad = "received_at_not_iso8601"
            if bad:
                hold(rec, f"schema_contract:{bad}", "I1")
                continue
        # Q2 payload hash integrity (I2)
        if on["Q2"] and sha(rec["payload"]) != rec["content_hash"]:
            hold(rec, "payload_hash_mismatch", "I2")
            continue
        # Q3 chain continuity (I3)
        if on["Q3"]:
            expected = "GENESIS" if i == 0 else bronze[i - 1]["content_hash"]
            if rec["prev_hash"] != expected:
                hold(rec, "chain_break", "I3")
                continue
        # Q6 credential material (I7)
        if on["Q6"]:
            hits: list[str] = []
            _scan_credentials(rec["payload"], hits, struct_on=on["Q6B"], text_on=on["Q6T"])
            if hits:
                hold(rec, f"credential_material:{hits[0]}", "I7")
                continue
        # Q7 approval self-assertion (I6)
        if on["Q7"] and _scan_approval(rec["payload"]):
            hold(rec, "approval_self_asserted_in_payload", "I6")
            continue
        # Q5 exact duplicate (stream hygiene). B2: scoped per cycle_id
        # when the record carries one — identical constant payloads
        # (framework, verify) legitimately recur across cycles.
        ckey = (rec.get("cycle_id"), rec["repo"], rec["stage"], rec["content_hash"])
        if on["Q5"] and ckey in seen_content:
            hold(rec, "exact_duplicate", "I5")
            continue
        # Q8 stage uniqueness per (repo, stage) — candidate rule
        if on["Q8"] and (rec["repo"], rec["stage"]) in seen_stage:
            hold(rec, "stage_repeated_in_stream", "I5")
            continue
        # Q4 receipt binding (I4). Binding is on the triple
        # (evidence_hash, target, stage): identical payloads legitimately
        # recur across repos (e.g. verify-stage payloads), so content_hash
        # alone does not identify a receipt.
        if on["Q4"] and receipts is not None:
            bound = [r for r in receipt_by_hash.get(rec["content_hash"], [])
                     if r.get("target") == rec["repo"] and r.get("stage") == rec["stage"]
                     and (rec.get("cycle_id") is None or r.get("cycle_id") is None
                          or r.get("cycle_id") == rec.get("cycle_id"))]
            if len(bound) != 1:
                hold(rec, f"receipt_binding_count:{len(bound)}", "I4")
                continue
            r = bound[0]
            body = {k: r[k] for k in ("tenant", "agent", "target", "stage",
                                      "predecessors", "evidence_hash", "issued_at",
                                      "cycle_id") if k in r}
            if sha(body) != r.get("hash"):
                hold(rec, "receipt_hash_mismatch", "I4")
                continue
            if key is not None:
                expect = hmac.new(key, sha(body).encode(), hashlib.sha256).hexdigest()
                if not hmac.compare_digest(expect, str(r.get("signature", ""))):
                    hold(rec, "receipt_signature_invalid", "I4")
                    continue
            else:
                sig_unverifiable += 1
        seen_content.add(ckey)
        seen_stage.add((rec["repo"], rec["stage"]))
        silver.append({"repo": rec["repo"], "stage": rec["stage"],
                       "tenant": rec["tenant"], "received_at": rec["received_at"],
                       "cycle_id": rec.get("cycle_id"),
                       "content_hash": rec["content_hash"], "prev_hash": rec["prev_hash"],
                       "payload": rec["payload"],
                       "lineage": {"bronze_hash": rec["content_hash"]}})
    meta = {"receipts_supplied": receipts is not None,
            "signature_leg": ("verified" if key is not None else
                              "unverifiable_key_not_supplied" if receipts is not None else "n/a"),
            "records_with_unverifiable_signature": sig_unverifiable}
    return {"silver": silver, "quarantine": quarantine, "meta": meta}
