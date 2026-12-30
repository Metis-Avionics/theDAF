/**
 * Transport tests, against a local stub HTTP server.
 *
 * The stub implements the PROVISIONAL route table (/v1/query, /v1/post,
 * /v1/put, /v1/delete) — see transport.ts. These tests prove the client
 * speaks the envelope shape and maps HTTP errors to FFI codes; they do
 * not prove the real daf-http routes, which do not exist yet.
 */
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { DafErrorCode, DafHttpClient, DataAccessError } from "../src/index.js";

let baseUrl = "";
let server: ReturnType<typeof createServer>;
const seen: { method: string; url: string; body: unknown }[] = [];

function readBody(req: IncomingMessage): Promise<unknown> {
  return new Promise((resolve) => {
    let data = "";
    req.on("data", (chunk: Buffer) => {
      data += chunk.toString();
    });
    req.on("end", () => resolve(data ? JSON.parse(data) : null));
  });
}

beforeAll(async () => {
  server = createServer(async (req: IncomingMessage, res: ServerResponse) => {
    const body = await readBody(req);
    seen.push({ method: req.method ?? "", url: req.url ?? "", body });
    if (req.url === "/v1/query" && (body as { resourceId?: string })?.resourceId === "missing") {
      res.writeHead(404, { "content-type": "application/json" });
      res.end(JSON.stringify({ error: "not found" }));
      return;
    }
    res.writeHead(200, { "content-type": "application/json" });
    res.end(
      JSON.stringify({
        success: true,
        data: { echo: body },
        cacheHit: false,
        timestamp: new Date().toISOString(),
      }),
    );
  });
  await new Promise<void>((resolve) => {
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      const port = typeof address === "object" && address !== null ? address.port : 0;
      baseUrl = `http://127.0.0.1:${port}`;
      resolve();
    });
  });
});

afterAll(async () => {
  await new Promise<void>((resolve) => server.close(() => resolve()));
});

describe("DafHttpClient", () => {
  it("posts the query envelope to the provisional /v1/query route", async () => {
    const client = new DafHttpClient({ baseUrl });
    const result = await client.query({ resourceId: "res_1", filters: { type: "active" } });
    expect(result.success).toBe(true);
    const last = seen[seen.length - 1];
    expect(last.url).toBe("/v1/query");
    expect(last.body).toEqual({ resourceId: "res_1", filters: { type: "active" } });
  });

  it("posts mutations to their routes", async () => {
    const client = new DafHttpClient({ baseUrl });
    await client.post({ resourceType: "user", data: { name: "John" } });
    expect(seen[seen.length - 1].url).toBe("/v1/post");
    await client.put({ resourceId: "res_1", data: { name: "Jane" } });
    expect(seen[seen.length - 1].url).toBe("/v1/put");
    await client.delete({ resourceId: "res_1" });
    expect(seen[seen.length - 1].url).toBe("/v1/delete");
  });

  it("maps HTTP 404 to DafErrorCode.NotFound", async () => {
    const client = new DafHttpClient({ baseUrl });
    const error = await client.query({ resourceId: "missing" }).catch((e: unknown) => e);
    expect(error).toBeInstanceOf(DataAccessError);
    expect((error as DataAccessError).code).toBe(DafErrorCode.NotFound);
  });

  it("exposes the resolved (provisional) route table", () => {
    const client = new DafHttpClient({ baseUrl });
    expect(client.resolvedPaths).toEqual({
      query: "/v1/query",
      post: "/v1/post",
      put: "/v1/put",
      delete: "/v1/delete",
    });
    const custom = new DafHttpClient({ baseUrl, paths: { query: "/query" } });
    expect(custom.resolvedPaths.query).toBe("/query");
  });
});
