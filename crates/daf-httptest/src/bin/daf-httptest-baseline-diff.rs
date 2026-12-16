//! daf-httptest-baseline-diff — the strict weekly ZAP gate: fails on NEW
//! high-risk observations not yet fingerprinted in the committed baseline
//! (the baseline file itself is a mitred.findings/v1 document whose
//! observations are the accepted noise floor; fingerprint = `tool_id|title|
//! path` as the schema contract documents). Exit codes: 0 = pass; 2 = new
//! high-risk observations exist (triage them; extend the baseline by
//! reviewed PR if they are accepted noise); 4 = usage / IO failure.

use daf_httptest::emit::{FindingsDocument, Severity};
use daf_httptest::findings::{baseline_diff, severity_name};

fn main() {
    if let Err((code, message)) = run() {
        eprintln!("daf-httptest-baseline-diff: {message}");
        eprintln!("daf-httptest-baseline-diff: exit {code}");
        std::process::exit(code);
    }
}

fn run() -> Result<(), (i32, String)> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = parse_argv(&argv).map_err(|message| (4, message))?;
    let baseline = load(&args.baseline)?;
    let current = load(&args.findings)?;
    let outcome =
        baseline_diff(&baseline, &current, args.min_severity).map_err(|e| (4, e.to_string()))?;
    println!(
        "baseline_diff: {} current observation(s) vs {} baseline-fingerprinted; threshold >= {}",
        current.observations.len(),
        baseline.observations.len(),
        severity_name(args.min_severity)
    );
    if outcome.passed {
        debug_assert!(outcome.new_findings.is_empty(), "pass means none new");
        println!("baseline_diff: PASS — no new high-risk observations vs baseline");
        return Ok(());
    }
    for observation in &outcome.new_findings {
        eprintln!(
            "  - [{}] {} (tool_id={}) :: {}",
            severity_name(observation.severity),
            observation.title,
            observation.tool_id,
            observation.request_excerpt.clone().unwrap_or_default()
        );
    }
    Err((
        2,
        format!(
            "STRICT GATE FAILED — {} new high-risk observation(s) not in the committed baseline",
            outcome.new_findings.len()
        ),
    ))
}

struct DiffArgs {
    baseline: String,
    findings: String,
    min_severity: Severity,
}

fn parse_argv(argv: &[String]) -> Result<DiffArgs, String> {
    let mut baseline: Option<String> = None;
    let mut findings: Option<String> = None;
    let mut min_severity = Severity::High;
    let mut index = 0;
    while index < argv.len() {
        match argv[index].as_str() {
            "--baseline" => {
                baseline = Some(value_at(argv, index + 1)?);
                index += 2;
            }
            "--findings" => {
                findings = Some(value_at(argv, index + 1)?);
                index += 2;
            }
            "--min-severity" => {
                min_severity = parse_severity(&value_at(argv, index + 1)?)?;
                index += 2;
            }
            other => return Err(format!("unknown baseline-diff argument {other}")),
        }
    }
    let parsed = DiffArgs {
        baseline: baseline.ok_or_else(|| "missing --baseline".to_string())?,
        findings: findings.ok_or_else(|| "missing --findings".to_string())?,
        min_severity,
    };
    debug_assert!(
        !parsed.baseline.is_empty() && !parsed.findings.is_empty(),
        "paths are non-empty"
    );
    Ok(parsed)
}

fn load(path: &str) -> Result<FindingsDocument, (i32, String)> {
    let text =
        std::fs::read_to_string(path).map_err(|e| (4, format!("unreadable at {path}: {e}")))?;
    serde_json::from_str(&text).map_err(|e| (4, format!("{path}: not findings JSON: {e}")))
}

fn parse_severity(raw: &str) -> Result<Severity, String> {
    match raw {
        "high" => Ok(Severity::High),
        "medium" => Ok(Severity::Medium),
        "low" => Ok(Severity::Low),
        "info" => Ok(Severity::Info),
        other => Err(format!("--min-severity {other}: use low|medium|high")),
    }
}

fn value_at(argv: &[String], index: usize) -> Result<String, String> {
    debug_assert!(
        argv.iter().all(|a| !a.is_empty()),
        "argv holds non-empty tokens"
    );
    argv.get(index)
        .cloned()
        .ok_or_else(|| "missing argument value".to_string())
}
