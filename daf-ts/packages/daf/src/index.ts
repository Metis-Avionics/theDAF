/**
 * Public API surface of `@metis/daf`.
 *
 * This barrel is the parity surface: the runtime export list below is what
 * the parity tests assert against the documented Python/Rust surface
 * (see `test/parity.test.ts` and `API_SURFACE`).
 */

export * from "./contracts.js";
export * from "./errors.js";
export * from "./l5.js";
export * from "./memory.js";
export * from "./protocols.js";
export * from "./tier.js";
export * from "./transport.js";
export * from "./ffi.js";

/**
 * Parity surface table. Each entry names a symbol from the documented
 * Python/Rust surface and its status in this package:
 * - `implemented`: present and behaviour-tested here.
 * - `stub`: present, throws NotImplementedError until its backend lands.
 * - `type-only`: a TypeScript interface/type (no runtime value), mirroring
 *   a Python Protocol / Rust trait.
 * - `python-only`: exists in Python with no direct equivalent here; the
 *   note says what covers it.
 * - `rust-only`: exists in Rust with no direct equivalent here.
 */
export interface ApiSurfaceEntry {
  symbol: string;
  status: "implemented" | "stub" | "type-only" | "python-only" | "rust-only";
  note: string;
}

export const API_SURFACE: readonly ApiSurfaceEntry[] = [
  { symbol: "DataAccess", status: "implemented", note: "query/post/put/delete, in-memory reference" },
  { symbol: "DataAccessFactory", status: "implemented", note: "create() + memory(); withSixCache() is a stub" },
  { symbol: "DataAccessError", status: "implemented", note: "base error, FFI i32 codes" },
  { symbol: "NotFoundError", status: "implemented", note: "" },
  { symbol: "ValidationError", status: "implemented", note: "" },
  { symbol: "RepositoryError", status: "implemented", note: "" },
  { symbol: "CacheError", status: "implemented", note: "" },
  { symbol: "AlgorithmError", status: "implemented", note: "" },
  { symbol: "AuthorizationError", status: "implemented", note: "" },
  { symbol: "GenerationKeyError", status: "implemented", note: "CacheError subclass" },
  { symbol: "Repository", status: "type-only", note: "6 methods, mirrored from Python Protocol / Rust trait" },
  { symbol: "Cache", status: "type-only", note: "6 methods" },
  { symbol: "Algorithm", status: "type-only", note: "2 methods" },
  { symbol: "Authorizer", status: "type-only", note: "1 method" },
  { symbol: "QueryInfo", status: "type-only", note: "contract type" },
  { symbol: "PostInfo", status: "type-only", note: "contract type" },
  { symbol: "PutInfo", status: "type-only", note: "contract type" },
  { symbol: "DeleteInfo", status: "type-only", note: "contract type" },
  { symbol: "QueryResult", status: "type-only", note: "contract type + success/failed helpers" },
  { symbol: "MutationResult", status: "type-only", note: "contract type + success/failed helpers" },
  { symbol: "Generation", status: "type-only", note: "Missing / Valid(u64), mirrors Rust enum" },
  { symbol: "MemoryRepository", status: "implemented", note: "in-memory reference" },
  { symbol: "MemoryCache", status: "implemented", note: "in-memory reference" },
  { symbol: "FibonacciDP", status: "implemented", note: "algorithm reference" },
  { symbol: "DataAccessRouter", status: "python-only", note: "FastAPI adapter concept; in TS this is the T3 app's tRPC router" },
  { symbol: "Memo", status: "python-only", note: "covered by inline Map / algorithm memoization" },
  { symbol: "ResourceMemo", status: "python-only", note: "covered by inline Map" },
  { symbol: "TreeCollector", status: "python-only", note: "covered by Rust trie traversal; no TS equivalent yet" },
  { symbol: "walk_tree", status: "python-only", note: "no TS equivalent yet" },
  { symbol: "collect_tree", status: "python-only", note: "no TS equivalent yet" },
  { symbol: "ResourceId", status: "rust-only", note: "Rust newtype; TS uses branded string via Subject/resourceId" },
  { symbol: "UserId", status: "rust-only", note: "Rust newtype; TS Subject.id" },
  { symbol: "AlgorithmStats", status: "rust-only", note: "Rust struct; TS uses Record<string, unknown> in QueryResult" },
  { symbol: "DafHttpClient", status: "implemented", note: "HTTP transport; routes provisional pending daf-http listener" },
  { symbol: "DafFfi", status: "stub", note: "C ABI declarations only; native binding not built" },
  { symbol: "HelixCypherClient", status: "implemented", note: "L5 HelixDB over POST /v2/cypher; needs a live server" },
  { symbol: "MemoryRdfStore", status: "implemented", note: "L5 Oxigraph-shaped reference store, not the Oxigraph engine" },
  { symbol: "TierId", status: "implemented", note: "L0–L6, L5 promotable to authority" },
];
