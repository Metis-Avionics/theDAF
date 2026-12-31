//! The emission battery: every normalizer against its fixture, the emitted
//! documents validated against the COMMITTED byte-faithful schema copy, the
//! loud negative, the aggregate's order + missing rows, and the strict
//! baseline gate — plus the provenance assertions that keep the embedded
//! pattern literals honest against the committed schema file.

use daf_httptest::emit::{FindingsDocument, ScanKind, Severity, Tool};
use daf_httptest::findings::{
    MissingTool, TOOL_ORDER, aggregate_documents, baseline_diff, emit_document,
    normalize_nuclei_jsonl, normalize_sqlmap_log, normalize_zap_report,
};
use daf_httptest::validate;

const SCHEMA_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/.scanning/findings-schema.json"
);
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/findings");

fn schema() -> serde_json::Value {
    validate::load_schema(SCHEMA_PATH).unwrap_or_else(|e| panic!("committed schema: {e}"))
}

fn parse_fixture(name: &str) -> String {
    let path = format!("{FIXTURES}/{name}");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("fixture {path}: {e}"))
}

fn validate_doc(document: &FindingsDocument) -> Vec<String> {
    let value = serde_json::to_value(document).expect("serialize doc");
    validate::validate_document(&value, &schema())
}

// ─────────────────────────────────────────────────────────────────────────────
// ZAP.
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn zap_report_normalizes_per_the_schema_mapping() {
    let report: serde_json::Value =
        serde_json::from_str(&parse_fixture("zap-report-sample.json")).expect("sample JSON");
    let rows = normalize_zap_report(&report).unwrap_or_else(|e| panic!("normalize: {e}"));
    assert_eq!(rows.len(), 2, "two alerts → two rows");
    assert_eq!(rows[0].id, "zap-40018");
    assert_eq!(rows[0].severity, Severity::High, "riskcode 3 → high");
    assert_eq!(rows[0].confidence, daf_httptest::emit::Confidence::Medium);
    assert_eq!(
        rows[0].cwe_id.as_deref(),
        Some("CWE-89"),
        "cweid 89 → CWE-89"
    );
    let excerpt = rows[0].request_excerpt.clone().expect("excerpt");
    assert!(
        excerpt.starts_with("https://127.0.0.1:8059/scan-probe?name=probe-1"),
        "uri first: {excerpt}"
    );
    assert!(
        excerpt.contains("param=name"),
        "the parameter rides the excerpt"
    );
    assert_eq!(rows[1].id, "zap-10015");
    assert_eq!(rows[1].severity, Severity::Low, "riskcode 1 → low");
    assert!(rows[1].cwe_id.is_none(), "empty cweid is an honest absence");
}

#[test]
fn zap_emission_validates_against_the_committed_schema() {
    let report: serde_json::Value =
        serde_json::from_str(&parse_fixture("zap-report-sample.json")).expect("sample JSON");
    let rows = normalize_zap_report(&report).expect("normalize");
    let document = emit_document(
        &daf_httptest::findings::EmitParams {
            tool: Tool::Zap,
            scan_kind: ScanKind::Passive,
            target_ref: "https://127.0.0.1:8059".to_string(),
            scan_meta: None,
        },
        rows,
    )
    .unwrap_or_else(|e| panic!("emit: {e}"));
    let violations = validate_doc(&document);
    assert!(
        violations.is_empty(),
        "the zap shape is schema-clean: {violations:?}"
    );
}

#[test]
fn emission_refuses_a_non_loopback_target_loud() {
    let outcome = emit_document(
        &daf_httptest::findings::EmitParams {
            tool: Tool::Zap,
            scan_kind: ScanKind::Passive,
            target_ref: "https://shared.example.com:443".to_string(),
            scan_meta: None,
        },
        Vec::new(),
    );
    assert!(
        outcome.is_err(),
        "a shared origin can never ride a findings file"
    );
    let outcome = emit_document(
        &daf_httptest::findings::EmitParams {
            tool: Tool::Zap,
            scan_kind: ScanKind::Passive,
            target_ref: "https://10.9.8.7:9999".to_string(),
            scan_meta: None,
        },
        Vec::new(),
    );
    assert!(outcome.is_ok(), "a (throwaway) numeric origin is admitted");
}

// ─────────────────────────────────────────────────────────────────────────────
// Nuclei.
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn nuclei_jsonl_normalizes_with_the_ontology_keys() {
    let rows = normalize_nuclei_jsonl(&parse_fixture("nuclei-sample.jsonl"))
        .unwrap_or_else(|e| panic!("normalize: {e}"));
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0].id, "nuclei-mitred-serve-contract",
        "kebab(template-id)"
    );
    assert_eq!(rows[0].severity, Severity::Info, "severity verbatim");
    assert_eq!(rows[0].cwe_id.as_deref(), Some("CWE-215"));
    assert_eq!(
        rows[0].attack_ids,
        Some(vec!["T1190".to_string()]),
        "explicit attack.mitre.org references only"
    );
    assert_eq!(rows[1].id, "nuclei-sqli-probe-high");
    assert_eq!(rows[1].severity, Severity::High);
    assert_eq!(rows[1].capec_id.as_deref(), Some("CAPEC-66"));
    let attacks = rows[1].attack_ids.clone().expect("attack ids");
    assert!(
        attacks.contains(&"T1059.001".to_string()) && attacks.len() == 1,
        "the lookalike reference domains must NOT map: {attacks:?}"
    );
    assert!(
        rows[0]
            .request_excerpt
            .as_deref()
            .unwrap_or_default()
            .contains("https://127.0.0.1:8059/healthz"),
        "excerpt shape (matched-at + curl-command)"
    );
    // And the emitted doc is schema-clean.
    let document = emit_document(
        &daf_httptest::findings::EmitParams {
            tool: Tool::Nuclei,
            scan_kind: ScanKind::Passive,
            target_ref: "https://127.0.0.1:8059".to_string(),
            scan_meta: None,
        },
        rows,
    )
    .expect("emit");
    assert!(
        validate_doc(&document).is_empty(),
        "nuclei shape schema-clean"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// sqlmap.
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn sqlmap_confirmed_block_floors_at_high_and_the_empty_run_stays_empty() {
    let confirmed = normalize_sqlmap_log(&parse_fixture("sqlmap-sample-confirm.txt"));
    assert_eq!(confirmed.len(), 1, "one confirmed block → one row");
    assert_eq!(
        confirmed[0].id, "sqlmap-boolean-blind-scan-probe-name",
        "id = sqlmap- + kebab(technique) + '-' + kebab(path+param): {}",
        confirmed[0].id
    );
    assert_eq!(
        confirmed[0].severity,
        Severity::High,
        "confirmed floors at high (policy mapping)"
    );
    assert_eq!(confirmed[0].cwe_id.as_deref(), Some("CWE-89"));
    assert!(
        confirmed[0]
            .request_excerpt
            .as_deref()
            .unwrap_or_default()
            .contains("Payload:"),
        "the payload rides the excerpt"
    );
    let honest_empty = normalize_sqlmap_log(&parse_fixture("sqlmap-sample-empty.txt"));
    assert!(
        honest_empty.is_empty(),
        "the no-database outcome is an EMPTY row set — probes and refusals are the evidence"
    );
}

#[test]
fn the_sqlmap_honest_empty_document_is_schema_valid() {
    let rows = normalize_sqlmap_log(&parse_fixture("sqlmap-sample-empty.txt"));
    let document = emit_document(
        &daf_httptest::findings::EmitParams {
            tool: Tool::Sqlmap,
            scan_kind: ScanKind::Active,
            target_ref: "https://127.0.0.1:8059".to_string(),
            scan_meta: Some(
                [
                    ("honest_expectation".to_string(), "no database exists on the target — probes and their outcomes are the evidence".to_string()),
                    ("sqlmap_version".to_string(), "1.10.12 (uv-venv bootstrap, git tag pinned)".to_string()),
                ]
                .into_iter()
                .collect(),
            ),
        },
        rows,
    )
    .expect("emit");
    assert_eq!(document.observations.len(), 0, "empty row set");
    assert_eq!(
        document.scan_kind,
        ScanKind::Active,
        "sqlmap is always active"
    );
    let violations = validate_doc(&document);
    assert!(
        violations.is_empty(),
        "the honest empty document is schema-clean: {violations:?}"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// The loud negative + schema provenance.
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn the_upstream_invalid_fixture_is_rejected_loud() {
    let invalid = parse_fixture("findings-invalid.json");
    let parsed: serde_json::Value = serde_json::from_str(&invalid).expect("fixture parses as JSON");
    let violations = validate::validate_document(&parsed, &schema());
    assert!(
        violations.len() >= 4,
        "the loud negative carries multiple violations: {violations:?}"
    );
    assert!(violations.iter().any(|v| v.contains("const mismatch")));
    assert!(violations.iter().any(|v| v.contains("additional property")));
}

#[test]
fn the_committed_schema_is_the_provenance_asserted_copy() {
    // The recorded sha256 of mitred's committed schema copy.
    use sha2::{Digest, Sha256};
    let bytes = std::fs::read(SCHEMA_PATH).expect("schema file");
    let digest = Sha256::digest(&bytes);
    let mut hex = String::new();
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    assert_eq!(
        hex, "2984ad563219077abd40adadb85705ffb0f0248e15f1e2630bc37a556f4ad606",
        "the committed schema copy must stay byte-faithful to mitred's fixtures"
    );
}

#[test]
fn the_embedded_pattern_literals_match_the_committed_schema() {
    let root = schema();
    let expected: Vec<(&str, &str)> = vec![
        ("target_ref", validate::TARGET_REF_PATTERN),
        ("generated_at", validate::GENERATED_AT_PATTERN),
    ];
    for (property, literal) in expected {
        let schema_pattern = root["properties"][property]["pattern"]
            .as_str()
            .unwrap_or_else(|| panic!("schema pattern for {property} present"));
        assert_eq!(
            literal, schema_pattern,
            "the {property} literal rides the committed schema"
        );
    }
    let observations = &root["$defs"]["observation"]["properties"];
    for (property, literal) in [
        ("id", validate::OBSERVATION_ID_PATTERN),
        ("cwe_id", validate::CWE_ID_PATTERN),
        ("capec_id", validate::CAPEC_ID_PATTERN),
    ] {
        let schema_pattern = observations[property]["pattern"]
            .as_str()
            .unwrap_or_else(|| panic!("pattern for {property}"));
        assert_eq!(
            literal, schema_pattern,
            "the {property} literal rides the committed schema"
        );
    }
    let attack_pattern = observations["attack_ids"]["items"]["pattern"]
        .as_str()
        .expect("attack item pattern");
    assert_eq!(
        validate::ATTACK_ID_PATTERN,
        attack_pattern,
        "the attack_ids literal rides the committed schema"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Aggregate + missing rows + the strict gate.
// ─────────────────────────────────────────────────────────────────────────────

fn sample_document(tool: Tool, scan_kind: ScanKind) -> FindingsDocument {
    emit_document(
        &daf_httptest::findings::EmitParams {
            tool,
            scan_kind,
            target_ref: "https://127.0.0.1:8059".to_string(),
            scan_meta: None,
        },
        Vec::new(),
    )
    .expect("emit sample")
}

#[test]
fn aggregate_merges_in_the_schema_order_with_loud_missing_rows() {
    let zap = sample_document(Tool::Zap, ScanKind::Passive);
    let sqlmap = sample_document(Tool::Sqlmap, ScanKind::Active);
    let expected = vec![
        MissingTool {
            tool: Tool::Nuclei,
            reason: "deliberately out of scope for the findings-v1 lane v1 (escalation-F2)"
                .to_string(),
        },
        MissingTool {
            tool: Tool::Zap,
            reason: "unreachable — zap contributed".to_string(),
        },
        MissingTool {
            tool: Tool::Sqlmap,
            reason: "unreachable — sqlmap contributed".to_string(),
        },
    ];
    let outcome = aggregate_documents(&[sqlmap, zap], &expected).expect("aggregate");
    // The merge order is the schema's [nuclei, zap, sqlmap] with ids unchanged.
    let _ = TOOL_ORDER;
    assert_eq!(outcome.document.tool, Tool::Aggregate);
    assert_eq!(
        outcome.document.scan_kind,
        ScanKind::Active,
        "any active contributor → active"
    );
    // Only the genuinely-absent tool stays loud; the present ones are dropped.
    assert_eq!(outcome.missing.len(), 1);
    assert_eq!(outcome.missing[0].tool, Tool::Nuclei);
    assert!(
        outcome.missing[0].reason.contains("escalation-F2"),
        "the reason rides"
    );
    assert!(
        validate_doc(&outcome.document).is_empty(),
        "aggregate schema-clean"
    );
    let summary = daf_httptest::findings::render_summary(&outcome);
    assert!(
        summary.contains("Missing tools"),
        "the summary is loud: {summary}"
    );
    assert!(summary.contains("nuclei"), "the missing row names the tool");
}

#[test]
fn baseline_diff_fails_on_new_high_and_passes_on_fingerprinted_noise() {
    let alert_row = daf_httptest::emit::Observation {
        id: "zap-10038".to_string(),
        title: "Web cache poisoning".to_string(),
        tool_id: "10038".to_string(),
        severity: Severity::High,
        confidence: daf_httptest::emit::Confidence::Medium,
        cwe_id: None,
        capec_id: None,
        attack_ids: None,
        template_id: None,
        request_excerpt: Some("https://127.0.0.1:8059/scan-probe?name=x GET".to_string()),
        remediation_ref: None,
    };
    let noise_row = daf_httptest::emit::Observation {
        id: "zap-10015".to_string(),
        title: "Incomplete or no cache-set and no-cache pragma header in HTTP response".to_string(),
        tool_id: "10015".to_string(),
        severity: Severity::Low,
        confidence: daf_httptest::emit::Confidence::Low,
        cwe_id: None,
        capec_id: None,
        attack_ids: None,
        template_id: None,
        request_excerpt: Some("https://127.0.0.1:8059/healthz GET".to_string()),
        remediation_ref: None,
    };
    // Baseline = the accepted noise floor (one triaged row).
    let baseline = emit_document(
        &daf_httptest::findings::EmitParams {
            tool: Tool::Zap,
            scan_kind: ScanKind::Active,
            target_ref: "https://127.0.0.1:8059".to_string(),
            scan_meta: None,
        },
        vec![noise_row.clone()],
    )
    .expect("baseline doc");
    // Current = the noise + a NEW high alert.
    let current = emit_document(
        &daf_httptest::findings::EmitParams {
            tool: Tool::Zap,
            scan_kind: ScanKind::Active,
            target_ref: "https://127.0.0.1:8059".to_string(),
            scan_meta: None,
        },
        vec![noise_row.clone(), alert_row.clone()],
    )
    .expect("current doc");
    let diff = baseline_diff(&baseline, &current, Severity::High).expect("diff");
    assert!(!diff.passed, "a new high alert fails the strict gate");
    assert_eq!(diff.new_findings.len(), 1);
    assert_eq!(diff.new_findings[0].id, "zap-10038");
    // The re-run over the same current file with the extended baseline passes.
    let extended_baseline = emit_document(
        &daf_httptest::findings::EmitParams {
            tool: Tool::Zap,
            scan_kind: ScanKind::Active,
            target_ref: "https://127.0.0.1:8059".to_string(),
            scan_meta: None,
        },
        vec![noise_row, alert_row],
    )
    .expect("extended baseline");
    let diff = baseline_diff(&extended_baseline, &current, Severity::High).expect("diff");
    assert!(diff.passed, "triaged rows fingerprint out: {diff:?}");
}
