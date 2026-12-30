/**
 * FFI seam to the Rust/LLVM backend (daf-ffi C ABI).
 *
 * The Rust side is `crates/daf-ffi/src/lib.rs`. The exported symbols below
 * are VERIFIED against that file (read 2026-12-10) — the TypeScript
 * declarations mirror them exactly, including their limits:
 *
 *   daf_data_access_new() -> *mut DataAccess
 *   daf_data_access_free(ptr: *mut DataAccess) -> i32
 *   daf_query(ptr, resource_id: *const c_char, user_id: *const c_char) -> i32
 *   daf_post(ptr, resource_type: *const c_char, user_id: *const c_char) -> i32
 *   daf_put(ptr, resource_id: *const c_char, user_id: *const c_char) -> i32
 *   daf_delete(ptr, resource_id: *const c_char, user_id: *const c_char) -> i32
 *   daf_last_error_message() -> *const c_char
 *
 * KNOWN LOSSY SURFACE (do not paper over this): the FFI query carries no
 * filters and no algorithm (both are `None` in the shim), post/put carry
 * no data payload (an empty map), and every call returns only the i32
 * status code — result data is NOT returned through the FFI. A full
 * TypeScript FFI binding therefore needs either a richer C ABI (JSON
 * in/out buffers) or the HTTP transport in `transport.ts`. Until the
 * native binding is built (Rust cdylib + a Node loader), `loadDafFfi`
 * throws `NotImplementedError`. The declarations exist so the shape is
 * pinned and testable; the loader is the missing piece, not the shape.
 */

import { DafErrorCode, NotImplementedError } from "./errors.js";

/** Opaque handle to a Rust `DataAccess`. Never dereferenced from TypeScript. */
export type DafHandle = bigint;

/** C string pointer, as seen from a native binding. */
export type CStringPtr = bigint;

/** The seven exported symbols of the daf-ffi C ABI, with exact signatures. */
export interface DafFfiFunctions {
  /** Create a DataAccess (memory repo + memory cache). Returns a handle, or 0n on failure. */
  daf_data_access_new(): DafHandle;
  /** Free a handle created by `daf_data_access_new`. Returns a DafErrorCode. */
  daf_data_access_free(handle: DafHandle): DafErrorCode;
  /** Query by resource id + optional user id. Filters/algorithm are NOT carried. */
  daf_query(handle: DafHandle, resourceId: string, userId: string | null): DafErrorCode;
  /** Create a resource of `resourceType`. Data payload is NOT carried (empty). */
  daf_post(handle: DafHandle, resourceType: string, userId: string | null): DafErrorCode;
  /** Update a resource. Data payload is NOT carried (empty). */
  daf_put(handle: DafHandle, resourceId: string, userId: string | null): DafErrorCode;
  /** Delete a resource. */
  daf_delete(handle: DafHandle, resourceId: string, userId: string | null): DafErrorCode;
  /** Last error message (thread-local), or null when clear. */
  daf_last_error_message(): string | null;
}

/** The names of the exported symbols, in the order they appear in lib.rs. */
export const DAF_FFI_SYMBOLS: readonly (keyof DafFfiFunctions)[] = [
  "daf_data_access_new",
  "daf_data_access_free",
  "daf_query",
  "daf_post",
  "daf_put",
  "daf_delete",
  "daf_last_error_message",
];

/**
 * Load the native daf-ffi binding.
 *
 * STUB — throws until the binding is built. Building it means: compile
 * daf-ffi as a cdylib, then load it from Node (e.g. via node:ffi / a
 * napi-rs wrapper). That workstream is not part of this scaffold. Use
 * `DafHttpClient` (`transport.ts`) or the in-memory reference
 * (`memory.ts`) until then.
 */
export function loadDafFfi(_libraryPath?: string): DafFfiFunctions {
  throw new NotImplementedError(
    "daf-ffi native binding is not built yet: compile crates/daf-ffi as a cdylib and provide a Node loader. " +
      "The C ABI shape is declared in DafFfiFunctions; the HTTP transport (DafHttpClient) is the working seam until then.",
  );
}
