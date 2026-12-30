/**
 * HTTP transport to the Rust backend.
 *
 * Transport seam chosen: HTTP first (daf-http). The FFI seam is the
 * future native path and lives in `ffi.ts`; it is NOT reimplemented here.
 * No cache, PQC, TLS, or Rig logic lives in this module — the TypeScript
 * SDK is a client of the Rust/LLVM backend, not a second implementation.
 *
 * ROUTE WARNING: daf-http has an Axum router but, at the time of writing,
 * no listener and no published route table. The default paths below
 * (`/v1/query`, `/v1/post`, `/v1/put`, `/v1/delete`) are PROVISIONAL and
 * must be confirmed against daf-http when its listener lands. They are
 * configurable via `DafHttpClientOptions.paths` precisely so the SDK does
 * not have to change when the real routes are published. The tests run
 * against a local stub server implementing these provisional paths.
 */

import type {
  DeleteInfo,
  MutationResult,
  PostInfo,
  PutInfo,
  QueryInfo,
  QueryResult,
} from "./contracts.js";
import { DataAccessError, errorCodeForHttpStatus } from "./errors.js";

export interface DafHttpPaths {
  query?: string;
  post?: string;
  put?: string;
  delete?: string;
}

export interface DafHttpClientOptions {
  /** Base URL of the daf-http server, e.g. `http://localhost:8080`. */
  baseUrl: string;
  /** Route overrides. Defaults are provisional — see the module docstring. */
  paths?: DafHttpPaths;
  /** Fetch implementation (defaults to global fetch). Injectable for tests. */
  fetchImpl?: typeof fetch;
  /** Extra headers sent on every request (e.g. authorization). */
  headers?: Record<string, string>;
}

const DEFAULT_PATHS: Required<DafHttpPaths> = {
  query: "/v1/query",
  post: "/v1/post",
  put: "/v1/put",
  delete: "/v1/delete",
};

export class DafHttpClient {
  readonly baseUrl: string;
  private readonly paths: Required<DafHttpPaths>;
  private readonly fetchImpl: typeof fetch;
  private readonly headers: Record<string, string>;

  constructor(options: DafHttpClientOptions) {
    this.baseUrl = options.baseUrl.replace(/\/$/, "");
    this.paths = { ...DEFAULT_PATHS, ...options.paths };
    this.fetchImpl = options.fetchImpl ?? fetch;
    this.headers = options.headers ?? {};
  }

  /** The resolved route table (provisional defaults unless overridden). */
  get resolvedPaths(): Required<DafHttpPaths> {
    return { ...this.paths };
  }

  private async request<T>(path: string, body: unknown): Promise<T> {
    let response: Response;
    try {
      response = await this.fetchImpl(`${this.baseUrl}${path}`, {
        method: "POST",
        headers: { "content-type": "application/json", ...this.headers },
        body: JSON.stringify(body),
      });
    } catch (cause) {
      throw new DataAccessError(
        `daf-http request to ${path} failed: ${cause instanceof Error ? cause.message : String(cause)}`,
      );
    }
    if (!response.ok) {
      const text = await response.text().catch(() => "");
      const code = errorCodeForHttpStatus(response.status);
      throw new DataAccessError(
        `daf-http ${path} returned HTTP ${response.status}${text ? `: ${text}` : ""}`,
        code,
      );
    }
    return (await response.json()) as T;
  }

  async query(info: QueryInfo): Promise<QueryResult> {
    return this.request<QueryResult>(this.paths.query, info);
  }

  async post(info: PostInfo): Promise<MutationResult> {
    return this.request<MutationResult>(this.paths.post, info);
  }

  async put(info: PutInfo): Promise<MutationResult> {
    return this.request<MutationResult>(this.paths.put, info);
  }

  async delete(info: DeleteInfo): Promise<MutationResult> {
    return this.request<MutationResult>(this.paths.delete, info);
  }
}
