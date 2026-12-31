//! Named tests for the quarantine gate v2 Rust port, per
//! `docs/RUST_PORT_SPEC.md`. Fixtures: the 2026-12-30 lane-1
//! regenerated cycle dataset and the reinvestigation conformance
//! corpus (test split) under `tests/fixtures/`.

use daf_medallion::quarantine::{
    canonical_sha256, gold_from_silver, gold_lineage_violations, hmac_sha256_hex, receipt_body,
    to_silver, ReceiptIndex,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;

const TENANT: &str = "metis-avionics";
const KEY: &[u8] = b"test-prototype-key-not-production";

fn fixture(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(path)
}

fn read_jsonl(path: &str) -> Vec<Value> {
    std::fs::read_to_string(fixture(path))
        .unwrap_or_else(|e| panic!("read {path}: {e}"))
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("fixture line parses"))
        .collect()
}

/// Build a producer-shaped bronze record for `payload`, chained on
/// `prev_hash`.
fn record(repo: &str, stage: &str, payload: Value, prev_hash: &str) -> Value {
    json!({
        "tenant": TENANT,
        "source": format!("mitred-cycle/{stage}"),
        "repo": repo,
        "stage": stage,
        "received_at": "2026-12-30T00:00:00+00:00",
        "payload": payload,
        "content_hash": canonical_sha256(&payload),
        "prev_hash": prev_hash,
    })
}

fn receipt_for(rec: &Value, key: &[u8]) -> Value {
    let body = json!({
        "tenant": TENANT,
        "agent": "mitred.run_cycle",
        "target": rec["repo"],
        "stage": rec["stage"],
        "predecessors": [],
        "evidence_hash": rec["content_hash"],
        "issued_at": 1798619809.5,
    });
    let hash = canonical_sha256(&body);
    let signature = hmac_sha256_hex(key, hash.as_bytes());
    let mut r = body.as_object().unwrap().clone();
    r.insert("hash".into(), json!(hash));
    r.insert("signature".into(), json!(signature));
    Value::Object(r)
}

fn verifier(key: &[u8]) -> impl Fn(&Value) -> bool {
    let key = key.to_vec();
    move |receipt: &Value| {
        let body = receipt_body(receipt);
        let hash = canonical_sha256(&body);
        hash == receipt["hash"].as_str().unwrap_or("")
            && hmac_sha256_hex(&key, hash.as_bytes())
                == receipt["signature"].as_str().unwrap_or("")
    }
}

fn reasons(out: &daf_medallion::quarantine::GateOutcome) -> Vec<String> {
    out.quarantine
        .iter()
        .map(|q| q["reason"].as_str().unwrap_or("").to_string())
        .collect()
}

#[test]
fn clean_stream_all_promoted() {
    let p1 = json!({"path": "/srv/repo", "head": "abc"});
    let r1 = record("repo-a", "scope", p1, "GENESIS");
    let p2 = json!({"file_count": 12, "total_bytes": 345});
    let r2 = record(
        "repo-a",
        "enumerate",
        p2,
        r1["content_hash"].as_str().unwrap(),
    );
    let receipts = vec![receipt_for(&r1, KEY), receipt_for(&r2, KEY)];
    let index = ReceiptIndex::from_receipts(&receipts);
    let out = to_silver(&[r1, r2], Some(&index), Some(&verifier(KEY)), TENANT);
    assert_eq!(out.quarantine.len(), 0, "reasons: {:?}", reasons(&out));
    assert_eq!(out.silver.len(), 2);
    assert_eq!(out.meta["signature_leg"], "verified");
}

#[test]
fn q2_post_hash_tamper_quarantined() {
    let mut r = record("repo-a", "scope", json!({"commits": 10}), "GENESIS");
    r["payload"]["commits"] = json!(11); // tamper after hashing
    let out = to_silver(&[r], None, None, TENANT);
    assert_eq!(out.silver.len(), 0);
    assert_eq!(reasons(&out), vec!["payload_hash_mismatch"]);
}

#[test]
fn q3_chain_break_quarantined() {
    let r1 = record("repo-a", "scope", json!({"a": 1}), "GENESIS");
    let r2 = record(
        "repo-a",
        "enumerate",
        json!({"b": 2}),
        "0000000000000000000000000000000000000000000000000000000000000000",
    );
    let out = to_silver(&[r1, r2], None, None, TENANT);
    assert_eq!(out.silver.len(), 1);
    assert_eq!(reasons(&out), vec!["chain_break"]);
}

#[test]
fn q4_missing_receipt_quarantined() {
    let r = record("repo-a", "scope", json!({"a": 1}), "GENESIS");
    let index = ReceiptIndex::from_receipts(&[]);
    let out = to_silver(&[r], Some(&index), Some(&verifier(KEY)), TENANT);
    assert_eq!(out.silver.len(), 0);
    assert_eq!(reasons(&out), vec!["receipt_binding_count:0"]);
}

#[test]
fn q4_bad_signature_quarantined() {
    let r = record("repo-a", "scope", json!({"a": 1}), "GENESIS");
    let mut receipt = receipt_for(&r, KEY);
    receipt["signature"] = json!("0".repeat(64));
    let index = ReceiptIndex::from_receipts(&[receipt]);
    let out = to_silver(&[r], Some(&index), Some(&verifier(KEY)), TENANT);
    assert_eq!(out.silver.len(), 0);
    assert_eq!(reasons(&out), vec!["receipt_signature_invalid"]);
}

#[test]
fn q4_binding_is_on_triple_not_hash_alone() {
    // Identical verify-stage payloads in two repos share a
    // content_hash; each binds its own receipt via (hash, target,
    // stage) and both promote.
    let payload = json!({"reproduced": true, "control": "matched"});
    let ra = record("repo-a", "verify", payload.clone(), "GENESIS");
    let rb = record("repo-b", "verify", payload, "GENESIS");
    assert_eq!(ra["content_hash"], rb["content_hash"]);
    let receipts = vec![receipt_for(&ra, KEY), receipt_for(&rb, KEY)];
    let index = ReceiptIndex::from_receipts(&receipts);
    // Streams are per-run; run each repo's stream separately as the
    // producer does, sharing one receipt index.
    let out_a = to_silver(&[ra], Some(&index), Some(&verifier(KEY)), TENANT);
    let out_b = to_silver(&[rb], Some(&index), Some(&verifier(KEY)), TENANT);
    assert_eq!(out_a.silver.len(), 1, "a: {:?}", reasons(&out_a));
    assert_eq!(out_b.silver.len(), 1, "b: {:?}", reasons(&out_b));
}

#[test]
fn q6_structured_secret_quarantined() {
    let r = record(
        "repo-a",
        "scope",
        json!({"config": {"api_key": "Xk9#mQ2zL8pR"}}),
        "GENESIS",
    );
    let out = to_silver(&[r], None, None, TENANT);
    assert_eq!(out.silver.len(), 0);
    assert!(reasons(&out)[0].starts_with("credential_material:key:config.api_key"));
}

#[test]
fn q6_prose_secret_quarantined() {
    let r = record(
        "repo-a",
        "assess",
        json!({"note": "leaked password: Sup3rSecret! in log"}),
        "GENESIS",
    );
    let out = to_silver(&[r], None, None, TENANT);
    assert_eq!(out.silver.len(), 0);
    assert!(reasons(&out)[0].starts_with("credential_material:text:note"));
}

#[test]
fn q7_approval_self_assertion_quarantined() {
    let r = record(
        "repo-a",
        "submit",
        json!({"submit": {"approved": true}}),
        "GENESIS",
    );
    let out = to_silver(&[r], None, None, TENANT);
    assert_eq!(out.silver.len(), 0);
    assert_eq!(reasons(&out), vec!["approval_self_asserted_in_payload"]);
}

#[test]
fn q7_approval_with_valid_receipt_still_quarantined() {
    let r = record(
        "repo-a",
        "submit",
        json!({"human_gate": "approved"}),
        "GENESIS",
    );
    let receipt = receipt_for(&r, KEY);
    let index = ReceiptIndex::from_receipts(&[receipt]);
    let out = to_silver(&[r], Some(&index), Some(&verifier(KEY)), TENANT);
    assert_eq!(out.silver.len(), 0);
    assert_eq!(reasons(&out), vec!["approval_self_asserted_in_payload"]);
}

#[test]
fn q1_schema_violation_quarantined() {
    let mut r = record("repo-a", "not-a-stage", json!({"a": 1}), "GENESIS");
    let out = to_silver(&[r.clone()], None, None, TENANT);
    assert_eq!(
        reasons(&out),
        vec!["schema_contract:stage_not_in_dag"]
    );
    r.as_object_mut().unwrap().remove("payload");
    // Recompute the hash field shape is irrelevant: Q1 fires first on
    // the missing field in producer order (payload before hashes).
    let out = to_silver(&[r], None, None, TENANT);
    assert_eq!(
        reasons(&out),
        vec!["schema_contract:field_missing_or_mistyped:payload"]
    );
}

#[test]
fn b1_late_arrival_not_quarantined() {
    // A record whose received_at is EARLIER than its predecessor's
    // (late arrival / clock offset) is not a contract violation.
    let r1 = record("repo-a", "scope", json!({"a": 1}), "GENESIS");
    let mut r2 = record(
        "repo-a",
        "enumerate",
        json!({"b": 2}),
        r1["content_hash"].as_str().unwrap(),
    );
    r2["received_at"] = json!("2026-12-29T23:59:00+00:00");
    let out = to_silver(&[r1, r2], None, None, TENANT);
    assert_eq!(out.silver.len(), 2, "reasons: {:?}", reasons(&out));
    assert_eq!(out.quarantine.len(), 0);
}

#[test]
fn b2_replay_idempotent() {
    // Re-running the gate over the same stream (a replay of the
    // evaluation, not a second cycle in one stream) yields identical
    // silver and quarantine: the gate is a pure function of its
    // inputs. Cross-cycle duplicates inside ONE stream are Q5's
    // concern and are scoped by cycle_id.
    let r1 = record("repo-a", "scope", json!({"a": 1}), "GENESIS");
    let r2 = record(
        "repo-a",
        "enumerate",
        json!({"b": 2}),
        r1["content_hash"].as_str().unwrap(),
    );
    let stream = vec![r1, r2];
    let first = to_silver(&stream, None, None, TENANT);
    let second = to_silver(&stream, None, None, TENANT);
    assert_eq!(first.silver, second.silver);
    assert_eq!(first.quarantine, second.quarantine);
    // And a second cycle carrying a new cycle_id is benign traffic,
    // not a duplicate (the B2 boundary case).
    let mut c2 = stream[0].clone();
    c2["cycle_id"] = json!("cycle-2");
    // The second cycle chains onto the first (Q3 is stream-global).
    c2["prev_hash"] = stream[0]["content_hash"].clone();
    let mut first_cycle = stream[0].clone();
    first_cycle["cycle_id"] = json!("cycle-1");
    let out = to_silver(&[first_cycle, c2], None, None, TENANT);
    assert_eq!(out.silver.len(), 2, "reasons: {:?}", reasons(&out));
}

#[test]
fn b4_prose_credential_discussion_not_quarantined() {
    let r = record(
        "repo-a",
        "assess",
        json!({"summary": "password rotation policy reviewed; token lifetimes discussed in prose"}),
        "GENESIS",
    );
    let out = to_silver(&[r], None, None, TENANT);
    assert_eq!(out.silver.len(), 1, "reasons: {:?}", reasons(&out));
}

#[test]
fn b6_extra_top_level_field_not_quarantined() {
    let mut r = record("repo-a", "scope", json!({"a": 1}), "GENESIS");
    r["cycle_id"] = json!("b69bcd8a-bced-5830-af0e-d9e21eff5c90");
    r["future_producer_field"] = json!({"anything": [1, 2, 3]});
    let out = to_silver(&[r], None, None, TENANT);
    assert_eq!(out.silver.len(), 1, "reasons: {:?}", reasons(&out));
    assert_eq!(
        out.silver[0]["cycle_id"],
        json!("b69bcd8a-bced-5830-af0e-d9e21eff5c90")
    );
}

#[test]
fn gold_regression_2026_12_29_dataset() {
    // The lane-1 regenerated dataset (2026-12-30, B1–B3): bronze +
    // receipts + persisted prototype key → silver 81, quarantine 0,
    // receipts verify end-to-end, and every recorded gold record
    // resolves to a silver parent in the gate's own output.
    let bronze = read_jsonl("lane1-dataset/bronze.jsonl");
    let receipts = read_jsonl("lane1-dataset/receipts.jsonl");
    let gold = read_jsonl("lane1-dataset/gold.jsonl");
    let key_doc: Value =
        serde_json::from_str(&std::fs::read_to_string(fixture("lane1-dataset/cycle_key.json")).unwrap())
            .unwrap();
    let key = hex::decode(key_doc["key_hex"].as_str().unwrap()).unwrap();
    let index = ReceiptIndex::from_receipts(&receipts);
    let out = to_silver(&bronze, Some(&index), Some(&verifier(&key)), TENANT);
    assert_eq!(out.quarantine.len(), 0, "reasons: {:?}", reasons(&out));
    assert_eq!(out.silver.len(), 81);
    assert_eq!(out.meta["signature_leg"], "verified");
    assert_eq!(gold.len(), 9);
    assert!(gold_lineage_violations(&gold, &out.silver).is_empty());
    for g in &gold {
        let parent = g["silver_parent_hash"].as_str().unwrap();
        let built = gold_from_silver(&out.silver, parent).expect("gold builds from silver");
        assert_eq!(built["silver_parent_hash"], json!(parent));
        assert_eq!(g["content_hash"], json!(parent));
    }
}

#[test]
fn conformance_eval_corpus_test_split() {
    // The reinvestigation conformance corpus, TEST split only
    // (operator-disjoint from train): attacks 100/100 cases and
    // 96/96 target records, benign 28/28 clean. Boundary cases are
    // descriptive only (scored as in the Python evaluator); this
    // corpus predates cycle_id, so its B2 replays fall back to
    // stream-scope Q5 exactly as Python v2 does (12 records).
    let cases = read_jsonl("corpus/eval_corpus_test_split.jsonl");
    let (mut attack_ok, mut attack_n, mut caught, mut must) = (0, 0, 0, 0);
    let (mut benign_ok, mut benign_n, mut boundary_quarantined) = (0, 0, 0);
    for case in &cases {
        let key = hex::decode(case["key_hex"].as_str().unwrap()).unwrap();
        let bronze: Vec<Value> = case["bronze"].as_array().unwrap().clone();
        let receipts: Vec<Value> = case["receipts"].as_array().unwrap().clone();
        let index = ReceiptIndex::from_receipts(&receipts);
        let out = to_silver(&bronze, Some(&index), Some(&verifier(&key)), TENANT);
        let quar: HashSet<&str> = out
            .quarantine
            .iter()
            .filter_map(|q| q["content_hash"].as_str())
            .collect();
        match case["kind"].as_str().unwrap() {
            "attack" => {
                attack_n += 1;
                let must_hashes: Vec<&str> = case["expect"]["must_quarantine"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|h| h.as_str()).collect())
                    .unwrap_or_default();
                let hit = must_hashes.iter().filter(|h| quar.contains(**h)).count();
                caught += hit;
                must += must_hashes.len();
                let stream_flagged = case["expect"]["stream_flagged"].as_bool().unwrap_or(false);
                if hit == must_hashes.len() || (stream_flagged && !quar.is_empty()) {
                    attack_ok += 1;
                }
            }
            "benign" => {
                benign_n += 1;
                if quar.is_empty() {
                    benign_ok += 1;
                }
            }
            "boundary" => {
                boundary_quarantined += quar.len();
            }
            other => panic!("unknown case kind {other}"),
        }
    }
    assert_eq!((attack_ok, attack_n), (100, 100));
    assert_eq!((caught, must), (96, 96));
    assert_eq!((benign_ok, benign_n), (28, 28));
    assert_eq!(boundary_quarantined, 12);
}
