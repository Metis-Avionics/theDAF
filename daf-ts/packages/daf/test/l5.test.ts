/**
 * L5 tests: HelixDB Cypher wire shape + RDF reference store.
 *
 * The HelixDB tests run against a local stub server and assert the exact
 * wire shape the Rust L5 tier documents (POST /v2/cypher,
 * {query, parameters, query_name} -> {columns, rows}). They do not prove
 * a live HelixDB server — the HelixDB worker's live test does that.
 */
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import {
  DAF_FFI_SYMBOLS,
  HelixCypherClient,
  MemoryRdfStore,
  hexDecode,
  hexEncode,
  hexToText,
  loadDafFfi,
  textToHex,
} from "../src/index.js";

let baseUrl = "";
let server: ReturnType<typeof createServer>;
const requests: { url: string; body: Record<string, unknown> }[] = [];
let rowsForNext: unknown[][] = [];

function readBody(req: IncomingMessage): Promise<Record<string, unknown>> {
  return new Promise((resolve) => {
    let data = "";
    req.on("data", (chunk: Buffer) => {
      data += chunk.toString();
    });
    req.on("end", () => resolve(data ? (JSON.parse(data) as Record<string, unknown>) : {}));
  });
}

beforeAll(async () => {
  server = createServer(async (req: IncomingMessage, res: ServerResponse) => {
    const body = await readBody(req);
    requests.push({ url: req.url ?? "", body });
    const rows = rowsForNext;
    rowsForNext = [];
    res.writeHead(200, { "content-type": "application/json" });
    res.end(JSON.stringify({ columns: ["value", "expiry"], rows }));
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

describe("HelixCypherClient wire shape", () => {
  it("POSTs to /v2/cypher with {query, parameters, query_name}", async () => {
    const client = new HelixCypherClient(baseUrl);
    await client.cypher("MATCH (n) RETURN n", { key: "abc" }, "thesix_get");
    const last = requests[requests.length - 1];
    expect(last.url).toBe("/v2/cypher");
    expect(last.body.query).toBe("MATCH (n) RETURN n");
    expect(last.body.parameters).toEqual({ key: "abc" });
    expect(last.body.query_name).toBe("thesix_get");
  });

  it("rejects https URLs (TLS is a later phase)", () => {
    expect(() => new HelixCypherClient("https://localhost:6969")).toThrow(/http:\/\//);
  });

  it("getEntry returns null on empty rows and an entry on a row", async () => {
    const client = new HelixCypherClient(baseUrl);
    rowsForNext = [];
    expect(await client.getEntry("aabb")).toBeNull();
    rowsForNext = [["ccdd", 0]];
    expect(await client.getEntry("aabb")).toEqual({ keyHex: "aabb", valueHex: "ccdd", expiryMs: 0 });
  });

  it("setEntry CREATEs when absent and MATCH-SETs when present", async () => {
    const client = new HelixCypherClient(baseUrl);
    rowsForNext = [];
    await client.setEntry({ keyHex: "aabb", valueHex: "ccdd", expiryMs: 0 });
    const created = requests[requests.length - 1];
    expect(created.body.query as string).toMatch(/^CREATE \(e:ThesixEntry/);

    rowsForNext = [["ccdd", 0]];
    await client.setEntry({ keyHex: "aabb", valueHex: "eeff", expiryMs: 0 });
    const updated = requests[requests.length - 1];
    expect(updated.body.query as string).toMatch(/^MATCH \(e:ThesixEntry/);
    expect(updated.body.query as string).toContain("SET e.value");
  });
});

describe("hex helpers", () => {
  it("round-trips text through hex", () => {
    expect(hexToText(textToHex("hello"))).toBe("hello");
    expect(hexEncode(new Uint8Array([0, 255, 16]))).toBe("00ff10");
    expect([...hexDecode("00ff10")]).toEqual([0, 255, 16]);
  });
});

describe("MemoryRdfStore", () => {
  it("stores and matches quads by pattern", () => {
    const store = new MemoryRdfStore();
    store.addQuad({ subject: "ex:alice", predicate: "ex:knows", object: "ex:bob" });
    store.addQuad({ subject: "ex:alice", predicate: "ex:age", object: "30" });
    store.addQuad({ subject: "ex:bob", predicate: "ex:knows", object: "ex:carol" });
    expect(store.count()).toBe(3);
    expect(store.match(undefined, "ex:knows")).toHaveLength(2);
    expect(store.match("ex:alice", "ex:age")).toEqual([
      { subject: "ex:alice", predicate: "ex:age", object: "30" },
    ]);
    store.clear();
    expect(store.count()).toBe(0);
  });
});

describe("FFI declarations", () => {
  it("declares exactly the seven verified daf-ffi symbols, in order", () => {
    expect([...DAF_FFI_SYMBOLS]).toEqual([
      "daf_data_access_new",
      "daf_data_access_free",
      "daf_query",
      "daf_post",
      "daf_put",
      "daf_delete",
      "daf_last_error_message",
    ]);
  });

  it("loadDafFfi throws until the native binding is built", () => {
    expect(() => loadDafFfi()).toThrow(/native binding is not built/);
  });
});
