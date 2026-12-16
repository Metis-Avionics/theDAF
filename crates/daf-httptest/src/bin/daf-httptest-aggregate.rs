//! daf-httptest-aggregate — merges the per-tool findings artifacts into the
//! ONE `mitred.findings/v1` aggregate + renders the job summary with the
//! LOUD missing-tool rows (see `daf_httptest::findings`). Exit codes:
//! 0 = aggregated (missing tools are loud rows, not failures); 1 = a
//! contributed artifact violated the schema; 4 = usage / IO failure.

use std::collections::BTreeMap;
use std::path::Path;

use daf_httptest::emit::{FINDINGS_SCHEMA_ID, Tool};
use daf_httptest::findings::{MissingTool, TOOL_ORDER, aggregate_documents};

fn main() {
    if let Err((code, message)) = run() {
        eprintln!("daf-httptest-aggregate: {message}");
        eprintln!("daf-httptest-aggregate: exit {code}");
        std::process::exit(code);
    }
}

fn run() -> Result<(), (i32, String)> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = parse_argv(&argv).map_err(|message| (4, message))?;
    let schema =
        daf_httptest::validate::load_schema(&args.schema).map_err(|e| (4, e.to_string()))?;
    let mut contributed: Vec<daf_httptest::emit::FindingsDocument> = Vec::new();
    let artifact_names = collect_artifacts(&args.findings_dir, &args.output)?;
    for name in artifact_names {
        let path = join_dir(&args.findings_dir, &name);
        let document = load_document(&path)?;
        daf_httptest::validate::validate_file_against(&schema, &path)
            .map_err(|violations| (1, format!("{path}: {} violation(s)", violations.len())))?;
        contributed.push(document);
    }
    let outcome =
        aggregate_documents(&contributed, &args.expected).map_err(|e| (4, e.to_string()))?;
    debug_assert_eq!(
        outcome.document.schema, FINDINGS_SCHEMA_ID,
        "aggregate carries the id"
    );
    write_document(&outcome.document, &args.output).map_err(|message| (4, message))?;
    validate_aggregate(&outcome.document, &schema)?;
    write_summary(outcome, &args)?;
    Ok(())
}

struct AggregateArgs {
    schema: String,
    findings_dir: String,
    output: String,
    expected: Vec<MissingTool>,
    summary: Option<String>,
    step_summary: bool,
}

fn parse_argv(argv: &[String]) -> Result<AggregateArgs, String> {
    let mut schema: Option<String> = None;
    let mut findings_dir: Option<String> = None;
    let mut output: Option<String> = None;
    let mut expected_names: Vec<String> = Vec::new();
    let mut overrides: BTreeMap<String, String> = BTreeMap::new();
    let mut summary: Option<String> = None;
    let mut step_summary = false;
    let mut index = 0;
    while index < argv.len() {
        match argv[index].as_str() {
            "--schema" => {
                schema = Some(value_at(argv, index + 1)?);
                index += 2;
            }
            "--findings-dir" => {
                findings_dir = Some(value_at(argv, index + 1)?);
                index += 2;
            }
            "--output" => {
                output = Some(value_at(argv, index + 1)?);
                index += 2;
            }
            "--expected" => {
                expected_names = value_at(argv, index + 1)?
                    .split(',')
                    .map(str::to_string)
                    .collect();
                index += 2;
            }
            "--missing" => {
                let pair = value_at(argv, index + 1)?;
                let (tool, reason) = pair
                    .split_once('=')
                    .ok_or_else(|| format!("--missing {pair}: want tool=reason"))?;
                overrides.insert(tool.to_string(), reason.to_string());
                index += 2;
            }
            "--summary" => {
                summary = Some(value_at(argv, index + 1)?);
                index += 2;
            }
            "--step-summary" => {
                step_summary = true;
                index += 1;
            }
            other => return Err(format!("unknown aggregate argument {other}")),
        }
    }
    let expected = expected_names
        .iter()
        .map(|name| parse_tool(name))
        .collect::<Result<Vec<Tool>, _>>()?;
    debug_assert!(
        expected.iter().all(|t| TOOL_ORDER.contains(t)),
        "expected tools ride the schema's aggregate order"
    );
    let with_reasons = expected
        .into_iter()
        .map(|tool| {
            let reason = overrides.get(tool.name()).cloned().unwrap_or_else(|| {
                "no findings artifact ingested for this tool this run".to_string()
            });
            MissingTool { tool, reason }
        })
        .collect();
    Ok(AggregateArgs {
        schema: schema.ok_or_else(|| "missing --schema".to_string())?,
        findings_dir: findings_dir.ok_or_else(|| "missing --findings-dir".to_string())?,
        output: output.ok_or_else(|| "missing --output".to_string())?,
        expected: with_reasons,
        summary,
        step_summary,
    })
}

fn collect_artifacts(dir: &str, output: &str) -> Result<Vec<String>, (i32, String)> {
    let entries =
        std::fs::read_dir(Path::new(dir)).map_err(|e| (4, format!("findings dir {dir}: {e}")))?;
    let mut names: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("findings-") && name.ends_with(".json") {
            names.push(name);
        }
    }
    let output_name = Path::new(output)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    names.retain(|name| *name != output_name);
    names.sort();
    debug_assert!(names.iter().all(|n| n.ends_with(".json")), "artifact names");
    Ok(names)
}

fn load_document(path: &str) -> Result<daf_httptest::emit::FindingsDocument, (i32, String)> {
    let text = std::fs::read_to_string(Path::new(path))
        .map_err(|e| (4, format!("unreadable findings artifact {path}: {e}")))?;
    serde_json::from_str(&text).map_err(|e| (1, format!("{path}: not a findings document: {e}")))
}

fn validate_aggregate(
    document: &daf_httptest::emit::FindingsDocument,
    schema: &serde_json::Value,
) -> Result<(), (i32, String)> {
    let value =
        serde_json::to_value(document).map_err(|e| (1, format!("aggregate serialize: {e}")))?;
    let violations = daf_httptest::validate::validate_document(&value, schema);
    debug_assert!(
        violations.iter().all(|v| !v.is_empty()),
        "violation rows are non-empty"
    );
    if violations.is_empty() {
        return Ok(());
    }
    for violation in &violations {
        eprintln!("daf-httptest-aggregate: AGGREGATE VIOLATION: {violation}");
    }
    Err((
        1,
        format!(
            "aggregate violated the schema in {} place(s)",
            violations.len()
        ),
    ))
}

fn write_summary(
    outcome: daf_httptest::findings::AggregateOutcome,
    args: &AggregateArgs,
) -> Result<(), (i32, String)> {
    let summary = daf_httptest::findings::render_summary(&outcome);
    if let Some(path) = &args.summary {
        std::fs::write(Path::new(path), summary.as_bytes())
            .map_err(|e| (4, format!("summary write: {e}")))?;
    }
    if args.step_summary {
        let target = std::env::var("GITHUB_STEP_SUMMARY").map_err(|_e| {
            (
                4,
                "--step-summary set but GITHUB_STEP_SUMMARY is absent".to_string(),
            )
        })?;
        std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&target)
            .and_then(|mut file| std::io::Write::write_all(&mut file, summary.as_bytes()))
            .map_err(|e| (4, format!("step summary append: {e}")))?;
    }
    println!(
        "daf-httptest-aggregate: {} observation(s) aggregated; {} loud missing-tool row(s)",
        outcome.document.observations.len(),
        outcome.missing.len()
    );
    Ok(())
}

fn write_document(
    document: &daf_httptest::emit::FindingsDocument,
    output: &str,
) -> Result<(), String> {
    let rendered = serde_json::to_vec_pretty(document).map_err(|e| format!("serialize: {e}"))?;
    if let Some(parent) = Path::new(output).parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("output dir: {e}"))?;
    }
    std::fs::write(Path::new(output), rendered).map_err(|e| format!("write {output}: {e}"))
}

fn join_dir(dir: &str, name: &str) -> String {
    Path::new(dir).join(name).display().to_string()
}

fn value_at(argv: &[String], index: usize) -> Result<String, String> {
    argv.get(index)
        .cloned()
        .ok_or_else(|| "missing argument value".to_string())
}

fn parse_tool(raw: &str) -> Result<Tool, String> {
    match raw {
        "zap" => Ok(Tool::Zap),
        "nuclei" => Ok(Tool::Nuclei),
        "sqlmap" => Ok(Tool::Sqlmap),
        other => Err(format!("--expected {other}: tools are zap|nuclei|sqlmap")),
    }
}
