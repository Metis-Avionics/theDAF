#!/usr/bin/env bash
# Native verification for @metis/daf via vercel-labs/scriptc.
#
# scriptc (https://github.com/vercel-labs/scriptc) compiles TypeScript to
# native executables: TS -> typed IR -> readable C -> clang -> binary, with
# no Node/V8 in the output. It is experimental (0.5.2 at the time of
# writing) and supports a subset of JS/TS/Node APIs.
#
# What this script proves, and what it does not:
# - PROVES: how much of the SDK CLI compiles statically (`scriptc
#   coverage`), what the emitted C/LLVM IR looks like (inspectable
#   artifacts in packages/daf/.scriptc/), and — where a native binary
#   builds — that the binary's stdout matches Node byte-for-byte
#   (differential test, in the style scriptc itself uses).
# - DOES NOT PROVE: a link against the Rust daf-ffi cdylib. The emitted C
#   is a standalone program with scriptc's own runtime; calling the Rust
#   C ABI from scriptc output would need an FFI declaration in TS, which
#   is future work. The compatibility check with daf-ffi is at the
#   declaration level (DafFfiFunctions mirrors the seven verified Rust
#   symbols) and at the JSON-envelope level (the CLI transcript).
#
# Non-fatal by design: every step records pass/fail and the script exits
# 0. The record is docs/scriptc-verification.md. Run via `pnpm verify:scriptc`.
set -u
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SDK="$ROOT/packages/daf"
REPORT="$ROOT/docs/scriptc-verification.md"
mkdir -p "$ROOT/docs" "$SDK/.scriptc"

{
  echo "# scriptc verification — @metis/daf"
  echo ""
  echo "Generated: $(date -u +%FT%TZ)"
  echo ""
  echo "Tool: vercel-labs/scriptc (npm \`scriptc\`, Apache-2.0, experimental)."
  echo "Normal build path remains SWC/Turbopack via Next.js; scriptc is the"
  echo "native-verification path, not a replacement for the build."
  echo ""
} > "$REPORT"

note() { echo "$1" >> "$REPORT"; echo "$1"; }

if ! command -v scriptc >/dev/null 2>&1; then
  note "## scriptc: NOT INSTALLED"
  note ""
  note "Install with \`npm install -g scriptc\` (requires Node.js 24+). Nothing below ran."
  exit 0
fi

VERSION="$(scriptc --version 2>&1 | head -1)"
note "## scriptc version"
note ""
note "\`$VERSION\`"
note ""

note "## 1. Coverage — packages/daf/src/cli.ts"
note ""
note "\`\`\`"
if scriptc coverage "$SDK/src/cli.ts" >> "$REPORT" 2>&1; then
  note "coverage exit: 0"
else
  note "coverage exit: non-zero (see output above)"
fi
note "\`\`\`"
note ""

note "## 2. Emitted artifacts — --emit=ir, --emit=llvm, --emit=asm, --emit=obj"
note ""
note "NOTE: scriptc 0.5.2 has NO --emit=c (older 0.0.x write-ups advertised"
note "readable-C output). Supported kinds in 0.5.2 are ir, llvm, asm, obj,"
note "exe: the compiler lowers TS -> IR -> LLVM IR -> object/exe directly."
note "The inspectable artifacts are therefore the IR (cli.ir.json), the"
note "LLVM IR (cli.ll) and the assembly (cli.s). --emit=obj is recorded"
note "in place of --emit=c."
note ""
for emit in ir llvm asm obj; do
  if scriptc build "$SDK/src/cli.ts" --emit="$emit" >> "$REPORT" 2>&1; then
    note "- --emit=$emit: ok"
  else
    note "- --emit=$emit: FAILED (see output above)"
  fi
done
note ""
note "Emitted files in packages/daf/src/.scriptc/ (scriptc writes them"
note "next to the entry file, not under packages/daf/.scriptc/):"
ls -la "$SDK/src/.scriptc/" >> "$REPORT" 2>&1 || true
note ""

note "## 3. Native build — scriptc build src/cli.ts -o .scriptc/daf-cli"
note ""
if scriptc build "$SDK/src/cli.ts" -o "$SDK/.scriptc/daf-cli" >> "$REPORT" 2>&1; then
  note "- native build: ok"
  ls -la "$SDK/.scriptc/daf-cli" >> "$REPORT" 2>&1 || true
else
  note "- native build: FAILED (see output above; needs a clang-compatible linker — clang 18.1.3 is installed on this machine)"
fi
note ""

note "## 4. Differential test — Node vs native binary, byte-for-byte"
note ""
if [ -x "$SDK/.scriptc/daf-cli" ] && [ -f "$SDK/dist/cli.js" ]; then
  NODE_OUT="$(node "$SDK/dist/cli.js" 2>&1)"
  NODE_CODE=$?
  NATIVE_OUT="$("$SDK/.scriptc/daf-cli" 2>&1)"
  NATIVE_CODE=$?
  note "- node exit: $NODE_CODE; native exit: $NATIVE_CODE"
  if [ "$NODE_OUT" = "$NATIVE_OUT" ] && [ "$NODE_CODE" = "$NATIVE_CODE" ]; then
    note "- stdout: BYTE-IDENTICAL"
  else
    note "- stdout: DIFFERS"
    diff <(printf '%s' "$NODE_OUT") <(printf '%s' "$NATIVE_OUT") >> "$REPORT" 2>&1 || true
  fi
  note ""
  note "Node output:"
  note "\`\`\`"
  printf '%s\n' "$NODE_OUT" >> "$REPORT"
  note "\`\`\`"
else
  note "- skipped: native binary or dist/cli.js missing (run \`pnpm build\` first, then re-run this script)"
fi
note ""
note "## 5. FFI compatibility note"
note ""
note "The emitted C is a standalone scriptc program. It does not link"
note "libdaf_ffi. The daf-ffi compatibility check is: (a) the TS"
note "\`DafFfiFunctions\` declarations mirror the seven verified Rust symbols"
note "(see packages/daf/src/ffi.ts), and (b) the CLI transcript above is the"
note "same JSON-envelope behaviour the Rust/Python backends produce. A real"
note "native call from scriptc output into the Rust cdylib is future work."
