//! C ABI for native post-quantum cryptography (`daf_crypto`, the
//! `thesix::crypto` authority).
//!
//! ML-KEM (FIPS-203) and ML-DSA (FIPS-204) exposed as opaque keyring handles.
//! This module is status-code marshalling only — the keyring handle and the
//! sealed-envelope operations live in [`daf_crypto`], which `daf_ffi`
//! re-exports ([`DafKeyring`]; `daf_ffi::crypto` for the full surface). No
//! panic crosses the FFI boundary; every fallible call returns a status code
//! and records a message for [`crate::daf_last_error_message`].
//!
//! Ownership:
//! * [`daf_keyring_generate`] returns a handle; release it with
//!   [`daf_keyring_free`].
//! * Every `out` buffer returned by `daf_ml_*` is owned by the caller and must
//!   be released with [`daf_bytes_free`] using the matching length.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::CStr;
use std::os::raw::{c_char, c_int};
use std::panic::{self, AssertUnwindSafe};

#[doc(inline)]
pub use daf_crypto::DafKeyring;
use daf_crypto::{SealedEntry, sealed_from_json, sealed_to_json};

use crate::{clear_last_error, set_last_error};

/// `0` success, `1` cryptographic/verification failure, `-1` invalid argument.
const STATUS_OK: c_int = 0;
const STATUS_FAILED: c_int = 1;
const STATUS_INVALID: c_int = -1;

fn invalid(label: &str) -> c_int {
    debug_assert!(!label.is_empty(), "invalid-argument label must be named");
    set_last_error(&format!("invalid argument: {label}"));
    STATUS_INVALID
}

fn read_cstr(ptr: *const c_char, label: &str) -> Option<String> {
    if ptr.is_null() {
        set_last_error(&format!("null pointer: {label}"));
        return None;
    }
    // SAFETY: caller contract requires a NUL-terminated string.
    let value = unsafe { CStr::from_ptr(ptr) };
    match value.to_str() {
        Ok(s) => Some(s.to_string()),
        Err(_) => {
            set_last_error(&format!("invalid utf-8: {label}"));
            None
        }
    }
}

/// Live keyrings hold a strong `Arc` (same discipline as the
/// DataAccess handles): operations clone it out before use, so a
/// concurrent `daf_keyring_free` cannot drop the keyring mid-sign.
static LIVE_KEYRINGS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<usize, std::sync::Arc<DafKeyring>>>,
> = std::sync::OnceLock::new();

fn live_keyrings()
-> &'static std::sync::Mutex<std::collections::HashMap<usize, std::sync::Arc<DafKeyring>>> {
    LIVE_KEYRINGS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn keyring_ref(ptr: *const DafKeyring) -> Option<std::sync::Arc<DafKeyring>> {
    // Foreign, stale (freed), or fabricated handles are refused before
    // any deref — the registry is the authority, not the pointer value.
    let handle = if ptr.is_null() {
        None
    } else {
        live_keyrings()
            .lock()
            .ok()
            .and_then(|handles| handles.get(&(ptr as usize)).cloned())
    };
    if handle.is_none() {
        set_last_error("null or foreign keyring handle");
    }
    handle
}

/// Buffers handed to C by `write_bytes`, `(ptr, len)` exact: freeing
/// anything else (double-free, foreign pointer, wrong length) is a
/// refused no-op, never a drop of memory we did not mint that way.
static LIVE_BYTES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<usize, usize>>> =
    std::sync::OnceLock::new();

fn live_bytes() -> &'static std::sync::Mutex<std::collections::HashMap<usize, usize>> {
    LIVE_BYTES.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn read_bytes<'a>(ptr: *const u8, len: usize, label: &str) -> Option<&'a [u8]> {
    if len > 64 * 1024 * 1024 {
        set_last_error(&format!("buffer too large: {label}"));
        return None;
    }
    if ptr.is_null() {
        set_last_error(&format!("null buffer: {label}"));
        return None;
    }
    // SAFETY: caller contract requires `len` readable bytes at `ptr`.
    Some(unsafe { std::slice::from_raw_parts(ptr, len) })
}

fn write_bytes(
    value: Vec<u8>,
    out: *mut *mut u8,
    out_len: *mut usize,
    label: &str,
) -> Result<(), c_int> {
    if out.is_null() || out_len.is_null() {
        set_last_error(&format!("null out pointer: {label}"));
        return Err(STATUS_INVALID);
    }
    let boxed = value.into_boxed_slice();
    let len = boxed.len();
    let ptr = Box::into_raw(boxed).cast::<u8>();
    match live_bytes().lock() {
        Ok(mut buffers) => {
            buffers.insert(ptr as usize, len);
        }
        Err(_) => {
            // Registry poisoned: reclaim the buffer rather than hand
            // out an allocation `daf_bytes_free` would refuse.
            drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) });
            set_last_error("bytes registry poisoned");
            return Err(STATUS_FAILED);
        }
    }
    // SAFETY: `out`/`out_len` were checked non-null; caller owns the allocation.
    unsafe {
        *out = ptr;
        *out_len = len;
    }
    Ok(())
}

/// Generate a fresh keyring (`MlDsa87` + `MlKem1024` defaults).
///
/// Returns `NULL` on failure. Free with [`daf_keyring_free`].
#[unsafe(no_mangle)]
pub extern "C" fn daf_keyring_generate(key_id: *const c_char) -> *mut DafKeyring {
    clear_last_error();
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        let Some(key_id) = read_cstr(key_id, "key_id") else {
            return std::ptr::null_mut();
        };
        match DafKeyring::generate(key_id) {
            Ok(inner) => {
                let inner = std::sync::Arc::new(inner);
                let raw = std::sync::Arc::into_raw(inner.clone()) as *mut DafKeyring;
                match live_keyrings().lock() {
                    Ok(mut handles) => {
                        handles.insert(raw as usize, inner);
                        raw
                    }
                    Err(_) => {
                        drop(unsafe { std::sync::Arc::from_raw(raw) });
                        set_last_error("keyring registry poisoned");
                        std::ptr::null_mut()
                    }
                }
            }
            Err(e) => {
                // The refusal messages are part of the handle contract and
                // surface verbatim here.
                set_last_error(&e.to_string());
                std::ptr::null_mut()
            }
        }
    }));
    result.unwrap_or_else(|_| {
        set_last_error("panic in daf_keyring_generate");
        std::ptr::null_mut()
    })
}

/// Release a keyring handle. Returns `0` on success, `-1` for a null handle.
#[unsafe(no_mangle)]
pub extern "C" fn daf_keyring_free(ptr: *mut DafKeyring) -> c_int {
    clear_last_error();
    if ptr.is_null() {
        return invalid("keyring");
    }
    // Double-free / foreign handle: refused, never dropped twice.
    let was_live = live_keyrings()
        .lock()
        .map(|mut handles| handles.remove(&(ptr as usize)).is_some())
        .unwrap_or(false);
    if !was_live {
        return invalid("keyring");
    }
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the registry proved ownership of this live handle and
        // removed it; releasing the raw-pointer strong count happens
        // exactly once, in-flight clones finish safely.
        drop(unsafe { std::sync::Arc::from_raw(ptr) });
    }));
    match result {
        Ok(()) => STATUS_OK,
        Err(_) => {
            set_last_error("panic in daf_keyring_free");
            STATUS_FAILED
        }
    }
}

/// Borrow the keyring's `key_id` as a NUL-terminated string owned by the handle.
#[unsafe(no_mangle)]
pub extern "C" fn daf_keyring_key_id(ptr: *const DafKeyring) -> *const c_char {
    clear_last_error();
    match keyring_ref(ptr) {
        Some(handle) => handle.key_id_c().as_ptr().cast::<c_char>(),
        None => std::ptr::null(),
    }
}

/// ML-DSA sign `msg`; returns the signature in `out`/`out_len`.
#[unsafe(no_mangle)]
pub extern "C" fn daf_ml_dsa_sign(
    keyring: *const DafKeyring,
    msg: *const u8,
    msg_len: usize,
    out: *mut *mut u8,
    out_len: *mut usize,
) -> c_int {
    clear_last_error();
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        let Some(handle) = keyring_ref(keyring) else {
            return STATUS_INVALID;
        };
        let Some(msg) = read_bytes(msg, msg_len, "msg") else {
            return STATUS_INVALID;
        };
        match handle.sign(msg) {
            Ok(signature) => match write_bytes(signature, out, out_len, "signature") {
                Ok(()) => STATUS_OK,
                Err(code) => code,
            },
            Err(_) => {
                set_last_error("ML-DSA signing failed");
                STATUS_FAILED
            }
        }
    }));
    result.unwrap_or_else(|_| {
        set_last_error("panic in daf_ml_dsa_sign");
        STATUS_FAILED
    })
}

/// ML-DSA verify `signature` over `msg`. `0` verified, `1` rejected.
#[unsafe(no_mangle)]
pub extern "C" fn daf_ml_dsa_verify(
    keyring: *const DafKeyring,
    msg: *const u8,
    msg_len: usize,
    signature: *const u8,
    signature_len: usize,
) -> c_int {
    clear_last_error();
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        let Some(handle) = keyring_ref(keyring) else {
            return STATUS_INVALID;
        };
        let Some(msg) = read_bytes(msg, msg_len, "msg") else {
            return STATUS_INVALID;
        };
        let Some(signature) = read_bytes(signature, signature_len, "signature") else {
            return STATUS_INVALID;
        };
        match handle.verify(msg, signature) {
            Ok(()) => STATUS_OK,
            Err(_) => {
                set_last_error("ML-DSA verification failed");
                STATUS_FAILED
            }
        }
    }));
    result.unwrap_or_else(|_| {
        set_last_error("panic in daf_ml_dsa_verify");
        STATUS_FAILED
    })
}

/// Copy the encoded ML-DSA verifying key into `out`/`out_len`.
#[unsafe(no_mangle)]
pub extern "C" fn daf_ml_dsa_verifying_key(
    keyring: *const DafKeyring,
    out: *mut *mut u8,
    out_len: *mut usize,
) -> c_int {
    clear_last_error();
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        let Some(handle) = keyring_ref(keyring) else {
            return STATUS_INVALID;
        };
        let value = handle.verifying_key_bytes().to_vec();
        match write_bytes(value, out, out_len, "verifying_key") {
            Ok(()) => STATUS_OK,
            Err(code) => code,
        }
    }));
    result.unwrap_or_else(|_| {
        set_last_error("panic in daf_ml_dsa_verifying_key");
        STATUS_FAILED
    })
}

/// Copy the encoded ML-KEM encapsulation key into `out`/`out_len`.
#[unsafe(no_mangle)]
pub extern "C" fn daf_ml_kem_encapsulation_key(
    keyring: *const DafKeyring,
    out: *mut *mut u8,
    out_len: *mut usize,
) -> c_int {
    clear_last_error();
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        let Some(handle) = keyring_ref(keyring) else {
            return STATUS_INVALID;
        };
        let value = handle.kem_encapsulation_key_bytes().to_vec();
        match write_bytes(value, out, out_len, "encapsulation_key") {
            Ok(()) => STATUS_OK,
            Err(code) => code,
        }
    }));
    result.unwrap_or_else(|_| {
        set_last_error("panic in daf_ml_kem_encapsulation_key");
        STATUS_FAILED
    })
}

/// ML-KEM seal `plaintext` to the keyring's own encapsulation key.
///
/// The sealed record is JSON-serialized (`SealedEntry`) so it is portable across
/// the C boundary; feed it to [`daf_ml_kem_open_self`].
#[unsafe(no_mangle)]
pub extern "C" fn daf_ml_kem_seal_self(
    keyring: *const DafKeyring,
    plaintext: *const u8,
    plaintext_len: usize,
    out: *mut *mut u8,
    out_len: *mut usize,
) -> c_int {
    clear_last_error();
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        let Some(handle) = keyring_ref(keyring) else {
            return STATUS_INVALID;
        };
        let Some(plaintext) = read_bytes(plaintext, plaintext_len, "plaintext") else {
            return STATUS_INVALID;
        };
        let sealed = match handle.seal_self(plaintext) {
            Ok(sealed) => sealed,
            Err(_) => {
                set_last_error("ML-KEM sealing failed");
                return STATUS_FAILED;
            }
        };
        let encoded = match sealed_to_json(&sealed) {
            Ok(encoded) => encoded,
            Err(_) => {
                set_last_error("sealed record serialization failed");
                return STATUS_FAILED;
            }
        };
        match write_bytes(encoded, out, out_len, "sealed") {
            Ok(()) => STATUS_OK,
            Err(code) => code,
        }
    }));
    result.unwrap_or_else(|_| {
        set_last_error("panic in daf_ml_kem_seal_self");
        STATUS_FAILED
    })
}

/// ML-KEM open a sealed record produced by [`daf_ml_kem_seal_self`].
#[unsafe(no_mangle)]
pub extern "C" fn daf_ml_kem_open_self(
    keyring: *const DafKeyring,
    sealed: *const u8,
    sealed_len: usize,
    out: *mut *mut u8,
    out_len: *mut usize,
) -> c_int {
    clear_last_error();
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        let Some(handle) = keyring_ref(keyring) else {
            return STATUS_INVALID;
        };
        let Some(sealed) = read_bytes(sealed, sealed_len, "sealed") else {
            return STATUS_INVALID;
        };
        let sealed: SealedEntry = match sealed_from_json(sealed) {
            Ok(sealed) => sealed,
            Err(_) => {
                set_last_error("sealed record deserialization failed");
                return STATUS_FAILED;
            }
        };
        let plaintext = match handle.open_self(&sealed) {
            Ok(plaintext) => plaintext,
            Err(_) => {
                set_last_error("ML-KEM/AEAD open failed");
                return STATUS_FAILED;
            }
        };
        match write_bytes(plaintext, out, out_len, "plaintext") {
            Ok(()) => STATUS_OK,
            Err(code) => code,
        }
    }));
    result.unwrap_or_else(|_| {
        set_last_error("panic in daf_ml_kem_open_self");
        STATUS_FAILED
    })
}

/// Release a buffer returned by a `daf_ml_*` call. Only the exact
/// `(ptr, len)` pair a `daf_ml_*` call minted is dropped: a double-free,
/// a foreign pointer, or a wrong length is a refused no-op (the buffer
/// leaks rather than corrupting the heap), never undefined behaviour.
///
/// # Safety
/// No safety requirement remains beyond the registry check; the
/// signature stays `unsafe extern "C"` for ABI compatibility.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn daf_bytes_free(ptr: *mut u8, len: usize) {
    if ptr.is_null() {
        return;
    }
    let minted = live_bytes()
        .lock()
        .map(|mut buffers| {
            if buffers.get(&(ptr as usize)) == Some(&len) {
                buffers.remove(&(ptr as usize));
                true
            } else {
                false
            }
        })
        .unwrap_or(false);
    if !minted {
        set_last_error("daf_bytes_free refused: not a live minted buffer");
        return;
    }
    // SAFETY: the registry proved this exact pair was minted by
    // `write_bytes` and has not been freed.
    drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    #[test]
    fn c_abi_ml_dsa_and_ml_kem_round_trip() {
        let key_id = CString::new("ffi-test").unwrap();
        let keyring = daf_keyring_generate(key_id.as_ptr());
        assert!(!keyring.is_null());

        let msg = b"hello pqc";
        let mut sig_ptr: *mut u8 = std::ptr::null_mut();
        let mut sig_len = 0usize;
        assert_eq!(
            daf_ml_dsa_sign(keyring, msg.as_ptr(), msg.len(), &mut sig_ptr, &mut sig_len),
            STATUS_OK
        );
        assert_eq!(
            daf_ml_dsa_verify(keyring, msg.as_ptr(), msg.len(), sig_ptr, sig_len),
            STATUS_OK
        );

        // Tampering must be rejected.
        unsafe { *sig_ptr ^= 0xff };
        assert_eq!(
            daf_ml_dsa_verify(keyring, msg.as_ptr(), msg.len(), sig_ptr, sig_len),
            STATUS_FAILED
        );
        unsafe { daf_bytes_free(sig_ptr, sig_len) };

        let mut sealed_ptr: *mut u8 = std::ptr::null_mut();
        let mut sealed_len = 0usize;
        assert_eq!(
            daf_ml_kem_seal_self(
                keyring,
                msg.as_ptr(),
                msg.len(),
                &mut sealed_ptr,
                &mut sealed_len
            ),
            STATUS_OK
        );

        let mut plaintext_ptr: *mut u8 = std::ptr::null_mut();
        let mut plaintext_len = 0usize;
        assert_eq!(
            daf_ml_kem_open_self(
                keyring,
                sealed_ptr,
                sealed_len,
                &mut plaintext_ptr,
                &mut plaintext_len
            ),
            STATUS_OK
        );
        let plaintext = unsafe { std::slice::from_raw_parts(plaintext_ptr, plaintext_len) };
        assert_eq!(plaintext, msg);

        unsafe {
            daf_bytes_free(sealed_ptr, sealed_len);
            daf_bytes_free(plaintext_ptr, plaintext_len);
        }
        assert_eq!(daf_keyring_free(keyring), STATUS_OK);
    }

    #[test]
    fn c_abi_null_and_invalid_arguments_are_status_codes_never_crashes() {
        let key_id = CString::new("ffi-unhappy").unwrap();
        let keyring = daf_keyring_generate(key_id.as_ptr());
        assert!(!keyring.is_null());
        let msg = b"hello";
        let (mut out, mut out_len): (*mut u8, usize) = (std::ptr::null_mut(), 0);
        let null_keyring: *const DafKeyring = std::ptr::null();
        let null_bytes: *const u8 = std::ptr::null();
        // Null keyring / message / out-pointers on every entry point.
        assert_eq!(
            daf_ml_dsa_sign(null_keyring, msg.as_ptr(), 5, &mut out, &mut out_len),
            STATUS_INVALID,
            "sign null keyring"
        );
        assert_eq!(
            daf_ml_dsa_sign(keyring, null_bytes, 3, &mut out, &mut out_len),
            STATUS_INVALID,
            "sign null message"
        );
        assert_eq!(
            daf_ml_dsa_sign(keyring, msg.as_ptr(), 5, std::ptr::null_mut(), &mut out_len),
            STATUS_INVALID,
            "sign null out"
        );
        assert_eq!(
            daf_ml_dsa_sign(keyring, msg.as_ptr(), 5, &mut out, std::ptr::null_mut()),
            STATUS_INVALID,
            "sign null out_len"
        );
        assert_eq!(
            daf_ml_dsa_verify(keyring, msg.as_ptr(), 5, null_bytes, 3),
            STATUS_INVALID,
            "verify null signature"
        );
        assert_eq!(
            daf_ml_kem_seal_self(keyring, null_bytes, 3, &mut out, &mut out_len),
            STATUS_INVALID,
            "seal null plaintext"
        );
        assert_eq!(
            daf_ml_kem_open_self(keyring, null_bytes, 3, &mut out, &mut out_len),
            STATUS_INVALID,
            "open null sealed"
        );
        assert!(daf_keyring_key_id(null_keyring).is_null(), "key_id of null");
        assert_eq!(
            daf_keyring_free(std::ptr::null_mut()),
            STATUS_INVALID,
            "free null keyring"
        );
        // Freeing a null buffer is a documented no-op.
        unsafe { daf_bytes_free(std::ptr::null_mut(), 0) };
        assert_null_key_ids_generate_nothing();
        assert_eq!(daf_keyring_free(keyring), STATUS_OK);
    }

    fn assert_null_key_ids_generate_nothing() {
        // Null / invalid-UTF-8 key ids generate nothing.
        assert!(
            daf_keyring_generate(std::ptr::null()).is_null(),
            "generate null key_id"
        );
        let bad: [u8; 3] = [0xff, 0xfe, 0];
        assert!(
            daf_keyring_generate(bad.as_ptr().cast::<c_char>()).is_null(),
            "generate invalid-utf8 key_id"
        );
    }

    fn open_status(node: *mut DafKeyring, sealed: &[u8]) -> c_int {
        let (mut out, mut out_len): (*mut u8, usize) = (std::ptr::null_mut(), 0);
        let status =
            daf_ml_kem_open_self(node, sealed.as_ptr(), sealed.len(), &mut out, &mut out_len);
        if !out.is_null() {
            unsafe { daf_bytes_free(out, out_len) };
        }
        status
    }

    #[test]
    fn c_abi_tampered_and_foreign_sealed_records_fail_closed() {
        let a_id = CString::new("ffi-node-a").unwrap();
        let b_id = CString::new("ffi-node-b").unwrap();
        let node_a = daf_keyring_generate(a_id.as_ptr());
        let node_b = daf_keyring_generate(b_id.as_ptr());
        assert!(!node_a.is_null() && !node_b.is_null());
        let msg = b"sealed at the c boundary";
        let (mut sealed_ptr, mut sealed_len): (*mut u8, usize) = (std::ptr::null_mut(), 0);
        assert_eq!(
            daf_ml_kem_seal_self(
                node_a,
                msg.as_ptr(),
                msg.len(),
                &mut sealed_ptr,
                &mut sealed_len
            ),
            STATUS_OK
        );
        let sealed = unsafe { std::slice::from_raw_parts(sealed_ptr, sealed_len) }.to_vec();
        // Foreign keyring cannot open node A's record.
        assert_eq!(open_status(node_b, &sealed), STATUS_FAILED, "foreign open");
        // Garbage and truncated records are status codes, not crashes.
        assert_eq!(
            open_status(node_a, b"not json"),
            STATUS_FAILED,
            "garbage sealed record"
        );
        assert_eq!(
            open_status(node_a, &sealed[..sealed.len() / 2]),
            STATUS_FAILED,
            "truncated sealed record"
        );
        // Empty/truncated signatures verify as failures.
        assert_eq!(
            daf_ml_dsa_verify(node_a, msg.as_ptr(), msg.len(), msg.as_ptr(), 0),
            STATUS_FAILED,
            "empty signature"
        );
        assert_eq!(
            daf_ml_dsa_verify(node_a, msg.as_ptr(), msg.len(), msg.as_ptr(), 8),
            STATUS_FAILED,
            "truncated signature"
        );
        unsafe { daf_bytes_free(sealed_ptr, sealed_len) };
        assert_eq!(daf_keyring_free(node_a), STATUS_OK);
        assert_eq!(daf_keyring_free(node_b), STATUS_OK);
    }
}
