/**
 * Native-verification CLI entry for theDAF TypeScript SDK.
 *
 * Deterministic by design: it posts one fibonacci input, queries it twice
 * (miss, then cache hit), and prints one JSON object per line. The same
 * program is run under Node (`node dist/cli.js`) and under the
 * scriptc-built native binary, and the outputs are compared byte-for-byte
 * (differential test, in the style scriptc itself uses). See
 * `scripts/verify-scriptc.sh` and `test/scriptc-differential.test.ts`.
 *
 * Kept deliberately scriptc-friendly: no `any`, no dynamic imports, no
 * Node-only APIs beyond `console`. If `scriptc coverage` flags a
 * construct here, the coverage report — not a silent fallback — is the
 * record of it.
 */
import { DataAccessFactory } from "./memory.js";

async function main(): Promise<void> {
  const factory = DataAccessFactory.memory();
  const daf = factory.create();

  const posted = await daf.post({ resourceType: "fibonacci", data: { n: 10 } });
  console.log(
    JSON.stringify({ op: "post", success: posted.success, resourceId: posted.resourceId }),
  );

  const resourceId = posted.resourceId ?? "";
  const queried = await daf.query({ resourceId, algorithm: "fib" });
  console.log(
    JSON.stringify({
      op: "query",
      success: queried.success,
      data: queried.data,
      cacheHit: queried.cacheHit,
    }),
  );

  const cached = await daf.query({ resourceId, algorithm: "fib" });
  console.log(
    JSON.stringify({
      op: "query",
      success: cached.success,
      data: cached.data,
      cacheHit: cached.cacheHit,
    }),
  );
}

await main();
