/**
 * In-memory reference implementation.
 *
 * Mirrors the Python `MemoryRepository` / `MemoryCache` / `FibonacciDP` and
 * the Rust `MemoryRepository` / `MemoryCache` in daf-repository / daf-cache.
 * Python is the semantic reference; this is the TypeScript rendering of it.
 *
 * Divergences, recorded honestly:
 * - Ownership: Python uses `copy.deepcopy()` at all boundaries. TypeScript
 *   uses `structuredClone`, which is equivalent for JSON values but does
 *   not clone functions, symbols, or class instances with prototypes.
 *   All values flowing through DataAccess are JSON values, so the
 *   observable behaviour matches.
 * - Equality for CAS (`tryUpdate`/`tryDelete`): Python uses identity/dict
 *   equality; Rust serialises to JSON for equality. TypeScript follows
 *   Rust here and compares `JSON.stringify` output.
 * - Resource IDs: Python's `MemoryRepository.create` generates its own
 *   IDs; the exact format is implementation-defined. TypeScript uses
 *   `res_<counter>`; do not rely on the format.
 * - Cache key: Python hashes the key payload with hashlib; TypeScript
 *   uses FNV-1a (non-cryptographic, cache-key use only — same role as
 *   theSix's FNV-1a content digest, which is explicitly not for security).
 */

import {
  failedMutationResult,
  failedQueryResult,
  type DeleteInfo,
  type MutationResult,
  type PostInfo,
  type PutInfo,
  type QueryInfo,
  type QueryResult,
  successMutationResult,
  successQueryResult,
} from "./contracts.js";
import {
  AlgorithmError,
  AuthorizationError,
  DataAccessError,
  NotFoundError,
  NotImplementedError,
} from "./errors.js";
import type { Algorithm, Authorizer, Cache, Repository, Subject } from "./protocols.js";

/** Deep-copy a JSON value. See the module docstring for the limits. */
export function deepCopy<T>(value: T): T {
  return structuredClone(value);
}

export function deepEqual(a: unknown, b: unknown): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

/** FNV-1a 32-bit hash, hex-encoded. Cache keys only — not cryptographic. */
export function fnv1aHex(input: string): string {
  let hash = 0x811c9dc5;
  for (let i = 0; i < input.length; i++) {
    hash ^= input.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193);
  }
  return (hash >>> 0).toString(16).padStart(8, "0");
}

export class MemoryRepository<T extends Record<string, unknown>> implements Repository<T> {
  private readonly items = new Map<string, T>();
  private counter = 0;

  async get(key: string): Promise<T | null> {
    const value = this.items.get(key);
    return value === undefined ? null : deepCopy(value);
  }

  async save(key: string, value: T): Promise<void> {
    this.items.set(key, deepCopy(value));
  }

  async delete(key: string): Promise<void> {
    this.items.delete(key);
  }

  async create(value: T): Promise<string> {
    const id = `res_${++this.counter}`;
    this.items.set(id, deepCopy(value));
    return id;
  }

  async tryUpdate(key: string, expected: T, update: (current: T) => T): Promise<T | null> {
    const current = this.items.get(key);
    if (current === undefined) return null;
    if (!deepEqual(current, expected)) return null;
    const next = update(deepCopy(current));
    this.items.set(key, deepCopy(next));
    return deepCopy(next);
  }

  async tryDelete(key: string, expected: T): Promise<boolean> {
    const current = this.items.get(key);
    if (current === undefined) return false;
    if (!deepEqual(current, expected)) return false;
    this.items.delete(key);
    return true;
  }
}

interface CacheEntry {
  value: unknown;
  expiresAt: number | null;
}

export class MemoryCache implements Cache {
  private readonly items = new Map<string, CacheEntry>();

  async get(key: string): Promise<unknown | null> {
    const entry = this.items.get(key);
    if (entry === undefined) return null;
    if (entry.expiresAt !== null && entry.expiresAt <= Date.now()) {
      this.items.delete(key);
      return null;
    }
    return deepCopy(entry.value);
  }

  async set(key: string, value: unknown, ttlMs?: number): Promise<void> {
    this.items.set(key, {
      value: deepCopy(value),
      expiresAt: ttlMs === undefined ? null : Date.now() + ttlMs,
    });
  }

  async delete(key: string): Promise<void> {
    this.items.delete(key);
  }

  async deletePrefix(prefix: string): Promise<void> {
    for (const key of [...this.items.keys()]) {
      if (key.startsWith(prefix)) this.items.delete(key);
    }
  }

  async shake(prefix: string): Promise<number> {
    let removed = 0;
    for (const key of [...this.items.keys()]) {
      if (key.startsWith(prefix)) {
        this.items.delete(key);
        removed++;
      }
    }
    return removed;
  }

  async clear(): Promise<void> {
    this.items.clear();
  }
}

/** Fibonacci via dynamic programming, mirroring Python `FibonacciDP` / Rust `daf-algorithms`. */
export class FibonacciDP implements Algorithm {
  private calls = 0;

  async execute(input: unknown): Promise<unknown> {
    this.calls++;
    const n = typeof input === "number" ? input : (input as { n?: unknown } | null)?.n;
    if (typeof n !== "number" || !Number.isInteger(n) || n < 0) {
      throw new AlgorithmError(`FibonacciDP expects a non-negative integer, got ${JSON.stringify(input)}`);
    }
    let a = 0;
    let b = 1;
    for (let i = 0; i < n; i++) {
      const next = a + b;
      a = b;
      b = next;
    }
    return a;
  }

  async getStats(): Promise<Record<string, unknown>> {
    return { calls: this.calls, algorithm: "fib" };
  }
}

export class AllowAllAuthorizer implements Authorizer {
  async authorize(): Promise<void> {
    return;
  }
}

export class DenyAllAuthorizer implements Authorizer {
  async authorize(operation: string): Promise<void> {
    throw new AuthorizationError(`operation ${operation} is not authorized`);
  }
}

export class PredicateAuthorizer implements Authorizer {
  constructor(private readonly predicate: (operation: string, resourceId: string | null, user: Subject | null) => boolean) {}

  async authorize(operation: string, resourceId: string | null, user: Subject | null): Promise<void> {
    if (!this.predicate(operation, resourceId, user)) {
      throw new AuthorizationError(`operation ${operation} is not authorized for this subject`);
    }
  }
}

export interface DataAccessOptions {
  repository: Repository<Record<string, unknown>>;
  cache: Cache;
  algorithms: Map<string, Algorithm>;
  authorizer?: Authorizer;
}

/**
 * DataAccess orchestration, mirroring Python `daf.core.access.DataAccess`
 * and Rust `daf-application::DataAccess`.
 *
 * Write-through consistency: all mutations flow through DataAccess so
 * cache invalidation fires. Direct repository writes bypass invalidation.
 * Query re-authorizes on a cache hit (stale grants are rejected), and a
 * query performs at most one repository read (single-read invariant).
 */
export class DataAccess {
  private readonly repository: Repository<Record<string, unknown>>;
  private readonly cache: Cache;
  private readonly algorithms: Map<string, Algorithm>;
  private readonly authorizer: Authorizer;
  private readonly generations = new Map<string, number>();

  constructor(options: DataAccessOptions) {
    this.repository = options.repository;
    this.cache = options.cache;
    this.algorithms = options.algorithms;
    this.authorizer = options.authorizer ?? new AllowAllAuthorizer();
  }

  private namespaceOf(resourceId: string): string {
    const idx = resourceId.indexOf(":");
    return idx === -1 ? "default" : resourceId.slice(0, idx);
  }

  private cacheKey(info: QueryInfo, user: Subject | null): string {
    const payload = JSON.stringify({
      resourceId: info.resourceId,
      filters: info.filters ?? null,
      algorithm: info.algorithm ?? null,
      userId: user?.id ?? null,
      namespace: this.namespaceOf(info.resourceId),
    });
    return `daf:${this.namespaceOf(info.resourceId)}:${fnv1aHex(payload)}`;
  }

  private currentGeneration(resourceId: string): number {
    return this.generations.get(resourceId) ?? 0;
  }

  private advanceGeneration(resourceId: string): void {
    this.generations.set(resourceId, this.currentGeneration(resourceId) + 1);
  }

  /** Current generation for a resource (0 = never mutated / missing). */
  generation(resourceId: string): number {
    return this.currentGeneration(resourceId);
  }

  private async invalidate(resourceId: string): Promise<void> {
    await this.cache.deletePrefix(`daf:${this.namespaceOf(resourceId)}:`);
  }

  private static applyFilters(data: unknown, filters: Record<string, unknown> | null | undefined): unknown {
    if (!filters || typeof data !== "object" || data === null) return data;
    const record = data as Record<string, unknown>;
    for (const [key, expected] of Object.entries(filters)) {
      if (!deepEqual(record[key], expected)) return null;
    }
    return data;
  }

  async query(info: QueryInfo, user: Subject | null = null): Promise<QueryResult> {
    try {
      await this.authorizer.authorize("query", info.resourceId, user);
      const key = this.cacheKey(info, user);
      const cached = await this.cache.get(key);
      if (cached !== null) {
        // Re-authorize on a cache hit: a stale grant must not serve data.
        await this.authorizer.authorize("query", info.resourceId, user, cached);
        return successQueryResult(cached, { cacheHit: true });
      }
      const raw = await this.repository.get(info.resourceId);
      if (raw === null) {
        throw new NotFoundError(`resource ${info.resourceId} not found`);
      }
      let data: unknown = DataAccess.applyFilters(raw, info.filters ?? null);
      let stats: Record<string, unknown> | null = null;
      if (data !== null && info.algorithm) {
        const algorithm = this.algorithms.get(info.algorithm);
        if (algorithm === undefined) {
          throw new AlgorithmError(`unknown algorithm ${info.algorithm}`);
        }
        data = await algorithm.execute(data);
        stats = await algorithm.getStats();
      }
      if (data !== null) {
        await this.cache.set(key, data);
      }
      return successQueryResult(data, { cacheHit: false, algorithmStats: stats });
    } catch (error) {
      if (error instanceof DataAccessError) {
        return failedQueryResult(error.message, error.name);
      }
      throw error;
    }
  }

  async post(info: PostInfo, user: Subject | null = null): Promise<MutationResult> {
    try {
      await this.authorizer.authorize("post", null, user, info.data);
      const resourceId = await this.repository.create(info.data);
      this.advanceGeneration(resourceId);
      await this.invalidate(resourceId);
      return successMutationResult(resourceId, info.data);
    } catch (error) {
      if (error instanceof DataAccessError) {
        return failedMutationResult(error.message, error.name);
      }
      throw error;
    }
  }

  async put(info: PutInfo, user: Subject | null = null): Promise<MutationResult> {
    try {
      await this.authorizer.authorize("put", info.resourceId, user, info.data);
      const existing = await this.repository.get(info.resourceId);
      if (existing === null) {
        throw new NotFoundError(`resource ${info.resourceId} not found`);
      }
      await this.repository.save(info.resourceId, info.data);
      this.advanceGeneration(info.resourceId);
      await this.invalidate(info.resourceId);
      return successMutationResult(info.resourceId, info.data);
    } catch (error) {
      if (error instanceof DataAccessError) {
        return failedMutationResult(error.message, error.name);
      }
      throw error;
    }
  }

  async delete(info: DeleteInfo, user: Subject | null = null): Promise<MutationResult> {
    try {
      await this.authorizer.authorize("delete", info.resourceId, user);
      const existing = await this.repository.get(info.resourceId);
      if (existing === null) {
        throw new NotFoundError(`resource ${info.resourceId} not found`);
      }
      await this.repository.delete(info.resourceId);
      this.advanceGeneration(info.resourceId);
      await this.invalidate(info.resourceId);
      return successMutationResult(info.resourceId, null);
    } catch (error) {
      if (error instanceof DataAccessError) {
        return failedMutationResult(error.message, error.name);
      }
      throw error;
    }
  }
}

export interface DataAccessFactoryOptions {
  repository?: Repository<Record<string, unknown>>;
  cache?: Cache;
  algorithms?: Map<string, Algorithm>;
  authorizer?: Authorizer;
}

/**
 * Composition root, mirroring Python `DataAccessFactory`.
 * `DataAccessFactory.memory()` is the blank-project default: in-memory
 * repository + cache, the `fib` algorithm, allow-all authorisation.
 */
export class DataAccessFactory {
  private readonly options: DataAccessFactoryOptions;

  constructor(options: DataAccessFactoryOptions = {}) {
    this.options = options;
  }

  static memory(): DataAccessFactory {
    const algorithms = new Map<string, Algorithm>();
    algorithms.set("fib", new FibonacciDP());
    return new DataAccessFactory({
      repository: new MemoryRepository<Record<string, unknown>>(),
      cache: new MemoryCache(),
      algorithms,
      authorizer: new AllowAllAuthorizer(),
    });
  }

  create(): DataAccess {
    return new DataAccess({
      repository: this.options.repository ?? new MemoryRepository<Record<string, unknown>>(),
      cache: this.options.cache ?? new MemoryCache(),
      algorithms: this.options.algorithms ?? new Map<string, Algorithm>(),
      authorizer: this.options.authorizer,
    });
  }

  /**
   * The native theSix-backed cache (`SixCache` over thesix
   * `CacheManager`, `DataAccessFactory::with_six_cache` in Rust).
   *
   * BLOCKED: the Rust daf-six adapter is still in flight (Phase 0) and
   * no TypeScript native binding exists yet. This throws until the FFI
   * transport in `ffi.ts` lands. It is a stub, not a silent fallback.
   */
  withSixCache(): DataAccess {
    throw new NotImplementedError(
      "withSixCache is not available yet: the native theSix adapter (daf-six) is still in flight and no TypeScript FFI binding exists. Use DataAccessFactory.memory() for now.",
    );
  }
}
