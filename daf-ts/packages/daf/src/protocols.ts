/**
 * Protocol (trait) definitions.
 *
 * Mirrors the Python `daf.core.protocols` Protocol classes and the Rust
 * traits in daf-core. Protocol/trait method counts are part of the parity
 * table: Repository (6), Cache (6), Algorithm (2), Authorizer (1).
 *
 * Ownership rule (same in all three languages): implementations own their
 * stored values and return independent copies. Callers must not mutate
 * returned values in place. Python uses `copy.deepcopy()` at ownership
 * boundaries; TypeScript uses `structuredClone` (see `memory.ts`);
 * Rust uses `Arc<T>`. The observable behaviour — independent copies — is
 * identical; the mechanism differs.
 */

/** A user/subject. Only a stable `.id` is required; extra fields are allowed. */
export interface Subject {
  readonly id: string;
  readonly [key: string]: unknown;
}

export interface Repository<T> {
  /** Retrieve an item by key. Returns null if not found. */
  get(key: string): Promise<T | null>;
  /** Save an item with the given key. */
  save(key: string, value: T): Promise<void>;
  /** Delete an item by key. */
  delete(key: string): Promise<void>;
  /** Create a new item and return its generated resource ID. */
  create(value: T): Promise<string>;
  /**
   * Conditionally update if the current value equals `expected`
   * (compare-and-swap). Returns the new value on success, null on mismatch.
   */
  tryUpdate(key: string, expected: T, update: (current: T) => T): Promise<T | null>;
  /** Conditionally delete if the current value equals `expected`. */
  tryDelete(key: string, expected: T): Promise<boolean>;
}

export interface Cache {
  /** Retrieve a value. Returns null if not found or expired. */
  get(key: string): Promise<unknown | null>;
  /** Store a value. */
  set(key: string, value: unknown): Promise<void>;
  /** Delete a value by key. */
  delete(key: string): Promise<void>;
  /** Delete all values with keys starting with `prefix`. */
  deletePrefix(prefix: string): Promise<void>;
  /** Delete all values with keys starting with `prefix`; returns keys removed. */
  shake(prefix: string): Promise<number>;
  /** Clear all values. */
  clear(): Promise<void>;
}

export interface Algorithm {
  /** Execute the algorithm. Must not mutate its input. */
  execute(input: unknown): Promise<unknown>;
  /** Execution statistics. */
  getStats(): Promise<Record<string, unknown>>;
}

export interface Authorizer {
  /**
   * Authorize `operation` on `resourceId` for `user`.
   * Throws AuthorizationError if not authorized, NotFoundError if the
   * resource does not exist. `data` is the resource data, for atomic
   * authorization decisions.
   */
  authorize(
    operation: string,
    resourceId: string | null,
    user: Subject | null,
    data?: unknown,
  ): Promise<void>;
}
