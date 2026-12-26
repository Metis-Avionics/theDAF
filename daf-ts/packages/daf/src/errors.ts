/**
 * Error taxonomy for theDAF TypeScript SDK.
 *
 * Mirrors the Python `daf.core.errors` hierarchy and the Rust `daf-core`
 * `DataAccessError`, and the i32 codes of the daf-ffi C ABI
 * (`DafErrorCode` in crates/daf-ffi/src/lib.rs):
 *
 *   Ok = 0, InvalidArgument = 1, NotFound = 2, AuthorizationFailed = 3,
 *   ValidationFailed = 4, InternalError = 5
 *
 * The numeric codes are part of the FFI wire contract — do not renumber them.
 */

/** i32 error codes shared with the daf-ffi C ABI. Do not renumber. */
export enum DafErrorCode {
  Ok = 0,
  InvalidArgument = 1,
  NotFound = 2,
  AuthorizationFailed = 3,
  ValidationFailed = 4,
  InternalError = 5,
}

export class DataAccessError extends Error {
  readonly code: DafErrorCode;
  /** Machine-readable classification; subclasses set it to their own name. */
  errorType: string;

  constructor(message: string, code: DafErrorCode = DafErrorCode.InternalError) {
    super(message);
    this.name = "DataAccessError";
    this.code = code;
    this.errorType = this.name;
  }
}

export class NotFoundError extends DataAccessError {
  constructor(message: string) {
    super(message, DafErrorCode.NotFound);
    this.name = "NotFoundError";
    this.errorType = this.name;
  }
}

export class ValidationError extends DataAccessError {
  constructor(message: string) {
    super(message, DafErrorCode.ValidationFailed);
    this.name = "ValidationError";
    this.errorType = this.name;
  }
}

export class RepositoryError extends DataAccessError {
  constructor(message: string) {
    super(message, DafErrorCode.InternalError);
    this.name = "RepositoryError";
    this.errorType = this.name;
  }
}

export class CacheError extends DataAccessError {
  constructor(message: string) {
    super(message, DafErrorCode.InternalError);
    this.name = "CacheError";
    this.errorType = this.name;
  }
}

export class GenerationKeyError extends CacheError {
  constructor(message: string) {
    super(message);
    this.name = "GenerationKeyError";
    this.errorType = this.name;
  }
}

export class AlgorithmError extends DataAccessError {
  constructor(message: string) {
    super(message, DafErrorCode.InternalError);
    this.name = "AlgorithmError";
    this.errorType = this.name;
  }
}

export class AuthorizationError extends DataAccessError {
  constructor(message: string) {
    super(message, DafErrorCode.AuthorizationFailed);
    this.name = "AuthorizationError";
    this.errorType = this.name;
  }
}

/** Raised when a feature is scaffolded but its backend is not built yet. */
export class NotImplementedError extends DataAccessError {
  constructor(message: string) {
    super(message, DafErrorCode.InternalError);
    this.name = "NotImplementedError";
    this.errorType = this.name;
  }
}

/** Map any thrown value to its FFI i32 code. Unknown values are InternalError. */
export function errorCodeFor(error: unknown): DafErrorCode {
  if (error instanceof DataAccessError) return error.code;
  return DafErrorCode.InternalError;
}

/** Map an HTTP status to the closest FFI error code. */
export function errorCodeForHttpStatus(status: number): DafErrorCode {
  if (status === 400) return DafErrorCode.InvalidArgument;
  if (status === 401 || status === 403) return DafErrorCode.AuthorizationFailed;
  if (status === 404) return DafErrorCode.NotFound;
  if (status === 422) return DafErrorCode.ValidationFailed;
  return DafErrorCode.InternalError;
}
