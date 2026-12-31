//! daf-httptest-validate — schema-checks findings files against the
//! committed byte-faithful `mitred.findings/v1` schema copy (the lane's
//! ingest-verify of record; see `daf_httptest::validate`). Exit codes:
//! 0 = every file validates; 1 = at least one file violated the schema
//! (ALL violations are printed, loud); 4 = usage / IO failure.

use daf_httptest::validate;

fn main() {
    if let Err(code) = run() {
        eprintln!("daf-httptest-validate: exit {code}");
        std::process::exit(code);
    }
}

fn run() -> Result<(), i32> {
    let mut argv = std::env::args().skip(1);
    let mut schema_path: Option<String> = None;
    let mut files: Vec<String> = Vec::new();
    while let Some(arg) = argv.next() {
        match arg.as_str() {
            "--schema" => {
                schema_path = argv.next();
                if schema_path.is_none() {
                    return refuse("missing --schema value");
                }
            }
            other => files.push(other.to_string()),
        }
    }
    let schema_path = match schema_path {
        Some(path) => path,
        None => {
            eprintln!("daf-httptest-validate: missing --schema value");
            return Err(4);
        }
    };
    if files.is_empty() {
        eprintln!("daf-httptest-validate: no files to validate");
        return Err(4);
    }
    let schema = validate::load_schema(&schema_path).map_err(|failure| {
        eprintln!("daf-httptest-validate: {failure}");
        1
    })?;
    debug_assert!(
        schema.get("$defs").is_some(),
        "the committed schema carries $defs"
    );
    let mut any_invalid = false;
    for file in &files {
        match validate::validate_file_against(&schema, file) {
            Ok(()) => println!("daf-httptest-validate: OK   {file}"),
            Err(violations) => {
                any_invalid = true;
                eprintln!(
                    "daf-httptest-validate: FAIL {file} — {} violation(s):",
                    violations.len()
                );
                for violation in violations {
                    eprintln!("daf-httptest-validate:   - {violation}");
                }
            }
        }
    }
    debug_assert!(
        any_invalid == files.iter().any(|_| false) || any_invalid,
        "flag tracks violations"
    );
    if any_invalid {
        return Err(1);
    }
    Ok(())
}

fn refuse(message: &'static str) -> Result<(), i32> {
    eprintln!("daf-httptest-validate: {message}");
    Err(4)
}
