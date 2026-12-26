/**
 * Parity tests: the TypeScript API surface against the documented
 * Python/Rust surface (theDAF README, "Python ↔ Rust Parity" table).
 *
 * Source of truth is read-only: the README parity table and src/daf.
 * Type-only symbols (interfaces/types) cannot be asserted at runtime;
 * they are asserted here via the `API_SURFACE` table in `index.ts`, which
 * the test checks entry-by-entry, plus a runtime-export check for the
 * symbols that do exist at runtime.
 */
import { describe, expect, it } from "vitest";
import {
  API_SURFACE,
  AlgorithmError,
  AuthorizationError,
  CacheError,
  DafErrorCode,
  DafHttpClient,
  DataAccess,
  DataAccessError,
  DataAccessFactory,
  FibonacciDP,
  GenerationKeyError,
  HelixCypherClient,
  MemoryCache,
  MemoryRdfStore,
  MemoryRepository,
  NotFoundError,
  RepositoryError,
  ValidationError,
} from "../src/index.js";

describe("runtime exports", () => {
  it("exposes the DataAccess surface", () => {
    expect(DataAccess).toBeTypeOf("function");
    expect(DataAccessFactory).toBeTypeOf("function");
    expect(MemoryRepository).toBeTypeOf("function");
    expect(MemoryCache).toBeTypeOf("function");
    expect(FibonacciDP).toBeTypeOf("function");
    expect(DafHttpClient).toBeTypeOf("function");
    expect(HelixCypherClient).toBeTypeOf("function");
    expect(MemoryRdfStore).toBeTypeOf("function");
  });

  it("exposes the full error taxonomy", () => {
    for (const cls of [
      DataAccessError,
      NotFoundError,
      ValidationError,
      RepositoryError,
      CacheError,
      GenerationKeyError,
      AlgorithmError,
      AuthorizationError,
    ]) {
      expect(cls).toBeTypeOf("function");
    }
    expect(DafErrorCode.Ok).toBe(0);
    expect(DafErrorCode.InvalidArgument).toBe(1);
    expect(DafErrorCode.NotFound).toBe(2);
    expect(DafErrorCode.AuthorizationFailed).toBe(3);
    expect(DafErrorCode.ValidationFailed).toBe(4);
    expect(DafErrorCode.InternalError).toBe(5);
  });
});

describe("API_SURFACE parity table", () => {
  it("covers every symbol from the README parity table", () => {
    const symbols = new Set(API_SURFACE.map((e) => e.symbol));
    for (const symbol of [
      "DataAccess",
      "DataAccessFactory",
      "DataAccessError",
      "NotFoundError",
      "ValidationError",
      "RepositoryError",
      "CacheError",
      "AlgorithmError",
      "AuthorizationError",
      "Repository",
      "Cache",
      "Algorithm",
      "Authorizer",
      "QueryInfo",
      "PostInfo",
      "PutInfo",
      "DeleteInfo",
      "QueryResult",
      "MutationResult",
      "MemoryRepository",
      "MemoryCache",
      "FibonacciDP",
      "Generation",
    ]) {
      expect(symbols.has(symbol), `missing from API_SURFACE: ${symbol}`).toBe(true);
    }
  });

  it("records the Python-only symbols instead of silently dropping them", () => {
    const pythonOnly = API_SURFACE.filter((e) => e.status === "python-only").map((e) => e.symbol);
    for (const symbol of ["Memo", "ResourceMemo", "TreeCollector", "walk_tree", "collect_tree"]) {
      expect(pythonOnly).toContain(symbol);
    }
  });

  it("records the Rust-only additions", () => {
    const rustOnly = API_SURFACE.filter((e) => e.status === "rust-only").map((e) => e.symbol);
    // Generation is type-only in TS (Missing / Valid(u64) in contracts.ts),
    // not rust-only, so it is deliberately absent from this list.
    expect(rustOnly).toEqual(expect.arrayContaining(["ResourceId", "UserId", "AlgorithmStats"]));
  });

  it("marks the unfinished seams as stubs, never as implemented", () => {
    const stubs = new Map(
      API_SURFACE.filter((e) => e.status === "stub").map((e) => [e.symbol, e.note]),
    );
    expect(stubs.has("DafFfi")).toBe(true);
    expect(API_SURFACE.find((e) => e.symbol === "DafFfi")?.note).toMatch(/native binding not built/);
    expect(API_SURFACE.find((e) => e.symbol === "DataAccessFactory")?.note).toMatch(/withSixCache\(\) is a stub/);
  });

  it("has no entry without a note explaining its status", () => {
    for (const entry of API_SURFACE) {
      if (entry.status !== "implemented") {
        expect(entry.note.length, `${entry.symbol} needs a note`).toBeGreaterThan(0);
      }
    }
  });
});
