//! Fail-open sweep regressions (2026-12-19): foreign/stale FFI handles are
//! refused by registry, never dereferenced; empty identity refused.

use std::ffi::{CString, c_int};

use daf_ffi::{
    DafErrorCode, daf_data_access_free, daf_data_access_new, daf_keyring_free,
    daf_keyring_generate, daf_keyring_key_id, daf_query,
};

#[test]
fn ffi_foreign_and_freed_data_access_handles_refused() {
    let name = CString::new("widget").unwrap();
    // Fabricated pointer: registry refusal, no deref.
    let foreign = 0x1234_usize as *mut daf_application::DataAccess;
    assert_eq!(
        daf_query(foreign, name.as_ptr(), std::ptr::null()),
        DafErrorCode::InvalidArgument as c_int
    );
    // Freed handle: stale pointer refused on use, not just on re-free.
    let ptr = daf_data_access_new();
    assert!(!ptr.is_null());
    assert_eq!(daf_data_access_free(ptr), DafErrorCode::Ok as c_int);
    assert_eq!(
        daf_query(ptr, name.as_ptr(), std::ptr::null()),
        DafErrorCode::InvalidArgument as c_int
    );
}

#[test]
fn ffi_empty_user_id_refused() {
    let ptr = daf_data_access_new();
    assert!(!ptr.is_null());
    let name = CString::new("widget").unwrap();
    let empty = CString::new("").unwrap();
    let rc = daf_query(ptr, name.as_ptr(), empty.as_ptr());
    assert_ne!(rc, DafErrorCode::Ok as c_int);
    assert_eq!(daf_data_access_free(ptr), DafErrorCode::Ok as c_int);
}

#[test]
fn ffi_keyring_double_free_and_foreign_handle_refused() {
    let id = CString::new("failopen-key").unwrap();
    let ptr = daf_keyring_generate(id.as_ptr());
    assert!(!ptr.is_null());
    assert_eq!(daf_keyring_free(ptr), DafErrorCode::Ok as c_int);
    assert_eq!(
        daf_keyring_free(ptr),
        -1,
        "double free (pqc STATUS_INVALID)"
    );
    assert!(daf_keyring_key_id(ptr).is_null(), "stale handle use");
    let foreign = 0x1234_usize as *const daf_ffi::DafKeyring;
    assert!(daf_keyring_key_id(foreign).is_null(), "foreign handle");
}

#[test]
fn ffi_empty_key_id_refused() {
    let empty = CString::new("").unwrap();
    assert!(daf_keyring_generate(empty.as_ptr()).is_null());
}

#[test]
fn ffi_bytes_free_refuses_double_foreign_and_wrong_length() {
    // Round two: daf_bytes_free was the one unregistered free — any
    // pointer/length pair was dropped. Now only minted pairs drop.
    use daf_ffi::{daf_bytes_free, daf_ml_dsa_sign};

    let id = CString::new("failopen2-bytes").unwrap();
    let keyring = daf_keyring_generate(id.as_ptr());
    assert!(!keyring.is_null());
    let msg = b"round-two";
    let mut out: *mut u8 = std::ptr::null_mut();
    let mut out_len = 0usize;
    assert_eq!(
        daf_ml_dsa_sign(keyring, msg.as_ptr(), msg.len(), &mut out, &mut out_len),
        0
    );
    assert!(!out.is_null() && out_len > 0);
    // Wrong length: refused no-op (buffer still live and freeable).
    unsafe { daf_bytes_free(out, out_len + 1) };
    // Foreign pointer: refused no-op, stack memory untouched.
    let mut foreign = [0xABu8; 8];
    unsafe { daf_bytes_free(foreign.as_mut_ptr(), foreign.len()) };
    assert_eq!(foreign, [0xABu8; 8]);
    // Exact pair frees; the double-free is a refused no-op.
    unsafe { daf_bytes_free(out, out_len) };
    unsafe { daf_bytes_free(out, out_len) };
    assert_eq!(daf_keyring_free(keyring), 0);
}
