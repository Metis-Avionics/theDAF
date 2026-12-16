//! daf-httptest-sqlmap-targets — derives the sqlmap target files from the
//! boot state + endpoints manifest (the parameterized of-record surfaces
//! only). Output: a URL list file (`-m` multi-target input) and a TSV of
//! POST probes (`id\tURL\tJSON-body`). Exit codes: 0 = written; 4 = usage /
//! IO failure; 1 = the base URL does not match the booted state (a typo'd
//! base is a loud refusal, never a scan against the wrong origin).

use std::path::Path;

fn main() {
    if let Err((code, message)) = run() {
        eprintln!("daf-httptest-sqlmap-targets: {message}");
        eprintln!("daf-httptest-sqlmap-targets: exit {code}");
        std::process::exit(code);
    }
}

fn run() -> Result<(), (i32, String)> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = parse_argv(&argv).map_err(|message| (4, message))?;
    let state = read_state(&args.state)?;
    if state.target_ref != args.base {
        return Err((
            1,
            format!(
                "base {} does not match the booted state's target_ref {}",
                args.base, state.target_ref
            ),
        ));
    }
    let urls = derive_urls(&args.base, &state.fixture_resource_id);
    let posts = derive_posts(&args.base);
    debug_assert!(
        urls.iter().any(|u| u.contains("/scan-probe")),
        "the scanner route IS targeted"
    );
    write_file(&args.urls_out, format!("{}\n", urls.join("\n")).as_bytes())?;
    write_file(&args.posts_out, posts.as_bytes())?;
    println!(
        "daf-httptest-sqlmap-targets: {} GET url(s) + {} POST probe(s); scanner route included for the honest no-database run",
        urls.len(),
        posts.lines().count()
    );
    Ok(())
}

struct TargetArgs {
    state: String,
    base: String,
    urls_out: String,
    posts_out: String,
}

struct BootedState {
    target_ref: String,
    fixture_resource_id: String,
}

fn parse_argv(argv: &[String]) -> Result<TargetArgs, String> {
    let mut state: Option<String> = None;
    let mut base: Option<String> = None;
    let mut urls_out: Option<String> = None;
    let mut posts_out: Option<String> = None;
    let mut index = 0;
    while index < argv.len() {
        match argv[index].as_str() {
            "--state" => {
                state = Some(value_at(argv, index + 1)?);
                index += 2;
            }
            "--base" => {
                base = Some(value_at(argv, index + 1)?);
                index += 2;
            }
            "--urls" => {
                urls_out = Some(value_at(argv, index + 1)?);
                index += 2;
            }
            "--posts" => {
                posts_out = Some(value_at(argv, index + 1)?);
                index += 2;
            }
            other => return Err(format!("unknown sqlmap-targets argument {other}")),
        }
    }
    let parsed = TargetArgs {
        state: state.ok_or_else(|| "missing --state".to_string())?,
        base: base.ok_or_else(|| "missing --base".to_string())?,
        urls_out: urls_out.ok_or_else(|| "missing --urls".to_string())?,
        posts_out: posts_out.ok_or_else(|| "missing --posts".to_string())?,
    };
    debug_assert!(!parsed.base.is_empty(), "base asserted non-empty");
    Ok(parsed)
}

fn read_state(path: &str) -> Result<BootedState, (i32, String)> {
    let text = std::fs::read_to_string(Path::new(path))
        .map_err(|e| (4, format!("boot state unreadable at {path}: {e}")))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| (4, format!("boot state not JSON: {e}")))?;
    let target_ref = value
        .get("target_ref")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| (1, "boot state: missing target_ref".to_string()))?
        .to_string();
    let fixture_resource_id = value
        .get("fixture")
        .and_then(|fixture| fixture.get("resource_id"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    debug_assert!(!target_ref.is_empty(), "the booted state names its origin");
    Ok(BootedState {
        target_ref,
        fixture_resource_id,
    })
}

fn derive_urls(base: &str, fixture_resource_id: &str) -> Vec<String> {
    let mut urls: Vec<String> = Vec::new();
    // The ONE parameterized scanner route (the recorded sqlmap surface).
    urls.push(format!("{base}/scan-probe?name=scanner-name-1"));
    // The façade's recorded path-param route, over the boot fixture.
    if !fixture_resource_id.is_empty() {
        urls.push(format!("{base}/query/{fixture_resource_id}"));
    }
    // The non-parameterized control (probes here prove the base is wrong
    // rather than finding SQL — the honest control surface).
    urls.push(format!("{base}/healthz"));
    debug_assert!(
        urls.iter().all(|u| u.starts_with("https://")),
        "TLS origin of record"
    );
    urls
}

fn derive_posts(base: &str) -> String {
    static BODY: &str = r#"{"resource_type":"scan-fixture","data":{"kind":"scan-fixture-value"}}"#;
    let posts = format!("data-probe\t{base}/data\t{BODY}\n");
    debug_assert!(posts.lines().count() == 1, "one POST fixture probe");
    posts
}

fn write_file(path: &str, bytes: &[u8]) -> Result<(), (i32, String)> {
    if let Some(parent) = Path::new(path).parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| (4, format!("dir {}: {e}", parent.display())))?;
    }
    std::fs::write(Path::new(path), bytes).map_err(|e| (4, format!("write {path}: {e}")))?;
    debug_assert!(Path::new(path).exists(), "target files persist");
    Ok(())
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
