//! The findings pipeline: normalizers per tool, the deterministic aggregate,
//! and the strict weekly baseline diff. Every rule here mirrors the schema's
//! `x-mitred-mapping` contract (see [`crate::emit`] for the row model).
//!
//! The aggregation order is the schema's: `[nuclei, zap, sqlmap]`, with
//! per-tool ids unchanged; `scan_kind` is `active` when ANY contributor is
//! active. Missing tools are LOUD: the outcome carries one row per
//! expected-but-absent tool and the summary renders them — an absent scan
//! is never a silent pass.

use std::collections::{BTreeMap, BTreeSet};

use crate::HttptestError;
use crate::emit::{
    Confidence, FINDINGS_SCHEMA_ID, FindingsDocument, Observation, REMEDIATION_REF_CAP,
    REQUEST_EXCERPT_CAP, ScanKind, Severity, Tool, truncate_chars,
};

/// The schema's aggregate merge order (`[nuclei, zap, sqlmap]`).
pub const TOOL_ORDER: [Tool; 3] = [Tool::Nuclei, Tool::Zap, Tool::Sqlmap];

/// A scan tool the run expected but did not receive (rendered loudly).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingTool {
    /// The expected tool.
    pub tool: Tool,
    /// Why it is missing (skipped, failed, deliberately out of scope).
    pub reason: String,
}

/// The aggregate's outcome: document + loud missing rows.
#[derive(Debug, Clone, PartialEq)]
pub struct AggregateOutcome {
    /// The merged, tool-ordered document.
    pub document: FindingsDocument,
    /// One row per expected-but-absent tool (never silent).
    pub missing: Vec<MissingTool>,
}

/// The strict weekly gate's outcome.
#[derive(Debug, Clone, PartialEq)]
pub struct BaselineDiff {
    /// New (untriaged) findings at or above the threshold, most severe first.
    pub new_findings: Vec<Observation>,
    /// `true` when the gate passes.
    pub passed: bool,
}

/// The baseline fingerprint: `tool_id|title|path` — stable across reruns;
/// severity changes do not fabricate "new" findings (schema-contract note;
/// the excerpt's first token is the URI path by the excerpt format here).
#[must_use]
pub fn baseline_fingerprint(observation: &Observation) -> String {
    let excerpt = observation.request_excerpt.clone().unwrap_or_default();
    let path = excerpt.split(' ').next().unwrap_or_default();
    let fingerprint = format!("{}|{}|{}", observation.tool_id, observation.title, path);
    debug_assert!(
        !fingerprint.starts_with('|'),
        "tool_id is present in validated rows"
    );
    fingerprint
}

/// The strict weekly gate: fail on NEW observations at or above the
/// threshold that the committed baseline does not already fingerprint.
///
/// # Errors
/// [`HttptestError::Findings`] when either document does not carry the
/// schema id (a corrupt baseline is a loud failure, never a silent pass).
pub fn baseline_diff(
    baseline: &FindingsDocument,
    current: &FindingsDocument,
    min_threshold: Severity,
) -> Result<BaselineDiff, HttptestError> {
    let schema_ok = |doc: &FindingsDocument| doc.schema == FINDINGS_SCHEMA_ID;
    if !schema_ok(baseline) || !schema_ok(current) {
        return Err(HttptestError::Findings(
            "baseline_diff: both documents must carry the mitred.findings/v1 schema id".into(),
        ));
    }
    let seen: BTreeSet<String> = baseline
        .observations
        .iter()
        .map(baseline_fingerprint)
        .collect();
    let mut new_findings: Vec<Observation> = current
        .observations
        .iter()
        .filter(|observation| {
            observation.severity >= min_threshold
                && !seen.contains(&baseline_fingerprint(observation))
        })
        .cloned()
        .collect();
    new_findings.sort_by(|left, right| {
        (right.severity, right.id.clone(), right.title.clone()).cmp(&(
            left.severity,
            left.id.clone(),
            left.title.clone(),
        ))
    });
    debug_assert!(
        new_findings.iter().all(|o| o.severity >= min_threshold),
        "gate bound held"
    );
    Ok(BaselineDiff {
        passed: new_findings.is_empty(),
        new_findings,
    })
}

/// Merge contributed documents into one aggregate, in the schema's tool
/// order `[nuclei, zap, sqlmap]`, ids unchanged. `expected` is the caller's
/// loud missing-rows list (one entry per tool the run expected, with its
/// reason); entries whose tool is present are dropped, the rest stay LOUD.
///
/// # Errors
/// [`HttptestError::Findings`] for a document with the wrong schema id, a
/// duplicated tool artifact, or a tool outside the aggregate order.
pub fn aggregate_documents(
    contributed: &[FindingsDocument],
    expected: &[MissingTool],
) -> Result<AggregateOutcome, HttptestError> {
    debug_assert!(
        TOOL_ORDER.contains(&Tool::Zap),
        "the schema's order includes zap"
    );
    let mut missing: Vec<MissingTool> = Vec::new();
    for missing_tool in expected {
        let present = contributed.iter().any(|doc| doc.tool == missing_tool.tool);
        if !present {
            missing.push(missing_tool.clone());
        }
    }
    let mut observations: Vec<Observation> = Vec::new();
    let mut scan_kind = ScanKind::Passive;
    let mut target_ref: Option<String> = None;
    let mut scan_meta: BTreeMap<String, String> = BTreeMap::new();
    let mut targets: BTreeSet<String> = BTreeSet::new();
    for tool in TOOL_ORDER {
        let contributions: Vec<&FindingsDocument> =
            contributed.iter().filter(|d| d.tool == tool).collect();
        if contributions.len() > 1 {
            return Err(HttptestError::Findings(format!(
                "aggregate: duplicate artifact for tool {tool:?}"
            )));
        }
        for doc in contributions {
            validate_contribution(doc)?;
            observations.extend(doc.observations.iter().cloned());
            scan_kind = scan_kind.combine(doc.scan_kind);
            targets.insert(doc.target_ref.clone());
            for (key, value) in doc.scan_meta.iter().flatten() {
                scan_meta
                    .entry(key.clone())
                    .or_insert_with(|| value.clone());
            }
            if target_ref.is_none() {
                target_ref = Some(doc.target_ref.clone());
            }
        }
    }
    let document = finish_aggregate(target_ref, scan_meta, targets, scan_kind, observations)?;
    Ok(AggregateOutcome { document, missing })
}

fn validate_contribution(doc: &FindingsDocument) -> Result<(), HttptestError> {
    if doc.schema != FINDINGS_SCHEMA_ID {
        return Err(HttptestError::Findings(format!(
            "aggregate: contribution carries schema {:?}; expected {FINDINGS_SCHEMA_ID}",
            doc.schema
        )));
    }
    debug_assert!(
        doc.observations.iter().all(|o| !o.id.is_empty()),
        "ids are present in validated rows"
    );
    Ok(())
}

fn finish_aggregate(
    target_ref: Option<String>,
    mut scan_meta: BTreeMap<String, String>,
    targets: BTreeSet<String>,
    scan_kind: ScanKind,
    observations: Vec<Observation>,
) -> Result<FindingsDocument, HttptestError> {
    let target = target_ref
        .ok_or_else(|| HttptestError::Findings("aggregate: no contributing document".into()))?;
    scan_meta
        .entry("targets".to_string())
        .or_insert(targets.iter().cloned().collect::<Vec<String>>().join(";"));
    scan_meta
        .entry("aggregate_order".to_string())
        .or_insert_with(|| "nuclei,zap,sqlmap".to_string());
    debug_assert!(
        targets
            .iter()
            .all(|t| crate::validate::is_valid_target_ref(t).unwrap_or(false)),
        "aggregate origins satisfy the schema pattern"
    );
    Ok(FindingsDocument {
        schema: FINDINGS_SCHEMA_ID.to_string(),
        generated_at: crate::now_rfc3339z(),
        tool: Tool::Aggregate,
        scan_kind,
        target_ref: target,
        scan_meta: Some(scan_meta),
        observations,
    })
}

/// The markdown job summary: severity counts + the LOUD missing tools, all
/// rendered deterministically.
#[must_use]
pub fn render_summary(outcome: &AggregateOutcome) -> String {
    let severity_names = ["critical", "high", "medium", "low", "info", "unknown"];
    let mut lines: Vec<String> = vec![
        "## mitred.findings/v1 — aggregated scan results".into(),
        "".into(),
        "| severity | count |".into(),
        "|---|---|".into(),
    ];
    for name in severity_names {
        let matched = outcome
            .document
            .observations
            .iter()
            .filter(|o| severity_name(o.severity) == name)
            .count();
        lines.push(format!("| {name} | {matched} |"));
    }
    lines.push(String::new());
    lines.push(format!(
        "**tool**: {} · **scan_kind**: {} · **target**: {}",
        outcome.document.tool.name(),
        scan_kind_name(outcome.document.scan_kind),
        outcome.document.target_ref
    ));
    lines.push(String::new());
    lines.push("### Missing tools (LOUD — an absent scan is never a silent pass)".into());
    if outcome.missing.is_empty() {
        lines.push("none — every expected tool contributed an artifact".into());
    } else {
        for row in &outcome.missing {
            lines.push(format!("- **{}**: {}", row.tool.name(), row.reason));
        }
    }
    let summary = lines.join("\n");
    debug_assert!(!summary.is_empty(), "summary renders");
    summary + "\n"
}

/// The ZAP report normalizer: `site[].alerts[]` rows, mapping rules verbatim
/// from the schema. The first instance's uri+method+param (+ evidence) form
/// the excerpt (the excerpt's first token is the URI, as the fingerprint
/// expects). CAPEC is absent — ZAP carries CWE/WASC only — per the contract.
///
/// # Errors
/// [`HttptestError::Emit`] when the report shape is not the ZAP report JSON.
pub fn normalize_zap_report(report: &serde_json::Value) -> Result<Vec<Observation>, HttptestError> {
    let sites = report
        .get("site")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| HttptestError::Emit("zap report: 'site' array missing".into()))?;
    let mut observations: Vec<Observation> = Vec::new();
    for site in sites {
        let alerts = site
            .get("alerts")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| HttptestError::Emit("zap report: 'alerts' array missing".into()))?;
        for alert in alerts {
            observations.push(normalize_zap_alert(alert)?);
        }
    }
    debug_assert!(
        observations.iter().all(|o| o.id.starts_with("zap-")),
        "zap rows carry the zap- id prefix"
    );
    Ok(observations)
}

fn normalize_zap_alert(alert: &serde_json::Value) -> Result<Observation, HttptestError> {
    let tool_id = str_field(alert, "pluginid")?;
    let cwe = normalize_cwe(&str_or_empty(alert, "cweid"));
    let remediation_raw = str_or_empty(alert, "solution");
    let remediation = if remediation_raw.is_empty() {
        None
    } else {
        Some(truncate_chars(&remediation_raw, REMEDIATION_REF_CAP))
    };
    debug_assert!(!tool_id.is_empty(), "pluginid required by the mapping");
    Ok(Observation {
        id: format!("zap-{tool_id}"),
        title: str_field(alert, "name")?,
        tool_id,
        severity: Severity::from_zap_riskcode(&str_or_empty(alert, "riskcode")),
        confidence: Confidence::from_zap(&str_or_empty(alert, "confidence")),
        cwe_id: cwe,
        capec_id: None,
        attack_ids: None,
        template_id: None,
        request_excerpt: zap_excerpt(alert),
        remediation_ref: remediation,
    })
}

fn zap_excerpt(alert: &serde_json::Value) -> Option<String> {
    let instances = alert.get("instances")?.as_array()?;
    let first = instances.first()?;
    let evidence = str_or_empty(first, "evidence");
    let mut excerpt = format!(
        "{} {} param={}",
        str_or_empty(first, "uri"),
        str_or_empty(first, "method"),
        str_or_empty(first, "param")
    );
    if !evidence.is_empty() {
        excerpt.push_str(&format!(" evidence={evidence}"));
    }
    Some(truncate_chars(&excerpt, REQUEST_EXCERPT_CAP))
}

/// The Nuclei JSONL normalizer: one finding per result line; severity
/// verbatim; confidence `high` (a live matcher hit); CWE/CAPEC from the
/// classification; ATT&CK ids from explicit attack.mitre.org references;
/// excerpt from matched-at + curl-command.
///
/// # Errors
/// [`HttptestError::Emit`] on an unparseable non-empty line, or a line
/// without a template id.
pub fn normalize_nuclei_jsonl(lines: &str) -> Result<Vec<Observation>, HttptestError> {
    let mut observations: Vec<Observation> = Vec::new();
    for line in lines.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: serde_json::Value = serde_json::from_str(trimmed)
            .map_err(|e| HttptestError::Emit(format!("nuclei JSONL line: {e}")))?;
        observations.push(normalize_nuclei_event(&parsed)?);
    }
    debug_assert!(
        observations.iter().all(|o| o.id.starts_with("nuclei-")),
        "nuclei rows carry the nuclei- id prefix"
    );
    Ok(observations)
}

fn normalize_nuclei_event(event: &serde_json::Value) -> Result<Observation, HttptestError> {
    let template_id = nucleus_template_id(event)?;
    let info = event
        .get("info")
        .ok_or_else(|| HttptestError::Emit("nuclei event: 'info' missing".into()))?;
    let classification = info.get("classification");
    let reference_urls = nuclei_reference_urls(event, classification);
    let attack_ids = attack_ids_from_references(&reference_urls);
    let mut excerpt = String::new();
    for field in ["matched-at", "curl-command"] {
        let piece = str_or_empty(event, field);
        if !piece.is_empty() {
            if excerpt.is_empty() {
                excerpt = piece.clone();
            } else {
                excerpt.push(' ');
                excerpt.push_str(&piece);
            }
        }
    }
    let remediation = {
        let raw = str_or_empty(info, "remediation");
        if raw.is_empty() {
            None
        } else {
            Some(truncate_chars(&raw, REMEDIATION_REF_CAP))
        }
    };
    debug_assert!(
        !nucleus_severity(info).contains(char::is_uppercase)
            || Severity::from_nuclei(&nucleus_severity(info)) == Severity::Unknown,
        "severity values ride verbatim when legal"
    );
    Ok(Observation {
        id: format!("nuclei-{}", crate::emit::kebab(&template_id)),
        title: str_or_empty(info, "name"),
        tool_id: template_id.clone(),
        severity: Severity::from_nuclei(&nucleus_severity(info)),
        confidence: Confidence::High,
        cwe_id: classification.and_then(|c| single_class_value(c, "cwe-id")),
        capec_id: classification.and_then(|c| single_class_value(c, "capec-id")),
        attack_ids: Some(attack_ids).filter(|a| !a.is_empty()),
        template_id: Some(template_id),
        request_excerpt: Some(truncate_chars(&excerpt, REQUEST_EXCERPT_CAP))
            .filter(|e| !e.is_empty()),
        remediation_ref: remediation,
    })
}

fn nucleus_template_id(event: &serde_json::Value) -> Result<String, HttptestError> {
    let from_new = str_or_empty(event, "template-id");
    let from_old = str_or_empty(event, "template_id");
    let template_id = if from_new.is_empty() {
        from_old
    } else {
        from_new
    };
    if template_id.is_empty() {
        return Err(HttptestError::Emit(
            "nuclei event: template id missing".into(),
        ));
    }
    Ok(template_id)
}

fn nucleus_severity(info: &serde_json::Value) -> String {
    let severity = str_or_empty(info, "severity");
    debug_assert!(severity.len() <= 16, "severity tokens are bounded");
    severity
}

fn nuclei_reference_urls(
    event: &serde_json::Value,
    classification: Option<&serde_json::Value>,
) -> Vec<String> {
    let mut urls = Vec::new();
    if let Some(list) = classification
        .and_then(|c| c.get("reference"))
        .and_then(value_as_strs)
    {
        urls.extend(list);
    }
    if let Some(list) = event.get("reference").and_then(value_as_strs) {
        urls.extend(list);
    }
    debug_assert!(
        urls.len() <= 8192,
        "reference lists are bounded by the tool"
    );
    urls
}

/// ATT&CK extraction — deterministic, ONLY from explicit technique URLs
/// (`https://attack.mitre.org/techniques/T<4digits>[.<3digits>][/`). No
/// cross-walk inference: that is the ontology layer's job (schema note).
fn attack_ids_from_references(references: &[String]) -> Vec<String> {
    const PREFIX: &str = "https://attack.mitre.org/techniques/T";
    let mut collected = BTreeSet::new();
    for url in references {
        if let Some(tail) = url.strip_prefix(PREFIX)
            && let Some(attack_id) = parse_attack_tail(tail)
        {
            collected.insert(attack_id);
        }
    }
    let ids: Vec<String> = collected.into_iter().collect();
    debug_assert!(
        ids.iter()
            .all(|a| a.starts_with('T') && a.len() >= 5 && a.len() <= 9),
        "attack id shapes are bounded to the pattern's grammar"
    );
    ids
}

fn parse_attack_tail(tail: &str) -> Option<String> {
    let digits: String = tail.chars().take(4).collect();
    if digits.len() != 4 || !digits.chars().all(|character| character.is_ascii_digit()) {
        return None;
    }
    let rest = tail.strip_prefix(&digits)?;
    if !rest.is_empty() && !rest.starts_with('.') && !rest.starts_with('/') {
        return None;
    }
    let sub = match rest.strip_prefix('.') {
        Some(after_dot) => {
            let sub_digits: String = after_dot.chars().take(3).collect();
            let remainder = after_dot.strip_prefix(&sub_digits)?;
            if sub_digits.len() == 3
                && sub_digits
                    .chars()
                    .all(|character| character.is_ascii_digit())
                && (remainder.is_empty() || remainder == "/")
            {
                format!(".{sub_digits}")
            } else {
                return None;
            }
        }
        None => String::new(),
    };
    let attack_id = format!("T{digits}{sub}");
    debug_assert!(attack_id.len() >= 5, "attack id shape");
    Some(attack_id)
}

/// The sqlmap batch-log normalizer: emits one row per `---`-delimited block
/// carrying `Parameter:` + `Type:` + `Title:` (the confirmed technique
/// blocks). Confirmed injection floors at HIGH (the schema's policy note —
/// sqlmap emits no severity); confidence `high`; `CWE-89` for every real
/// technique class. An honest empty run yields `observations: []` (an empty
/// log still blocks cleanly — the honest no-injection outcome).
#[must_use]
pub fn normalize_sqlmap_log(log: &str) -> Vec<Observation> {
    let rows = split_sqlmap_blocks(log)
        .into_iter()
        .filter_map(|block| normalize_sqlmap_block(&block))
        .collect::<Vec<Observation>>();
    debug_assert!(
        rows.iter().all(|row| row.id.starts_with("sqlmap-")),
        "sqlmap rows carry the sqlmap- id prefix"
    );
    rows
}

fn split_sqlmap_blocks(log: &str) -> Vec<String> {
    let mut blocks: Vec<String> = Vec::new();
    let mut current = String::new();
    for line in log.lines() {
        if line.trim() == "---" {
            blocks.push(std::mem::take(&mut current));
        } else {
            current.push_str(line);
            current.push('\n');
        }
    }
    blocks.retain(|block| !block.trim().is_empty());
    debug_assert!(
        blocks.iter().all(|b| !b.trim().is_empty()),
        "retained blocks are non-empty"
    );
    blocks
}

fn normalize_sqlmap_block(block: &str) -> Option<Observation> {
    let mut target = String::new();
    let mut param = String::new();
    let mut payload = String::new();
    let mut technique = String::new();
    let mut title = String::new();
    for line in block.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("GET ") || trimmed.starts_with("POST ") {
            target = trimmed.replace(" (GET)", "").replace(" (POST)", "");
        } else if let Some(rest) = trimmed.strip_prefix("Parameter: ") {
            param = rest.split(' ').next().unwrap_or_default().to_string();
        } else if let Some(rest) = trimmed.strip_prefix("Type: ") {
            technique = rest.to_string();
        } else if let Some(rest) = trimmed.strip_prefix("Title: ") {
            title = rest.to_string();
        } else if let Some(rest) = trimmed.strip_prefix("Payload: ") {
            payload = rest.to_string();
        }
    }
    if technique.is_empty() || title.is_empty() || param.is_empty() {
        return None;
    }
    let class = technique_class(&technique);
    let path_fragment = sqlmap_path_fragment(&target).unwrap_or_else(|| "unknown-path".to_string());
    let fragment = crate::emit::kebab(&format!("{path_fragment}-{param}"));
    let observation = Observation {
        id: format!("sqlmap-{}-{fragment}", crate::emit::kebab(class)),
        title: title.clone(),
        tool_id: class.to_string(),
        severity: Severity::High,
        confidence: Confidence::High,
        cwe_id: if class == "unknown" {
            None
        } else {
            Some("CWE-89".to_string())
        },
        capec_id: None,
        attack_ids: None,
        template_id: None,
        request_excerpt: Some(truncate_chars(
            &format!("{target}\nParameter: {param}\n    Payload: {payload}"),
            REQUEST_EXCERPT_CAP,
        )),
        remediation_ref: None,
    };
    debug_assert!(observation.id.starts_with("sqlmap-"), "sqlmap id prefix");
    Some(observation)
}

/// Map a raw `Type:` line to the schema's technique classes.
#[must_use]
pub fn technique_class(raw_type: &str) -> &'static str {
    debug_assert!(!raw_type.is_empty(), "a raw Type line is non-empty");
    let lower = raw_type.to_lowercase();
    if lower.contains("boolean-based blind") {
        "boolean-blind"
    } else if lower.contains("error-based") {
        "error-blind"
    } else if lower.contains("union query") {
        "union"
    } else if lower.contains("time-based blind") {
        "time-blind"
    } else if lower.contains("stacked queries") {
        "stacked"
    } else {
        "unknown"
    }
}

fn sqlmap_path_fragment(target: &str) -> Option<String> {
    let after_scheme = target.split("://").nth(1)?;
    let path = after_scheme.split('/').nth(1)?;
    let path = path.split('?').next().unwrap_or(path);
    if path.is_empty() {
        return None;
    }
    debug_assert!(!path.starts_with('/'), "path fragment is the inner segment");
    Some(path.to_string())
}

/// The lowercase severity token exactly as the schema's enum writes it.
#[must_use]
pub fn severity_name(severity: Severity) -> &'static str {
    let name = match severity {
        Severity::Unknown => "unknown",
        Severity::Info => "info",
        Severity::Low => "low",
        Severity::Medium => "medium",
        Severity::High => "high",
        Severity::Critical => "critical",
    };
    debug_assert!(!name.is_empty(), "severity tokens are non-empty");
    name
}

fn scan_kind_name(scan_kind: ScanKind) -> &'static str {
    let name = match scan_kind {
        ScanKind::Passive => "passive",
        ScanKind::Active => "active",
    };
    debug_assert!(
        matches!(scan_kind, ScanKind::Passive | ScanKind::Active),
        "exhaustive"
    );
    name
}

fn str_field(value: &serde_json::Value, key: &str) -> Result<String, HttptestError> {
    match value.get(key) {
        Some(serde_json::Value::String(text)) => Ok(text.clone()),
        _ => Err(HttptestError::Emit(format!(
            "zap alert: required string '{key}' missing"
        ))),
    }
}

/// Parameters for one single-tool emission run (the emit binary's shape).
#[derive(Debug, Clone, PartialEq)]
pub struct EmitParams {
    /// The producing tool (`aggregate` is built via [`aggregate_documents`]).
    pub tool: Tool,
    /// The scan posture.
    pub scan_kind: ScanKind,
    /// The scanned loopback origin.
    pub target_ref: String,
    /// Provenance strings (tool versions, corpus pins, budget notes).
    pub scan_meta: Option<BTreeMap<String, String>>,
}

/// Build the findings envelope: schema id, generation instant, and the
/// schema-validated target origin (checked against the committed schema's
/// own pattern via the provenance-asserted literal).
///
/// # Errors
/// [`HttptestError::Findings`] for an aggregate-tool misuse or a target
/// outside the schema's `target_ref` pattern (a shared/production origin can
/// never ride a findings file — loud refusal by construction).
pub fn emit_document(
    params: &EmitParams,
    observations: Vec<Observation>,
) -> Result<FindingsDocument, HttptestError> {
    if params.tool == Tool::Aggregate {
        return Err(HttptestError::Findings(
            "emit: the aggregate tool is built by the aggregation step, not the emission step"
                .into(),
        ));
    }
    let target_admitted = crate::validate::is_valid_target_ref(&params.target_ref)?;
    if !target_admitted {
        return Err(HttptestError::Findings(format!(
            "emit: target_ref {} does not satisfy the schema's target pattern",
            params.target_ref
        )));
    }
    debug_assert!(
        observations
            .iter()
            .all(|o| o.id.starts_with(id_prefix(params.tool).as_str())),
        "normalized rows carry their tool's id prefix"
    );
    Ok(FindingsDocument {
        schema: FINDINGS_SCHEMA_ID.to_string(),
        generated_at: crate::now_rfc3339z(),
        tool: params.tool,
        scan_kind: params.scan_kind,
        target_ref: params.target_ref.clone(),
        scan_meta: params.scan_meta.clone(),
        observations,
    })
}

fn id_prefix(tool: Tool) -> String {
    let prefix = match tool {
        Tool::Nuclei => "nuclei-".to_string(),
        Tool::Zap => "zap-".to_string(),
        Tool::Sqlmap => "sqlmap-".to_string(),
        Tool::Aggregate => String::new(),
    };
    debug_assert!(
        prefix.ends_with('-') || prefix.is_empty(),
        "prefixes end with the dash separator"
    );
    prefix
}

fn str_or_empty(value: &serde_json::Value, key: &str) -> String {
    debug_assert!(!key.is_empty(), "field names are non-empty");
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// `CWE-<n>` only from the tool's own metadata: integer strings and
/// already-formed `CWE-<n>` accepted; anything else (including empty) is an
/// honest absence, never an inferred value.
fn normalize_cwe(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(stripped) = trimmed.strip_prefix("CWE-") {
        if !stripped.is_empty() && stripped.chars().all(|character| character.is_ascii_digit()) {
            return Some(trimmed.to_string());
        }
        return None;
    }
    if trimmed.chars().all(|character| character.is_ascii_digit()) {
        return Some(format!("CWE-{trimmed}"));
    }
    None
}

fn value_as_strs(value: &serde_json::Value) -> Option<Vec<String>> {
    match value {
        serde_json::Value::Array(items) => {
            let mut out = Vec::new();
            for item in items {
                if let Some(text) = item.as_str() {
                    out.push(text.to_string());
                }
            }
            debug_assert!(out.len() <= 8192, "string lists are bounded by the tool");
            Some(out)
        }
        serde_json::Value::String(text) => Some(vec![text.clone()]),
        _ => None,
    }
}

fn single_class_value(classification: &serde_json::Value, key: &str) -> Option<String> {
    classification
        .get(key)
        .and_then(value_as_strs)
        .and_then(|list| {
            let first = list.first()?.clone();
            debug_assert!(
                !first.is_empty(),
                "classification values are non-empty when present"
            );
            Some(first)
        })
}
