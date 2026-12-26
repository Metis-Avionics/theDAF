/**
 * L5 tier: HelixDB (Cypher over HTTP) and Oxigraph (RDF/SPO).
 *
 * HelixDB seam: this module speaks the same documented wire shape as the
 * Rust L5 HelixDB tier in theSix (`src/tier/backends/l5_helix.rs`):
 * `POST /v2/cypher` with body `{query, parameters, query_name}` and
 * response `{columns, rows}`. Each entry is one `ThesixEntry` node with
 * hex-encoded key/value and an absolute expiry in millis (0 = never).
 * `set` is match-then-create (no MERGE in the Cypher profile), exactly as
 * in the Rust tier. Only `http://` URLs are accepted here, matching the
 * Rust tier (TLS is a later phase).
 *
 * The HelixDB TypeScript SDK (`@helix-db/helix-db`) is the future typed
 * client for this tier. It is NOT wired in yet: its API surface has not
 * been verified against the installed package in this scaffold, and this
 * module deliberately does not invent calls to it. When it is wired, it
 * must speak the same `/v2/cypher` wire shape. The live server the
 * HelixDB worker verified was `ghcr.io/helixdb/helixdb:v0.0.22` on
 * `http://localhost:8080` (Podman, in-memory storage); the `helix start
 * dev` CLI instance serves `http://localhost:6969`. Both are valid base
 * URLs for this client.
 *
 * Oxigraph seam: the Rust L5 Oxigraph tier is an in-process
 * `oxigraph::store::Store` RDF/SPO backend. There is no verified
 * Oxigraph JavaScript/WASM binding wired in here. This module provides
 * the RDF quad types and an in-memory reference `RdfStore` with the same
 * shape, so code can be written against the interface today and a real
 * Oxigraph binding swapped in later without changing call sites. The
 * in-memory store is a reference, not the Oxigraph engine — do not cite
 * it as Oxigraph behaviour.
 */

import { DataAccessError } from "./errors.js";

export interface CypherResponse {
  columns: string[];
  rows: unknown[][];
}

export interface HelixEntry {
  keyHex: string;
  valueHex: string;
  /** Absolute expiry in millis since the Unix epoch, or 0 for "never". */
  expiryMs: number;
}

export function hexEncode(bytes: Uint8Array): string {
  let out = "";
  for (const b of bytes) out += b.toString(16).padStart(2, "0");
  return out;
}

export function hexDecode(text: string): Uint8Array {
  if (text.length % 2 !== 0) throw new DataAccessError(`invalid hex string: ${text}`);
  const out = new Uint8Array(text.length / 2);
  for (let i = 0; i < out.length; i++) {
    out[i] = parseInt(text.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

export function textToHex(text: string): string {
  return hexEncode(new TextEncoder().encode(text));
}

export function hexToText(hex: string): string {
  return new TextDecoder().decode(hexDecode(hex));
}

export class HelixCypherClient {
  readonly baseUrl: string;
  private readonly fetchImpl: typeof fetch;

  constructor(baseUrl: string, fetchImpl: typeof fetch = fetch) {
    if (!baseUrl.startsWith("http://")) {
      throw new DataAccessError(
        `HelixDB base URL must be http:// (TLS is a later phase): ${baseUrl}`,
      );
    }
    this.baseUrl = baseUrl.replace(/\/$/, "");
    this.fetchImpl = fetchImpl;
  }

  async cypher(
    query: string,
    parameters: Record<string, unknown> = {},
    queryName?: string,
  ): Promise<CypherResponse> {
    const body: Record<string, unknown> = { query, parameters };
    if (queryName !== undefined) body.query_name = queryName;
    const response = await this.fetchImpl(`${this.baseUrl}/v2/cypher`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    });
    if (!response.ok) {
      throw new DataAccessError(`HelixDB /v2/cypher returned HTTP ${response.status}`);
    }
    return (await response.json()) as CypherResponse;
  }

  /** Read one entry by hex key. Returns null when absent or expired. */
  async getEntry(keyHex: string): Promise<HelixEntry | null> {
    const res = await this.cypher(
      "MATCH (e:ThesixEntry {key: $key}) RETURN e.value AS value, e.expiry AS expiry",
      { key: keyHex },
    );
    if (res.rows.length === 0) return null;
    const [value, expiry] = res.rows[0] as [string, number];
    const expiryMs = typeof expiry === "number" ? expiry : Number(expiry);
    if (expiryMs !== 0 && expiryMs <= Date.now()) return null;
    return { keyHex, valueHex: String(value), expiryMs };
  }

  /**
   * Store one entry. Match-then-create (no MERGE): UPDATE when the node
   * exists, CREATE when it does not — same as the Rust tier.
   */
  async setEntry(entry: HelixEntry): Promise<void> {
    const existing = await this.getEntry(entry.keyHex);
    if (existing !== null) {
      await this.cypher(
        "MATCH (e:ThesixEntry {key: $key}) SET e.value = $value, e.expiry = $expiry",
        { key: entry.keyHex, value: entry.valueHex, expiry: entry.expiryMs },
      );
      return;
    }
    await this.cypher(
      "CREATE (e:ThesixEntry {key: $key, value: $value, expiry: $expiry})",
      { key: entry.keyHex, value: entry.valueHex, expiry: entry.expiryMs },
    );
  }
}

/** An RDF quad: subject — predicate — object, optionally in a named graph. */
export interface Quad {
  subject: string;
  predicate: string;
  object: string;
  graph?: string;
}

export interface RdfStore {
  addQuad(quad: Quad): void;
  match(subject?: string, predicate?: string, object?: string, graph?: string): Quad[];
  count(): number;
  clear(): void;
}

/**
 * In-memory reference RDF store. Same interface shape as the Rust L5
 * Oxigraph tier's SPO projection; not the Oxigraph engine.
 */
export class MemoryRdfStore implements RdfStore {
  private readonly quads: Quad[] = [];

  addQuad(quad: Quad): void {
    this.quads.push({ ...quad });
  }

  match(subject?: string, predicate?: string, object?: string, graph?: string): Quad[] {
    return this.quads
      .filter(
        (q) =>
          (subject === undefined || q.subject === subject) &&
          (predicate === undefined || q.predicate === predicate) &&
          (object === undefined || q.object === object) &&
          (graph === undefined || q.graph === graph),
      )
      .map((q) => ({ ...q }));
  }

  count(): number {
    return this.quads.length;
  }

  clear(): void {
    this.quads.length = 0;
  }
}
