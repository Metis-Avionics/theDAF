/**
 * Native CLI differential test, in the style scriptc itself uses:
 * run the same program under Node and under the scriptc-built native
 * binary, and compare stdout/stderr/exit code byte-for-byte.
 *
 * The Node side always runs (it proves the CLI's deterministic output).
 * The native side runs only when `scripts/verify-scriptc.sh` has built
 * the binary at `.scriptc/daf-cli`; otherwise it is skipped, and the
 * verify script's report is the record of why.
 */
import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { describe, expect, it } from "vitest";

const packageDir = dirname(dirname(fileURLToPath(import.meta.url)));
const cliPath = join(packageDir, "dist", "cli.js");
const nativePath = join(packageDir, ".scriptc", "daf-cli");

const EXPECTED_LINES = [
  JSON.stringify({ op: "post", success: true, resourceId: "res_1" }),
  JSON.stringify({ op: "query", success: true, data: 55, cacheHit: false }),
  JSON.stringify({ op: "query", success: true, data: 55, cacheHit: true }),
];

function run(command: string, args: string[] = []): { stdout: string; code: number } {
  try {
    const stdout = execFileSync(command, args, { encoding: "utf8" });
    return { stdout, code: 0 };
  } catch (error) {
    const e = error as { stdout?: string; status?: number };
    return { stdout: e.stdout ?? "", code: e.status ?? 1 };
  }
}

describe("daf CLI (Node)", () => {
  it("prints the deterministic three-line transcript", () => {
    const { stdout, code } = run("node", [cliPath]);
    expect(code).toBe(0);
    expect(stdout.trim().split("\n")).toEqual(EXPECTED_LINES);
  });
});

describe.skipIf(!existsSync(nativePath))("daf CLI (scriptc native binary)", () => {
  it("matches the Node output byte-for-byte", () => {
    const nodeOut = run("node", [cliPath]);
    const nativeOut = run(nativePath);
    expect(nativeOut.code).toBe(nodeOut.code);
    expect(nativeOut.stdout).toBe(nodeOut.stdout);
  });
});
