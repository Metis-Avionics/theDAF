//! The emission seam: raw scanner tool outputs → typed
//! `mitred.findings/v1` rows. The row model is the schema's — the schema
//! itself is committed byte-faithful at `crates/daf-httptest/.scanning/
//! findings-schema.json` (provenance: [`crate::FINDINGS_SCHEMA_PROVENANCE`],
//! and the normalization rules below are the schema text's own
//! `x-mitred-mapping` rules, mirrored in code so the mapping is testable).
//!
//! Normalized mapping highlights (from the schema contract, verbatim rules):
//!   * ZAP: `id = "zap-" + pluginid`; riskcode 3/2/1/0 → high/medium/low/info;
//!     confidence 3/2/1 → high/medium/low (or the literal string forms);
//!     `cwe_id` from `cweid` when present; `request_excerpt` = the first
//!     instance's uri+method+param (+ evidence), truncated at 2000 chars;
//!     `remediation_ref` = the first 200 chars of the solution.
//!   * Nuclei: `id = "nuclei-" + kebab(template-id)`; severity verbatim;
//!     confidence high; CWE/CAPEC from the template classification; ATT&CK
//!     ids extracted ONLY from explicit attack.mitre.org reference URLs;
//!     excerpt from matched-at + curl-command.
//!   * sqlmap: blocks from the batch log; technique classes
//!     boolean-blind / error-blind / union / time-blind / stacked / unknown;
//!     confirmed injection floors at HIGH (the schema's policy mapping —
//!     sqlmap itself emits no severity); confidence high; `CWE-89` for every
//!     real technique class. An honest EMPTY run (no injectable) is a valid,
//!     loud-by-construction result: `observations: []`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The schema/version self-identifier this lane speaks.
pub const FINDINGS_SCHEMA_ID: &str = "mitred.findings/v1";
/// Deterministic excerpt cap (chars) the schema's mapping documents.
pub const REQUEST_EXCERPT_CAP: usize = 2_000;
/// Deterministic remediation-reference cap (chars) the schema documents.
pub const REMEDIATION_REF_CAP: usize = 200;

/// Which scanner produced the observations (or the aggregate merge).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tool {
    /// OWASP ZAP (passive baseline or full scan).
    Zap,
    /// Nuclei (template-driven).
    Nuclei,
    /// sqlmap (parameterized probing).
    Sqlmap,
    /// The FINDINGS job's merged artifact.
    Aggregate,
}

impl Tool {
    /// The artifact filename stem the FINDINGS job keys on.
    #[must_use]
    pub const fn file_stem(self) -> &'static str {
        match self {
            Self::Zap => "zap",
            Self::Nuclei => "nuclei",
            Self::Sqlmap => "sqlmap",
            Self::Aggregate => "all",
        }
    }

    /// The lowercase name exactly as the schema's `tool` enum writes it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Zap => "zap",
            Self::Nuclei => "nuclei",
            Self::Sqlmap => "sqlmap",
            Self::Aggregate => "aggregate",
        }
    }
}

/// Passive = observation-only posture; Active = actively manipulated target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScanKind {
    /// Passive posture (ZAP baseline; nuclei non-intrusive).
    Passive,
    /// Active posture (ZAP full; sqlmap always).
    Active,
}

impl ScanKind {
    /// The most invasive posture present: the aggregate's `scan_kind` is
    /// `active` when ANY contributor is active (the schema's aggregate rule).
    #[must_use]
    pub const fn combine(self, other: Self) -> Self {
        if matches!(self, Self::Active) || matches!(other, Self::Active) {
            Self::Active
        } else {
            Self::Passive
        }
    }
}

/// Normalized severity, in the schema's enum. The variant order IS the
/// `--fail-on` ordinal (`unknown` lowest, `critical` highest).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Legal only when the tool emitted no severity signal.
    Unknown,
    /// ZAP riskcode 0 / nuclei info.
    Info,
    /// ZAP riskcode 1.
    Low,
    /// ZAP riskcode 2 / nuclei medium.
    Medium,
    /// ZAP riskcode 3 / nuclei high — the strict gates' floor.
    High,
    /// Nuclei critical.
    Critical,
}

impl Severity {
    /// Map a ZAP `riskcode` integer string exactly as the schema's mapping
    /// states: `3->high 2->medium 1->low 0->info`; absent/other values are
    /// honest `Unknown`, never a silent downgrade to info.
    #[must_use]
    pub fn from_zap_riskcode(riskcode: &str) -> Self {
        debug_assert!(
            !riskcode.contains('\n'),
            "risk codes are single-line tokens"
        );
        match riskcode {
            "3" => Self::High,
            "2" => Self::Medium,
            "1" => Self::Low,
            "0" => Self::Info,
            _ => Self::Unknown,
        }
    }

    /// Map a nuclei `info.severity` verbatim; anything outside the tool's
    /// enum is `Unknown`.
    #[must_use]
    pub fn from_nuclei(severity: &str) -> Self {
        debug_assert!(!severity.contains('\n'), "severity tokens are single-line");
        match severity {
            "critical" => Self::Critical,
            "high" => Self::High,
            "medium" => Self::Medium,
            "low" => Self::Low,
            "info" => Self::Info,
            _ => Self::Unknown,
        }
    }
}

/// Normalized confidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    /// The tool confirmed it (ZAP confidence 3 / nuclei matcher hit).
    High,
    /// ZAP confidence 2.
    Medium,
    /// ZAP confidence 1.
    Low,
    /// The tool emitted no confidence signal.
    Unknown,
    /// ZAP's literal false-positive verdict.
    #[serde(rename = "false-positive")]
    FalsePositive,
}

impl Confidence {
    /// Map a ZAP confidence value — the integer forms first (3/2/1), then
    /// the literal string forms the report can carry.
    #[must_use]
    pub fn from_zap(confidence: &str) -> Self {
        debug_assert!(
            !confidence.contains('\n'),
            "confidence tokens are single-line"
        );
        match confidence {
            "3" => Self::High,
            "2" => Self::Medium,
            "1" => Self::Low,
            s if s.eq_ignore_ascii_case("High") => Self::High,
            s if s.eq_ignore_ascii_case("Medium") => Self::Medium,
            s if s.eq_ignore_ascii_case("Low") => Self::Low,
            s if s.eq_ignore_ascii_case("False Positive") => Self::FalsePositive,
            _ => Self::Unknown,
        }
    }
}

/// One normalized finding row (the schema's `#/$defs/observation`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    /// Stable kebab-case id, derived per tool (see module docs).
    pub id: String,
    /// The tool's own title, verbatim.
    pub title: String,
    /// The tool's own finding-class identifier.
    pub tool_id: String,
    /// Normalized severity.
    pub severity: Severity,
    /// Normalized confidence.
    pub confidence: Confidence,
    /// `CWE-<n>` only when the tool's own metadata carried one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwe_id: Option<String>,
    /// `CAPEC-<n>` only when the tool's own metadata carried one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capec_id: Option<String>,
    /// ATT&CK ids only from explicit tool-provided references.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_ids: Option<Vec<String>>,
    /// Nuclei template-id verbatim (nuclei findings only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_id: Option<String>,
    /// The minimal request/response evidence, truncated at the cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_excerpt: Option<String>,
    /// Verbatim fix guidance reference, when the tool provided one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediation_ref: Option<String>,
}

/// A complete findings document (the schema's top-level shape).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FindingsDocument {
    /// The schema/version self-identifier.
    pub schema: String,
    /// UTC `YYYY-MM-DDTHH:MM:SSZ` instant of emission.
    pub generated_at: String,
    /// The producing tool.
    pub tool: Tool,
    /// The scan posture.
    pub scan_kind: ScanKind,
    /// The scanned loopback origin (`http(s)://<ip>:<port>`).
    pub target_ref: String,
    /// Provenance strings (tool versions, corpus pins, run ids).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_meta: Option<BTreeMap<String, String>>,
    /// Zero or more normalized rows (an empty array is a valid, loud result).
    pub observations: Vec<Observation>,
}

/// Truncate deterministically at the documented cap (char-boundary safe).
#[must_use]
pub fn truncate_chars(input: &str, cap: usize) -> String {
    if input.chars().count() <= cap {
        return input.to_string();
    }
    let truncated: String = input.chars().take(cap).collect();
    debug_assert!(truncated.chars().count() <= cap, "truncation cap held");
    truncated
}

/// Kebab-case an id fragment exactly as the schema's mapping documents:
/// lowercase, every non `[a-z0-9]` byte becomes `-`, collapses to one `-`,
/// trims leading `-`, refuses empties (`unknown` fallback).
#[must_use]
pub fn kebab(fragment: &str) -> String {
    let mut out = String::with_capacity(fragment.len());
    let mut last_dash = true;
    for char in fragment.to_lowercase().chars() {
        let kebab_byte = char.is_ascii_lowercase() || char.is_ascii_digit();
        if kebab_byte {
            out.push(char);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_end_matches('-');
    if trimmed.is_empty() {
        return "unknown".to_string();
    }
    let built = trimmed.to_string();
    debug_assert!(!built.starts_with('-'), "kebab ids never start with a dash");
    built
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn severity_and_confidence_mappings_follow_the_schema() {
        assert_eq!(
            Severity::from_zap_riskcode("3"),
            Severity::High,
            "schema mapping: 3->high"
        );
        assert_eq!(Severity::from_zap_riskcode("2"), Severity::Medium);
        assert_eq!(Severity::from_zap_riskcode("1"), Severity::Low);
        assert_eq!(Severity::from_zap_riskcode("0"), Severity::Info);
        assert_eq!(
            Severity::from_zap_riskcode("9"),
            Severity::Unknown,
            "honest unknown"
        );
        assert_eq!(Severity::from_nuclei("critical"), Severity::Critical);
        assert_eq!(Severity::from_nuclei("high"), Severity::High);
        assert_eq!(Severity::from_nuclei("weird"), Severity::Unknown);
        assert_eq!(Confidence::from_zap("3"), Confidence::High);
        assert_eq!(
            Confidence::from_zap("False Positive"),
            Confidence::FalsePositive
        );
        assert_eq!(Confidence::from_zap("bogus"), Confidence::Unknown);
        // The ordinal: unknown < info < low < medium < high < critical.
        assert!(Severity::Unknown < Severity::Info);
        assert!(Severity::High < Severity::Critical);
        assert!(Severity::High >= Severity::High);
    }

    #[test]
    fn scan_kind_and_kebab_rules() {
        assert_eq!(
            ScanKind::Passive.combine(ScanKind::Active),
            ScanKind::Active
        );
        assert_eq!(
            ScanKind::Passive.combine(ScanKind::Passive),
            ScanKind::Passive
        );
        assert_eq!(kebab("CVE-2024-1234"), "cve-2024-1234");
        assert_eq!(kebab("boolean blind"), "boolean-blind");
        assert_eq!(kebab("!!!"), "unknown", "empties refuse to render");
        assert_eq!(kebab("--x--"), "x", "leading and trailing dashes trim");
    }

    #[test]
    fn truncation_is_char_safe_and_capped() {
        assert_eq!(truncate_chars("abc", 10), "abc");
        assert_eq!(truncate_chars("abc", 2), "ab");
        assert_eq!(truncate_chars(&"é".repeat(10), 3), "ééé", "char boundary");
    }
}
