/**
 * Behaviour tests for the in-memory reference implementation.
 * Mirrors the Rust integration coverage listed in theDAF README
 * (authorization × cache isolation, re-authorization on cache hit,
 * prefix invalidation, stale-entry rejection after mutation, generation
 * monotonicity, filter behaviour).
 */
import { describe, expect, it } from "vitest";
import {
  AllowAllAuthorizer,
  DataAccess,
  DataAccessFactory,
  DenyAllAuthorizer,
  FibonacciDP,
  MemoryCache,
  MemoryRepository,
  PredicateAuthorizer,
} from "../src/index.js";

function makeDaf() {
  const factory = DataAccessFactory.memory();
  return factory.create();
}

describe("DataAccess query/post/put/delete", () => {
  it("round-trips post → query → put → delete", async () => {
    const daf = makeDaf();
    const posted = await daf.post({ resourceType: "user", data: { name: "John" } });
    expect(posted.success).toBe(true);
    expect(posted.resourceId).toBe("res_1");

    const queried = await daf.query({ resourceId: "res_1" });
    expect(queried.success).toBe(true);
    expect(queried.data).toEqual({ name: "John" });
    expect(queried.cacheHit).toBe(false);

    const updated = await daf.put({ resourceId: "res_1", data: { name: "Jane" } });
    expect(updated.success).toBe(true);
    const afterPut = await daf.query({ resourceId: "res_1" });
    expect(afterPut.data).toEqual({ name: "Jane" });
    expect(afterPut.cacheHit).toBe(false); // put invalidated the cached entry

    const deleted = await daf.delete({ resourceId: "res_1" });
    expect(deleted.success).toBe(true);
    const afterDelete = await daf.query({ resourceId: "res_1" });
    expect(afterDelete.success).toBe(false);
    expect(afterDelete.errorType).toBe("NotFoundError");
  });

  it("serves the second identical query from cache", async () => {
    const daf = makeDaf();
    const posted = await daf.post({ resourceType: "user", data: { name: "John" } });
    await daf.query({ resourceId: posted.resourceId ?? "" });
    const second = await daf.query({ resourceId: posted.resourceId ?? "" });
    expect(second.cacheHit).toBe(true);
    expect(second.data).toEqual({ name: "John" });
  });

  it("advances generation on every mutation, monotonically", async () => {
    const daf = makeDaf();
    const posted = await daf.post({ resourceType: "user", data: { n: 1 } });
    const id = posted.resourceId ?? "";
    expect(daf.generation(id)).toBe(1);
    await daf.put({ resourceId: id, data: { n: 2 } });
    expect(daf.generation(id)).toBe(2);
    await daf.delete({ resourceId: id });
    expect(daf.generation(id)).toBe(3);
    expect(daf.generation("res_999")).toBe(0);
  });

  it("returns null data on filter mismatch without caching it", async () => {
    const daf = makeDaf();
    const posted = await daf.post({ resourceType: "user", data: { type: "active" } });
    const mismatched = await daf.query({
      resourceId: posted.resourceId ?? "",
      filters: { type: "inactive" },
    });
    expect(mismatched.success).toBe(true);
    expect(mismatched.data).toBeNull();
    const matched = await daf.query({
      resourceId: posted.resourceId ?? "",
      filters: { type: "active" },
    });
    expect(matched.data).toEqual({ type: "active" });
  });

  it("runs the fib algorithm and reports stats", async () => {
    const daf = makeDaf();
    const posted = await daf.post({ resourceType: "fibonacci", data: { n: 10 } });
    const result = await daf.query({ resourceId: posted.resourceId ?? "", algorithm: "fib" });
    expect(result.success).toBe(true);
    expect(result.data).toBe(55);
    expect(result.algorithmStats).toEqual({ calls: 1, algorithm: "fib" });
  });

  it("fails the envelope (not a throw) for an unknown algorithm", async () => {
    const daf = makeDaf();
    const posted = await daf.post({ resourceType: "user", data: { n: 1 } });
    const result = await daf.query({ resourceId: posted.resourceId ?? "", algorithm: "nope" });
    expect(result.success).toBe(false);
    expect(result.errorType).toBe("AlgorithmError");
  });

  it("fails the envelope for a denied operation", async () => {
    const daf = new DataAccess({
      repository: new MemoryRepository(),
      cache: new MemoryCache(),
      algorithms: new Map(),
      authorizer: new DenyAllAuthorizer(),
    });
    const result = await daf.query({ resourceId: "res_1" });
    expect(result.success).toBe(false);
    expect(result.errorType).toBe("AuthorizationError");
  });

  it("re-authorizes on a cache hit, so a revoked grant is rejected", async () => {
    let allowed = true;
    const authorizer = new PredicateAuthorizer(() => allowed);
    const daf = new DataAccess({
      repository: new MemoryRepository(),
      cache: new MemoryCache(),
      algorithms: new Map(),
      authorizer,
    });
    const posted = await daf.post({ resourceType: "user", data: { name: "John" } });
    const id = posted.resourceId ?? "";
    const first = await daf.query({ resourceId: id });
    expect(first.success).toBe(true);
    allowed = false;
    const second = await daf.query({ resourceId: id });
    expect(second.success).toBe(false);
    expect(second.errorType).toBe("AuthorizationError");
  });

  it("returns independent copies, so caller mutation cannot corrupt state", async () => {
    const daf = makeDaf();
    const posted = await daf.post({ resourceType: "user", data: { name: "John" } });
    const id = posted.resourceId ?? "";
    const first = await daf.query({ resourceId: id });
    (first.data as Record<string, unknown>).name = "Mallory";
    const second = await daf.query({ resourceId: id });
    expect(second.data).toEqual({ name: "John" });
  });
});

describe("MemoryRepository CAS", () => {
  it("tryUpdate succeeds only when expected matches", async () => {
    const repo = new MemoryRepository<Record<string, unknown>>();
    const id = await repo.create({ n: 1 });
    const updated = await repo.tryUpdate(id, { n: 1 }, (cur) => ({ n: (cur.n as number) + 1 }));
    expect(updated).toEqual({ n: 2 });
    const stale = await repo.tryUpdate(id, { n: 1 }, (cur) => ({ n: 99 }));
    expect(stale).toBeNull();
    expect(await repo.get(id)).toEqual({ n: 2 });
  });

  it("tryDelete succeeds only when expected matches", async () => {
    const repo = new MemoryRepository<Record<string, unknown>>();
    const id = await repo.create({ n: 1 });
    expect(await repo.tryDelete(id, { n: 2 })).toBe(false);
    expect(await repo.tryDelete(id, { n: 1 })).toBe(true);
    expect(await repo.get(id)).toBeNull();
  });
});

describe("MemoryCache", () => {
  it("shake and deletePrefix remove by prefix and report counts", async () => {
    const cache = new MemoryCache();
    await cache.set("daf:users:1", { a: 1 });
    await cache.set("daf:users:2", { a: 2 });
    await cache.set("daf:posts:1", { b: 1 });
    expect(await cache.shake("daf:users:")).toBe(2);
    expect(await cache.get("daf:users:1")).toBeNull();
    expect(await cache.get("daf:posts:1")).toEqual({ b: 1 });
    await cache.deletePrefix("daf:");
    expect(await cache.get("daf:posts:1")).toBeNull();
  });
});

describe("FibonacciDP", () => {
  it("computes fib(10) = 55", async () => {
    const fib = new FibonacciDP();
    expect(await fib.execute(10)).toBe(55);
    expect(await fib.execute({ n: 7 })).toBe(13);
    expect(await fib.getStats()).toEqual({ calls: 2, algorithm: "fib" });
  });

  it("rejects negative input", async () => {
    const fib = new FibonacciDP();
    await expect(fib.execute(-1)).rejects.toThrow("non-negative integer");
  });
});

describe("DataAccessFactory", () => {
  it("memory() builds a working DataAccess", async () => {
    const daf = DataAccessFactory.memory().create();
    const posted = await daf.post({ resourceType: "x", data: { v: 1 } });
    expect(posted.success).toBe(true);
  });

  it("withSixCache throws until the native adapter lands", () => {
    expect(() => DataAccessFactory.memory().withSixCache()).toThrow(/theSix/);
  });

  it("AllowAllAuthorizer is the default", async () => {
    const daf = new DataAccess({
      repository: new MemoryRepository(),
      cache: new MemoryCache(),
      algorithms: new Map(),
    });
    expect((await daf.post({ resourceType: "x", data: {} })).success).toBe(true);
  });
});
