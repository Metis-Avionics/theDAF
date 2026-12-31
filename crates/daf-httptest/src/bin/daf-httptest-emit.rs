//! daf-httptest-emit — normalizes ONE raw tool artifact into a
//! `mitred.findings/v1` document (see `daf_httptest::findings`). Exit codes:
//! 0 = emitted; 2 = the `--fail-on` threshold was met; 3 = schema
//! self-check violations; 4 = usage / IO failures. All loud, none silent.

use std::collections::BTreeMap;
use std::path::Path;

use daf_httptest::emit::{FindingsDocument, Observation, ScanKind, Severity, Tool};
use daf_httptest::findings::{EmitParams, emit_document};

fn main() {
    if let Err((code, message)) = run() {
        eprintln!("daf-httptest-emit: {message}");
        eprintln!("daf-httptest-emit: exit {code}");
        std::process::exit(code);
    }
}

fn run() -> Result<(), (i32, String)> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let parsed = parse_argv(&argv).map_err(|message| (4, message))?;
    let observations =
        read_and_normalize(parsed.tool, &parsed.input).map_err(|message| (4, message))?;
    let document = emit_document(
        &EmitParams {
            tool: parsed.tool,
            scan_kind: parsed.scan_kind,
            target_ref: parsed.target.clone(),
            scan_meta: parsed.scan_meta.clone(),
        },
        observations,
    )
    .map_err(|e| (4, e.to_string()))?;
    write_document(&document, &parsed.output).map_err(|message| (4, message))?;
    println!(
        "daf-httptest-emit: wrote {} (tool={} scan_kind={:?}) with {} observation(s)",
        parsed.output,
        parsed.tool.name(),
        document.scan_kind,
        document.observations.len()
    );
    if let Some(schema_path) = parsed.schema {
        self_check(&document, &schema_path)?;
    }
    evaluate_gate(&document, parsed.fail_on)?;
    debug_assert!(!parsed.output.is_empty(), "output asserted before exit");
    Ok(())
}

struct ParsedEmit {
    tool: Tool,
    input: String,
    output: String,
    scan_kind: ScanKind,
    target: String,
    scan_meta: Option<BTreeMap<String, String>>,
    fail_on: Option<Severity>,
    schema: Option<String>,
}

fn parse_argv(argv: &[String]) -> Result<ParsedEmit, String> {
    let mut tool: Option<Tool> = None;
    let mut input: Option<String> = None;
    let mut output: Option<String> = None;
    let mut scan_kind = ScanKind::Passive;
    let mut target = String::new();
    let mut scan_meta: BTreeMap<String, String> = BTreeMap::new();
    let mut fail_on: Option<Severity> = None;
    let mut schema: Option<String> = None;
    let mut index = 0;
    while index < argv.len() {
        match argv[index].as_str() {
            "--tool" => {
                tool = Some(parse_tool(value_at(argv, index + 1)?.as_str())?);
                index += 2;
            }
            "--input" => {
                input = Some(value_at(argv, index + 1)?);
                index += 2;
            }
            "--output" => {
                output = Some(value_at(argv, index + 1)?);
                index += 2;
            }
            "--scan-kind" => {
                scan_kind = parse_scan_kind(value_at(argv, index + 1)?.as_str())?;
                index += 2;
            }
            "--target" => {
                target = value_at(argv, index + 1)?;
                index += 2;
            }
            "--scan-meta" => {
                scan_meta = parse_scan_meta(value_at(argv, index + 1)?.as_str())?;
                index += 2;
            }
            "--fail-on" => {
                fail_on = Some(parse_severity(value_at(argv, index + 1)?.as_str())?);
                index += 2;
            }
            "--schema" => {
                schema = Some(value_at(argv, index + 1)?);
                index += 2;
            }
            other => return Err(format!("unknown emit argument {other}")),
        }
    }
    Ok(ParsedEmit {
        tool: tool.ok_or_else(|| "missing --tool".to_string())?,
        input: input.ok_or_else(|| "missing --input".to_string())?,
        output: output.ok_or_else(|| "missing --output".to_string())?,
        scan_kind,
        target,
        scan_meta: (!scan_meta.is_empty()).then_some(scan_meta),
        fail_on,
        schema,
    })
}

fn read_and_normalize(tool: Tool, input: &str) -> Result<Vec<Observation>, String> {
    debug_assert!(!input.is_empty(), "input paths are non-empty strings");
    let raw = std::fs::read_to_string(Path::new(input))
        .map_err(|e| format!("tool artifact unreadable at {input}: {e}"))?;
    match tool {
        Tool::Zap => {
            let parsed: serde_json::Value =
                serde_json::from_str(&raw).map_err(|e| format!("zap report is not JSON: {e}"))?;
            daf_httptest::findings::normalize_zap_report(&parsed).map_err(|e| e.to_string())
        }
        Tool::Nuclei => {
            daf_httptest::findings::normalize_nuclei_jsonl(&raw).map_err(|e| e.to_string())
        }
        Tool::Sqlmap => Ok(daf_httptest::findings::normalize_sqlmap_log(&raw)),
        Tool::Aggregate => {
            Err("the aggregate document is built by daf-httptest-aggregate".to_string())
        }
    }
}

fn write_document(document: &FindingsDocument, output: &str) -> Result<(), String> {
    debug_assert!(!output.is_empty(), "output paths are non-empty strings");
    let rendered = serde_json::to_vec_pretty(document).map_err(|e| format!("serialize: {e}"))?;
    if let Some(parent) = Path::new(output).parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("output dir {}: {e}", parent.display()))?;
    }
    std::fs::write(Path::new(output), rendered).map_err(|e| format!("write {output}: {e}"))
}

fn self_check(document: &FindingsDocument, schema_path: &str) -> Result<(), (i32, String)> {
    let schema =
        daf_httptest::validate::load_schema(schema_path).map_err(|e| (3, e.to_string()))?;
    let value = serde_json::to_value(document).map_err(|e| (3, format!("serialize: {e}")))?;
    let violations = daf_httptest::validate::validate_document(&value, &schema);
    if violations.is_empty() {
        return Ok(());
    }
    for violation in &violations {
        eprintln!("daf-httptest-emit: SCHEMA VIOLATION: {violation}");
    }
    Err((3, format!("{} violation(s)", violations.len())))
}

fn evaluate_gate(
    document: &FindingsDocument,
    fail_on: Option<Severity>,
) -> Result<(), (i32, String)> {
    debug_assert!(
        document.observations.iter().all(|o| !o.id.is_empty()),
        "ids are present in emitted rows"
    );
    match fail_on {
        None => Ok(()),
        Some(threshold) => {
            let at_or_above = document
                .observations
                .iter()
                .filter(|o| o.severity >= threshold)
                .count();
            if at_or_above > 0 {
                return Err((
                    2,
                    format!("{at_or_above} observation(s) at or above the --fail-on floor"),
                ));
            }
            println!("daf-httptest-emit: clean under --fail-on");
            Ok(())
        }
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

fn parse_tool(raw: &str) -> Result<Tool, String> {
    match raw {
        "zap" => Ok(Tool::Zap),
        "nuclei" => Ok(Tool::Nuclei),
        "sqlmap" => Ok(Tool::Sqlmap),
        other => Err(format!(
            "--tool {other}: the lane's tools are zap|nuclei|sqlmap"
        )),
    }
}

fn parse_scan_kind(raw: &str) -> Result<ScanKind, String> {
    match raw {
        "passive" => Ok(ScanKind::Passive),
        "active" => Ok(ScanKind::Active),
        other => Err(format!("--scan-kind {other}: passive|active")),
    }
}

fn parse_severity(raw: &str) -> Result<Severity, String> {
    match raw {
        "critical" => Ok(Severity::Critical),
        "high" => Ok(Severity::High),
        "medium" => Ok(Severity::Medium),
        "low" => Ok(Severity::Low),
        "info" => Ok(Severity::Info),
        "unknown" => Ok(Severity::Unknown),
        other => Err(format!("--fail-on {other}: use a schema severity name")),
    }
}

fn parse_scan_meta(raw: &str) -> Result<BTreeMap<String, String>, String> {
    let parsed: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("--scan-meta is not JSON: {e}"))?;
    let object = parsed
        .as_object()
        .ok_or_else(|| "--scan-meta must be a JSON object of strings".to_string())?;
    let mut strings = BTreeMap::new();
    for (key, value) in object {
        let text = value
            .as_str()
            .ok_or_else(|| format!("--scan-meta key {key:?} must be a string"))?;
        strings.insert(key.clone(), text.to_string());
    }
    debug_assert!(
        strings.values().all(|v| !v.is_empty()),
        "meta values are non-empty strings"
    );
    Ok(strings)
}
