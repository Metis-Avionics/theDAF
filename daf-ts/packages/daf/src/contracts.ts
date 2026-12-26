/**
 * Request/response contract models.
 *
 * Mirrors the Python `daf.contracts.query` pydantic models
 * (QueryInfo, PostInfo, PutInfo, DeleteInfo, QueryResult, MutationResult)
 * and the structurally equivalent Rust structs in daf-core, which carry the
 * same fields with serde. Field names are kept identical across all three
 * languages so JSON envelopes are interchangeable.
 *
 * `timestamp` is an ISO-8601 string here; Python uses `datetime`, Rust uses
 * its own timestamp type. All three serialise to the same JSON string.
 */

export interface QueryInfo {
  /** The ID of the resource to query. */
  resourceId: string;
  /** Optional filters to apply (exact match on top-level fields). */
  filters?: Record<string, unknown> | null;
  /** Optional algorithm to apply during the query. */
  algorithm?: string | null;
}

export interface PostInfo {
  /** Type of resource to create. */
  resourceType: string;
  /** Data for the new resource. */
  data: Record<string, unknown>;
}

export interface PutInfo {
  /** The ID of the resource to update. */
  resourceId: string;
  /** Updated data. */
  data: Record<string, unknown>;
}

export interface DeleteInfo {
  /** The ID of the resource to delete. */
  resourceId: string;
}

/**
 * Generation is an explicit enum in Rust (`Missing` / `Valid(u64)`),
 * preventing the Python sentinel-`0` conflation. TypeScript mirrors the
 * Rust shape: a generation is either absent or a concrete number.
 */
export type Generation = { readonly kind: "Missing" } | { readonly kind: "Valid"; readonly value: number };

export const MISSING_GENERATION: Generation = { kind: "Missing" };

export function generationFromNumber(value: number | null | undefined): Generation {
  if (value === null || value === undefined) return MISSING_GENERATION;
  return { kind: "Valid", value };
}

export interface QueryResult<T = unknown> {
  success: boolean;
  data?: T | null;
  /** User-safe error message if the operation failed. */
  error?: string | null;
  /** Machine-readable error classification (error class name). */
  errorType?: string | null;
  /** Whether the result came from cache. */
  cacheHit: boolean;
  /** Algorithm execution statistics, if an algorithm ran. */
  algorithmStats?: Record<string, unknown> | null;
  timestamp: string;
}

export interface MutationResult<T = unknown> {
  success: boolean;
  /** The resource ID involved, if any. */
  resourceId?: string | null;
  data?: T | null;
  error?: string | null;
  errorType?: string | null;
  timestamp: string;
}

export function nowIso(): string {
  return new Date().toISOString();
}

export function successQueryResult<T>(
  data: T | null,
  opts: { cacheHit?: boolean; algorithmStats?: Record<string, unknown> | null } = {},
): QueryResult<T> {
  return {
    success: true,
    data,
    error: null,
    errorType: null,
    cacheHit: opts.cacheHit ?? false,
    algorithmStats: opts.algorithmStats ?? null,
    timestamp: nowIso(),
  };
}

export function failedQueryResult(error: string, errorType: string): QueryResult {
  return {
    success: false,
    data: null,
    error,
    errorType,
    cacheHit: false,
    algorithmStats: null,
    timestamp: nowIso(),
  };
}

export function successMutationResult<T>(
  resourceId: string | null,
  data: T | null = null,
): MutationResult<T> {
  return {
    success: true,
    resourceId,
    data,
    error: null,
    errorType: null,
    timestamp: nowIso(),
  };
}

export function failedMutationResult(error: string, errorType: string): MutationResult {
  return {
    success: false,
    resourceId: null,
    data: null,
    error,
    errorType,
    timestamp: nowIso(),
  };
}
