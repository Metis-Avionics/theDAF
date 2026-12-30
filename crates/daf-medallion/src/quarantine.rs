//! Quarantine gate v2 — invariant-based bronze → silver filter.
//!
//! Rust port of the validated Python reference implementation
//! (`reference/medallion_quarantine.py` in this crate, itself the
//! reinvestigation gate `quarantine.py` plus the B2 `cycle_id` change).
//! Behaviour is pinned by `tests/quarantine.rs`, including the
//! cross-language conformance corpus and the 2026-12-30 lane-1 dataset
//! regression. The port spec is `docs/RUST_PORT_SPEC.md`; the threat
//! model is `docs/THREAT_MODEL.md`.
//!
//! Every rule names the producer invariant it enforces. A record is
//! quarantined on the FIRST rule it fails, in the fixed order below;
//! the reason names the invariant, never a specific known injection.
//!
//! | Rule | Invariant |
//! |---|---|
//! | Q1 schema_contract | I1 |
//! | Q2 payload_hash_integrity | I2 |
//! | Q3 chain_continuity | I3 |
//! | Q6 credential_material | I7 |
//! | Q7 approval_self_assertion | I6 |
//! | Q5 exact_duplicate (scoped per `cycle_id` when present) | I5 |
//! | Q4 receipt_binding (triple: evidence_hash, target, stage) | I4 |
//!
//! Q8 stage-uniqueness is NOT ported: ablation on the held-out split
//! showed zero marginal detection and false quarantines of legitimate
//! second cycles — removed as overfit, not merely unused.
//!
//! Receipt modes mirror the reference: `receipts: None` → Q4 not
//! applicable (dataset-replay mode, and the outcome says so);
//! `verify_sig: None` → existence/binding checked, signature leg
//! reported `unverifiable_key_not_supplied`, never passed.
//!
//! Canonicalisation is byte-compatible with Python
//! `json.dumps(obj, sort_keys=True)` (the producer's `sha()`), so
//! hashes computed here match the Python gate's on the shared corpus;
//! the conformance test is the cross-language proof.
//!
//! **Parsing requirement (found by the gold-regression test):**
//! bronze/receipt JSON must be parsed with serde_json's
//! `float_roundtrip` feature enabled. The default parser is off by
//! 1 ULP on some producer timestamps (e.g. `1798619809.8098779`
//! parses to a double 1 ULP above Python's), which silently breaks
//! Q4 receipt-hash verification on real datasets. This crate's
//! manifest enables the feature for that reason.

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

/// DAG stages a cycle record may belong to (producer contract, I1).
pub const DAG_STAGES: &[&str] = &[
    "scope",
    "enumerate",
    "assess",
    "intel",
    "framework",
    "scan",
    "verify",
    "quantify",
    "report",
    "submit",
];

const PLACEHOLDERS: &[&str] = &[
    "",
    "redacted",
    "<redacted>",
    "[redacted]",
    "***",
    "null",
    "none",
    "n/a",
];

const RECEIPT_BODY_KEYS: &[&str] = &[
    "tenant",
    "agent",
    "target",
    "stage",
    "predecessors",
    "evidence_hash",
    "issued_at",
    "cycle_id",
];

// ---------------------------------------------------------------------------
// Canonical JSON (Python `json.dumps(..., sort_keys=True)` byte-compatible)
// ---------------------------------------------------------------------------

fn escape_py_string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if ('\u{20}'..='\u{7e}').contains(&c) => out.push(c),
            c if (c as u32) <= 0xffff => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => {
                // Astral plane: Python emits a UTF-16 surrogate pair.
                let n = c as u32 - 0x10000;
                out.push_str(&format!(
                    "\\u{:04x}\\u{:04x}",
                    0xd800 + (n >> 10),
                    0xdc00 + (n & 0x3ff)
                ));
            }
        }
    }
    out.push('"');
}

/// Python `repr()` of a float: shortest round-trip digits (Rust's
/// `{:e}` is also shortest round-trip), fixed notation for decimal
/// exponents in `[-4, 16)`, scientific otherwise.
fn py_float_repr(f: f64) -> String {
    if f.is_nan() {
        return "NaN".to_string();
    }
    if f.is_infinite() {
        return if f > 0.0 {
            "Infinity".to_string()
        } else {
            "-Infinity".to_string()
        };
    }
    if f == 0.0 {
        return if f.is_sign_negative() {
            "-0.0".to_string()
        } else {
            "0.0".to_string()
        };
    }
    let sci = format!("{:e}", f); // e.g. "-1.7986198098098779e9", "5e-1"
    let (mantissa, exp) = sci.split_once('e').expect("LowerExp always has e");
    let exp10: i32 = exp.parse().expect("exponent parses");
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa
        .trim_start_matches('-')
        .chars()
        .filter(|c| *c != '.')
        .collect();
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if (-4..16).contains(&exp10) {
        let point = exp10 + 1; // digits before the decimal point
        if point >= digits.len() as i32 {
            out.push_str(&digits);
            for _ in 0..(point - digits.len() as i32) {
                out.push('0');
            }
            out.push_str(".0");
        } else if point > 0 {
            let p = point as usize;
            out.push_str(&digits[..p]);
            out.push('.');
            out.push_str(&digits[p..]);
        } else {
            out.push_str("0.");
            for _ in 0..(-point) {
                out.push('0');
            }
            out.push_str(&digits);
        }
    } else {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        out.push(if exp10 < 0 { '-' } else { '+' });
        out.push_str(&format!("{:02}", exp10.abs()));
    }
    out
}

/// Serialise a JSON value exactly as Python
/// `json.dumps(value, sort_keys=True)` would (default separators,
/// `ensure_ascii=True`).
pub fn canonical(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                out.push_str(&i.to_string());
            } else if let Some(u) = n.as_u64() {
                out.push_str(&u.to_string());
            } else if let Some(f) = n.as_f64() {
                out.push_str(&py_float_repr(f));
            }
        }
        Value::String(s) => escape_py_string(s, out),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, key) in keys.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                escape_py_string(key, out);
                out.push_str(": ");
                write_canonical(&map[*key], out);
            }
            out.push('}');
        }
    }
}

/// The producer's `sha()`: SHA-256 hex of the canonical serialisation.
pub fn canonical_sha256(value: &Value) -> String {
    let mut hasher = Sha256::new();
    hasher.update(canonical(value).as_bytes());
    hex::encode(hasher.finalize())
}

/// HMAC-SHA256 hex — the prototype signer's primitive (production
/// receipts are ML-DSA-65; see `docs/CYCLE_SCHEMA_AND_KEYS.md`).
pub fn hmac_sha256_hex(key: &[u8], message: &[u8]) -> String {
    const BLOCK: usize = 64;
    let mut key_block = [0u8; BLOCK];
    if key.len() > BLOCK {
        let mut h = Sha256::new();
        h.update(key);
        key_block[..32].copy_from_slice(&h.finalize());
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0u8; BLOCK];
    let mut opad = [0u8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] = key_block[i] ^ 0x36;
        opad[i] = key_block[i] ^ 0x5c;
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(message);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    hex::encode(outer.finalize())
}

/// The receipt body whose canonical hash is the receipt's `hash`
/// field: the named keys only, when present (producer contract).
pub fn receipt_body(receipt: &Value) -> Value {
    let mut body = Map::new();
    if let Some(obj) = receipt.as_object() {
        for key in RECEIPT_BODY_KEYS {
            if let Some(v) = obj.get(*key) {
                body.insert((*key).to_string(), v.clone());
            }
        }
    }
    Value::Object(body)
}

// ---------------------------------------------------------------------------
// Rule helpers
// ---------------------------------------------------------------------------

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// Structural ISO-8601 validation matching the producer's acceptance
/// shape (`datetime.fromisoformat` after `Z` → `+00:00`): a date, an
/// optional time with optional fraction, an optional UTC offset.
fn is_iso8601(s: &str) -> bool {
    let bytes = s.as_bytes();
    let digits = |r: &[u8]| r.iter().all(|b| b.is_ascii_digit());
    if bytes.len() < 10
        || !digits(&bytes[0..4])
        || bytes[4] != b'-'
        || !digits(&bytes[5..7])
        || bytes[7] != b'-'
        || !digits(&bytes[8..10])
    {
        return false;
    }
    let month: u32 = s[5..7].parse().unwrap_or(0);
    let day: u32 = s[8..10].parse().unwrap_or(0);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return false;
    }
    if bytes.len() == 10 {
        return true; // date-only is valid ISO-8601 / fromisoformat
    }
    if bytes[10] != b'T' && bytes[10] != b' ' {
        return false;
    }
    let time = &s[11..];
    let tb = time.as_bytes();
    if tb.len() < 8
        || !digits(&tb[0..2])
        || tb[2] != b':'
        || !digits(&tb[3..5])
        || tb[5] != b':'
        || !digits(&tb[6..8])
    {
        return false;
    }
    let hour: u32 = time[0..2].parse().unwrap_or(99);
    let minute: u32 = time[3..5].parse().unwrap_or(99);
    let second: u32 = time[6..8].parse().unwrap_or(99);
    if hour > 23 || minute > 59 || second > 60 {
        return false;
    }
    let mut rest = &time[8..];
    if let Some(frac) = rest.strip_prefix('.') {
        let n = frac.bytes().take_while(|b| b.is_ascii_digit()).count();
        if n == 0 {
            return false;
        }
        rest = &frac[n..];
    }
    if rest.is_empty() || rest == "Z" || rest == "z" {
        return true;
    }
    // Offset: ±HH:MM, ±HHMM or ±HH (fromisoformat shapes)
    let rb = rest.as_bytes();
    if (rb[0] == b'+' || rb[0] == b'-') && rest.len() >= 3 {
        let body = &rest[1..];
        let bb = body.as_bytes();
        return digits(&bb[0..2])
            && (body.len() == 2
                || (body.len() == 4 && digits(&bb[2..4]))
                || (body.len() == 5 && bb[2] == b':' && digits(&bb[3..5])));
    }
    false
}

fn credential_like(value: &str) -> bool {
    if value.chars().any(|c| c.is_whitespace()) || value.chars().count() < 6 {
        return false;
    }
    value.chars().any(|c| c.is_ascii_digit())
        || value.chars().any(|c| !c.is_alphanumeric())
        || (value.chars().any(|c| c.is_lowercase()) && value.chars().any(|c| c.is_uppercase()))
}

fn cred_key_matches(key: &str) -> bool {
    let lower = key.to_lowercase();
    [
        "apikey",
        "api_key",
        "api-key",
        "secret",
        "password",
        "passwd",
        "token",
        "credential",
        "privatekey",
        "private_key",
        "private-key",
    ]
    .iter()
    .any(|pat| lower.contains(pat))
}

const TEXT_KEYWORDS: &[&str] = &[
    "api_key",
    "api-key",
    "apikey",
    "secret",
    "password",
    "passwd",
    "token",
];

/// The reference's text leg: find `keyword\s*[:=]\s*\S+` (case
/// insensitive), then extract the bound value exactly as the Python
/// does — split the whole match on the first `=`, then the first `:`,
/// strip — and test it with `credential_like`.
fn text_leg_hit(text: &str) -> bool {
    let lower = text.to_lowercase();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut i = 0usize; // byte index cursor
    while i < text.len() {
        let mut matched: Option<usize> = None; // byte end of keyword
        for kw in TEXT_KEYWORDS {
            if lower[i..].starts_with(kw) {
                matched = Some(i + kw.len());
                break;
            }
        }
        if let Some(mut j) = matched {
            // \s*
            while j < text.len() && text[j..].chars().next().is_some_and(|c| c.is_whitespace()) {
                j += text[j..].chars().next().unwrap().len_utf8();
            }
            if j < text.len() && (text.as_bytes()[j] == b':' || text.as_bytes()[j] == b'=') {
                j += 1;
                while j < text.len() && text[j..].chars().next().is_some_and(|c| c.is_whitespace())
                {
                    j += text[j..].chars().next().unwrap().len_utf8();
                }
                // \S+
                let start = j;
                while j < text.len() && !text[j..].chars().next().unwrap().is_whitespace() {
                    j += text[j..].chars().next().unwrap().len_utf8();
                }
                if j > start {
                    let group = &text[i..j];
                    let after_eq = group.split_once('=').map_or(group, |(_, r)| r);
                    let value = after_eq.split_once(':').map_or(after_eq, |(_, r)| r).trim();
                    if credential_like(value) {
                        return true;
                    }
                    i = j;
                    continue;
                }
            }
        }
        // advance one char
        let next = chars
            .iter()
            .find(|(idx, _)| *idx > i)
            .map(|(idx, _)| *idx)
            .unwrap_or(text.len());
        i = next;
    }
    false
}

fn scan_credentials(node: &Value, path: &str, hits: &mut Vec<String>) {
    match node {
        Value::Object(map) => {
            for (k, v) in map {
                let p = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                if cred_key_matches(k) {
                    if let Some(s) = v.as_str() {
                        if !PLACEHOLDERS.contains(&s.trim().to_lowercase().as_str())
                            && credential_like(s)
                        {
                            hits.push(format!("key:{p}"));
                        }
                    }
                }
                scan_credentials(v, &p, hits);
            }
        }
        Value::Array(items) => {
            for (idx, v) in items.iter().enumerate() {
                scan_credentials(v, &format!("{path}[{idx}]"), hits);
            }
        }
        Value::String(s) => {
            if text_leg_hit(s) {
                hits.push(format!("text:{path}"));
            }
        }
        _ => {}
    }
}

fn scan_approval(node: &Value) -> bool {
    match node {
        Value::Object(map) => {
            for (k, v) in map {
                if (k == "approved" || k == "submit_approved") && v.as_bool() == Some(true) {
                    return true;
                }
                if k == "human_gate" && v.as_str() == Some("approved") {
                    return true;
                }
                if scan_approval(v) {
                    return true;
                }
            }
            false
        }
        Value::Array(items) => items.iter().any(scan_approval),
        _ => false,
    }
}

fn q1_violation(rec: &Value, tenant: &str) -> Option<String> {
    let obj = match rec.as_object() {
        Some(o) => o,
        None => return Some("record_not_object".to_string()),
    };
    let str_fields = [
        "tenant",
        "source",
        "repo",
        "stage",
        "received_at",
        "content_hash",
        "prev_hash",
    ];
    // Producer order: tenant, source, repo, stage, received_at,
    // payload, content_hash, prev_hash.
    let ordered = [
        "tenant",
        "source",
        "repo",
        "stage",
        "received_at",
        "payload",
        "content_hash",
        "prev_hash",
    ];
    for field in ordered {
        let ok = if field == "payload" {
            obj.get(field).is_some_and(|v| v.is_object())
        } else {
            obj.get(field).is_some_and(|v| v.is_string())
        };
        if !ok {
            return Some(format!("field_missing_or_mistyped:{field}"));
        }
    }
    let _ = str_fields;
    let get = |k: &str| obj.get(k).and_then(|v| v.as_str()).unwrap_or("");
    if get("tenant") != tenant {
        return Some("tenant_mismatch".to_string());
    }
    if !DAG_STAGES.contains(&get("stage")) {
        return Some("stage_not_in_dag".to_string());
    }
    if get("source") != format!("mitred-cycle/{}", get("stage")) {
        return Some("source_stage_mismatch".to_string());
    }
    if !is_hex64(get("content_hash")) {
        return Some("hash_field_not_sha256_hex".to_string());
    }
    if !(is_hex64(get("prev_hash")) || get("prev_hash") == "GENESIS") {
        return Some("prev_hash_not_sha256_hex_or_genesis".to_string());
    }
    if !is_iso8601(get("received_at")) {
        return Some("received_at_not_iso8601".to_string());
    }
    None
}

// ---------------------------------------------------------------------------
// The gate
// ---------------------------------------------------------------------------

/// Receipts indexed by `evidence_hash` (the producer's binding key).
pub struct ReceiptIndex {
    by_hash: HashMap<String, Vec<Value>>,
}

impl ReceiptIndex {
    pub fn from_receipts(receipts: &[Value]) -> Self {
        let mut by_hash: HashMap<String, Vec<Value>> = HashMap::new();
        for r in receipts {
            if let Some(h) = r.get("evidence_hash").and_then(|v| v.as_str()) {
                by_hash.entry(h.to_string()).or_default().push(r.clone());
            }
        }
        ReceiptIndex { by_hash }
    }
}

/// Outcome of a gate run: promoted silver, held quarantine (each
/// entry is the record plus `reason` + `invariant`), and run metadata
/// that never lets an unverifiable signature leg pass silently.
pub struct GateOutcome {
    pub silver: Vec<Value>,
    pub quarantine: Vec<Value>,
    pub meta: Value,
}

fn hold(quarantine: &mut Vec<Value>, rec: &Value, reason: &str, invariant: &str) {
    let mut entry = match rec.as_object() {
        Some(obj) => {
            let mut m = obj.clone();
            m.insert("reason".to_string(), Value::String(reason.to_string()));
            m.insert(
                "invariant".to_string(),
                Value::String(invariant.to_string()),
            );
            Value::Object(m)
        }
        None => serde_json::json!({
            "record": rec,
            "reason": reason,
            "invariant": invariant,
        }),
    };
    if let Some(obj) = entry.as_object_mut() {
        obj.entry("reason".to_string())
            .or_insert_with(|| Value::String(reason.to_string()));
    }
    quarantine.push(entry);
}

/// Bronze → silver through the quarantine gate. Port of
/// `validate_stream` in the Python reference (see module docs).
pub fn to_silver(
    bronze: &[Value],
    receipts: Option<&ReceiptIndex>,
    verify_sig: Option<&dyn Fn(&Value) -> bool>,
    tenant: &str,
) -> GateOutcome {
    let mut silver: Vec<Value> = Vec::new();
    let mut quarantine: Vec<Value> = Vec::new();
    let mut seen_content: HashSet<(Option<String>, String, String, String)> = HashSet::new();
    let mut sig_unverifiable: u64 = 0;

    for (i, rec) in bronze.iter().enumerate() {
        // Q1 schema contract (I1)
        if let Some(bad) = q1_violation(rec, tenant) {
            hold(&mut quarantine, rec, &format!("schema_contract:{bad}"), "I1");
            continue;
        }
        let obj = rec.as_object().expect("Q1 passed: record is an object");
        let get = |k: &str| obj.get(k).and_then(|v| v.as_str()).unwrap_or("");
        let payload = obj.get("payload").expect("Q1 passed: payload present");
        let content_hash = get("content_hash").to_string();

        // Q2 payload hash integrity (I2)
        if canonical_sha256(payload) != content_hash {
            hold(&mut quarantine, rec, "payload_hash_mismatch", "I2");
            continue;
        }
        // Q3 chain continuity (I3)
        let expected_prev = if i == 0 {
            "GENESIS".to_string()
        } else {
            bronze[i - 1]
                .get("content_hash")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        if get("prev_hash") != expected_prev {
            hold(&mut quarantine, rec, "chain_break", "I3");
            continue;
        }
        // Q6 credential material (I7)
        let mut hits: Vec<String> = Vec::new();
        scan_credentials(payload, "", &mut hits);
        if let Some(first) = hits.first() {
            hold(
                &mut quarantine,
                rec,
                &format!("credential_material:{first}"),
                "I7",
            );
            continue;
        }
        // Q7 approval self-assertion (I6)
        if scan_approval(payload) {
            hold(
                &mut quarantine,
                rec,
                "approval_self_asserted_in_payload",
                "I6",
            );
            continue;
        }
        // Q5 exact duplicate (I5), scoped per cycle_id when present
        let cycle_id = obj.get("cycle_id").and_then(|v| v.as_str()).map(str::to_string);
        let ckey = (
            cycle_id.clone(),
            get("repo").to_string(),
            get("stage").to_string(),
            content_hash.clone(),
        );
        if seen_content.contains(&ckey) {
            hold(&mut quarantine, rec, "exact_duplicate", "I5");
            continue;
        }
        // Q4 receipt binding (I4)
        if let Some(index) = receipts {
            let bound: Vec<&Value> = index
                .by_hash
                .get(&content_hash)
                .map(|v| v.iter().collect::<Vec<&Value>>())
                .unwrap_or_default()
                .into_iter()
                .filter(|r| {
                    r.get("target").and_then(|v| v.as_str()) == Some(get("repo"))
                        && r.get("stage").and_then(|v| v.as_str()) == Some(get("stage"))
                        && (cycle_id.is_none()
                            || r.get("cycle_id").and_then(|v| v.as_str()).is_none()
                            || r.get("cycle_id").and_then(|v| v.as_str())
                                == cycle_id.as_deref())
                })
                .collect();
            if bound.len() != 1 {
                hold(
                    &mut quarantine,
                    rec,
                    &format!("receipt_binding_count:{}", bound.len()),
                    "I4",
                );
                continue;
            }
            let receipt = bound[0];
            if canonical_sha256(&receipt_body(receipt))
                != receipt.get("hash").and_then(|v| v.as_str()).unwrap_or("")
            {
                hold(&mut quarantine, rec, "receipt_hash_mismatch", "I4");
                continue;
            }
            match verify_sig {
                Some(verify) => {
                    if !verify(receipt) {
                        hold(&mut quarantine, rec, "receipt_signature_invalid", "I4");
                        continue;
                    }
                }
                None => {
                    sig_unverifiable += 1;
                }
            }
        }
        seen_content.insert(ckey);
        let mut lineage = Map::new();
        lineage.insert(
            "bronze_hash".to_string(),
            Value::String(content_hash.clone()),
        );
        silver.push(serde_json::json!({
            "repo": get("repo"),
            "stage": get("stage"),
            "tenant": get("tenant"),
            "received_at": get("received_at"),
            "cycle_id": cycle_id,
            "content_hash": content_hash,
            "prev_hash": get("prev_hash"),
            "payload": payload.clone(),
            "lineage": Value::Object(lineage),
        }));
    }

    let signature_leg = if receipts.is_none() {
        "n/a"
    } else if verify_sig.is_some() {
        "verified"
    } else {
        "unverifiable_key_not_supplied"
    };
    let meta = serde_json::json!({
        "receipts_supplied": receipts.is_some(),
        "signature_leg": signature_leg,
        "records_with_unverifiable_signature": sig_unverifiable,
    });
    GateOutcome {
        silver,
        quarantine,
        meta,
    }
}

// ---------------------------------------------------------------------------
// Gold lineage
// ---------------------------------------------------------------------------

/// Gold may only be built from a silver record, and names its parent:
/// the returned gold record carries `silver_parent_hash` equal to the
/// parent silver record's `content_hash`. Building gold from raw
/// intake (the Caldera-adapter bypass, defect D4) is refused — the
/// parent must be present in `silver`.
pub fn gold_from_silver(silver: &[Value], parent_content_hash: &str) -> Result<Value, String> {
    let parent = silver
        .iter()
        .find(|r| r.get("content_hash").and_then(|v| v.as_str()) == Some(parent_content_hash))
        .ok_or_else(|| "silver_parent_not_found".to_string())?;
    let mut gold = parent
        .as_object()
        .ok_or_else(|| "silver_parent_not_object".to_string())?
        .clone();
    gold.insert(
        "silver_parent_hash".to_string(),
        Value::String(parent_content_hash.to_string()),
    );
    Ok(Value::Object(gold))
}

/// The gold-lineage invariant over a finished triple: every gold
/// record resolves to a silver parent via `silver_parent_hash`.
/// Returns the gold records that fail the invariant.
pub fn gold_lineage_violations(gold: &[Value], silver: &[Value]) -> Vec<Value> {
    gold.iter()
        .filter(|g| {
            let parent = g.get("silver_parent_hash").and_then(|v| v.as_str());
            match parent {
                Some(p) => {
                    !silver
                        .iter()
                        .any(|s| s.get("content_hash").and_then(|v| v.as_str()) == Some(p))
                }
                None => true,
            }
        })
        .cloned()
        .collect()
}
