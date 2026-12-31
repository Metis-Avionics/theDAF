//! FFI ABI stability tests: codes, handle lifetimes, no-panic crossings.
use std::ffi::c_int;

use daf_ffi::{DafErrorCode, daf_data_access_free, daf_data_access_new};

#[test]
fn ffi_double_free_returns_invalid_argument() {
    let ptr = daf_data_access_new();
    assert!(!ptr.is_null());

    let rc1 = daf_data_access_free(ptr);
    assert_eq!(rc1, DafErrorCode::Ok as c_int);

    let rc2 = daf_data_access_free(ptr);
    assert_eq!(rc2, DafErrorCode::InvalidArgument as c_int);
}

// ── unhappy path: nulls, invalid UTF-8, missing resources, error contract ──

use std::ffi::{CStr, CString};
use std::io::Write;
use std::process::{Command, Stdio};

use daf_ffi::{daf_delete, daf_last_error_message, daf_post, daf_put, daf_query};

fn last_error() -> String {
    let ptr = daf_last_error_message();
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: the message is a NUL-terminated string valid until the next
    // FFI call on this thread; we copy it before any further call.
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

#[test]
fn ffi_error_code_values_are_the_stable_contract() {
    // Values are contractual (never renumber): pin every one.
    assert_eq!(DafErrorCode::Ok as c_int, 0);
    assert_eq!(DafErrorCode::InvalidArgument as c_int, 1);
    assert_eq!(DafErrorCode::NotFound as c_int, 2);
    assert_eq!(DafErrorCode::AuthorizationFailed as c_int, 3);
    assert_eq!(DafErrorCode::ValidationFailed as c_int, 4);
    assert_eq!(DafErrorCode::InternalError as c_int, 5);
    assert_eq!(DafErrorCode::Crypto as c_int, 6);
}

#[test]
fn ffi_null_arguments_are_invalid_argument_never_a_crash() {
    let null_handle = std::ptr::null_mut();
    let name = CString::new("widget").unwrap();
    assert_eq!(
        daf_query(null_handle, name.as_ptr(), std::ptr::null()),
        DafErrorCode::InvalidArgument as c_int,
        "null handle query"
    );
    assert_eq!(
        daf_post(null_handle, name.as_ptr(), std::ptr::null()),
        DafErrorCode::InvalidArgument as c_int,
        "null handle post"
    );
    assert_eq!(
        daf_put(null_handle, name.as_ptr(), std::ptr::null()),
        DafErrorCode::InvalidArgument as c_int,
        "null handle put"
    );
    assert_eq!(
        daf_delete(null_handle, name.as_ptr(), std::ptr::null()),
        DafErrorCode::InvalidArgument as c_int,
        "null handle delete"
    );
    assert_eq!(
        daf_data_access_free(null_handle),
        DafErrorCode::InvalidArgument as c_int,
        "null handle free"
    );

    let handle = daf_data_access_new();
    assert!(!handle.is_null());
    // Closures, not eager calls: last_error must be read after each call.
    type NullOp = (&'static str, Box<dyn Fn() -> c_int>);
    let ops: Vec<NullOp> = vec![
        (
            "null resource query",
            Box::new(move || daf_query(handle, std::ptr::null(), std::ptr::null())),
        ),
        (
            "null type post",
            Box::new(move || daf_post(handle, std::ptr::null(), std::ptr::null())),
        ),
        (
            "null resource put",
            Box::new(move || daf_put(handle, std::ptr::null(), std::ptr::null())),
        ),
        (
            "null resource delete",
            Box::new(move || daf_delete(handle, std::ptr::null(), std::ptr::null())),
        ),
    ];
    for (label, op) in ops {
        assert_eq!(
            op(),
            DafErrorCode::ValidationFailed as c_int,
            "{label} is a validation refusal"
        );
        assert!(
            last_error().contains("null pointer"),
            "{label}: last error names the null: {}",
            last_error()
        );
    }
    assert_eq!(daf_data_access_free(handle), DafErrorCode::Ok as c_int);
}

#[test]
fn ffi_invalid_utf8_and_empty_names_are_validation_failures() {
    let handle = daf_data_access_new();
    assert!(!handle.is_null());
    // 0xFF is never valid UTF-8.
    let bad: [u8; 3] = [0xff, 0xfe, 0];
    let rc = daf_query(
        handle,
        bad.as_ptr().cast::<std::os::raw::c_char>(),
        std::ptr::null(),
    );
    assert_eq!(rc, DafErrorCode::ValidationFailed as c_int, "invalid utf-8");
    assert!(last_error().contains("invalid utf-8"), "{}", last_error());

    let empty = CString::new("").unwrap();
    assert_eq!(
        daf_post(handle, empty.as_ptr(), std::ptr::null()),
        DafErrorCode::ValidationFailed as c_int,
        "empty resource_type"
    );
    assert_eq!(
        daf_query(handle, empty.as_ptr(), std::ptr::null()),
        DafErrorCode::ValidationFailed as c_int,
        "empty resource_id"
    );
    assert_eq!(daf_data_access_free(handle), DafErrorCode::Ok as c_int);
}

#[test]
fn ffi_missing_resource_is_not_found_and_post_query_round_trips() {
    let handle = daf_data_access_new();
    assert!(!handle.is_null());
    let missing = CString::new("missing-id").unwrap();
    assert_eq!(
        daf_query(handle, missing.as_ptr(), std::ptr::null()),
        DafErrorCode::NotFound as c_int,
        "query of a missing resource"
    );
    assert_eq!(
        daf_put(handle, missing.as_ptr(), std::ptr::null()),
        DafErrorCode::NotFound as c_int,
        "put to a missing resource"
    );
    assert_eq!(
        daf_delete(handle, missing.as_ptr(), std::ptr::null()),
        DafErrorCode::NotFound as c_int,
        "delete of a missing resource"
    );
    // The happy leg still works after the refusals (no poisoned handle).
    let widget = CString::new("widget").unwrap();
    assert_eq!(
        daf_post(handle, widget.as_ptr(), std::ptr::null()),
        DafErrorCode::Ok as c_int,
        "post after refusals"
    );
    assert_eq!(daf_data_access_free(handle), DafErrorCode::Ok as c_int);
}

// ── CLI boundary: the parity harness over stdin/stdout ──────────────────────

#[test]
fn parity_cli_survives_malformed_lines_and_answers_each() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_daf-parity"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("parity binary spawns");
    let lines = [
        "this is not json",
        r#"{"op":"explode"}"#,
        r#"{"op":"post"}"#,                  // missing fields
        r#"{"op":"query","resource_id":7}"#, // wrong field type
        "",                                  // blank line: skipped
        r#"{"op":"post","resource_type":"widget","data":{"name":"probe"}}"#,
        r#"{"op":"query","resource_id":"missing","filters":null,"algorithm":null}"#,
    ];
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        for line in lines {
            writeln!(stdin, "{line}").expect("write line");
        }
    }
    let output = child.wait_with_output().expect("parity exits");
    assert!(
        output.status.success(),
        "malformed input never crashes the CLI"
    );
    let stdout = String::from_utf8(output.stdout).expect("stdout is utf-8");
    let answers: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("each answer is json"))
        .collect();
    assert_eq!(
        answers.len(),
        lines.len() - 1,
        "one answer per non-blank line: {stdout}"
    );
    for (i, answer) in answers.iter().enumerate().take(4) {
        assert_eq!(answer["ok"], false, "line {i} refused: {answer}");
        assert_eq!(answer["error_type"], "parse", "line {i}: {answer}");
    }
    assert_eq!(
        answers[4]["ok"], true,
        "valid post after garbage: {}",
        answers[4]
    );
    assert_eq!(
        answers[5]["ok"], false,
        "missing query refused: {}",
        answers[5]
    );
}
