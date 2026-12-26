# scriptc verification — @metis/daf

Generated: 2026-12-11T00:01:48Z

Tool: vercel-labs/scriptc (npm `scriptc`, Apache-2.0, experimental).
Normal build path remains SWC/Turbopack via Next.js; scriptc is the
native-verification path, not a replacement for the build.

## scriptc version

`0.5.2`

## 1. Coverage — packages/daf/src/cli.ts

```
scriptc coverage /home/hatch/workspace/metis/daf-ts/packages/daf/src/cli.ts

  statements analyzed   211
  compile statically    211  (100%)
    in dynamic tier     14  (operate on values typed only at runtime; --explain-dynamic lists them)

  fully static — all analyzed statements compile to native code.

  trusts unverified types   2 checked conversions on 1 claim (compiles; a value that contradicts its claimed type throws a TypeError at the conversion)
      ×2  'record' is untyped; its values are read as MemoryRepository%2757ed3ba870
          at packages/daf/src/memory.ts:271:22, packages/daf/src/memory.ts:163:51
          fix: give 'record' the type its values really have where it is declared, or narrow the value (typeof, in, a schema) before typed code reads it
coverage exit: 0
```

## 2. Emitted artifacts — --emit=ir, --emit=llvm, --emit=asm, --emit=obj

NOTE: scriptc 0.5.2 has NO --emit=c (older 0.0.x write-ups advertised
readable-C output). Supported kinds in 0.5.2 are ir, llvm, asm, obj,
exe: the compiler lowers TS -> IR -> LLVM IR -> object/exe directly.
The inspectable artifacts are therefore the IR (cli.ir.json), the
LLVM IR (cli.ll) and the assembly (cli.s). --emit=obj is recorded
in place of --emit=c.

/home/hatch/workspace/metis/daf-ts/packages/daf/src/.scriptc/cli.ir.json
- --emit=ir: ok
/home/hatch/workspace/metis/daf-ts/packages/daf/src/.scriptc/cli.ll
- --emit=llvm: ok
/home/hatch/workspace/metis/daf-ts/packages/daf/src/.scriptc/cli.s
- --emit=asm: ok
/home/hatch/workspace/metis/daf-ts/packages/daf/src/.scriptc/cli.o
- --emit=obj: ok

Emitted files in packages/daf/src/.scriptc/ (scriptc writes them
next to the entry file, not under packages/daf/.scriptc/):
total 3236
drwxrws--- 1 root nogroup      54 Dec 11 00:03 .
drwxrws--- 1 root nogroup     188 Dec 10 23:57 ..
-rw-rw---- 1 root nogroup  593803 Dec 11 00:02 cli.ir.json
-rw-rw---- 1 root nogroup 1331204 Dec 11 00:02 cli.ll
-rw-rw---- 1 root nogroup  352288 Dec 11 00:03 cli.o
-rw-rw---- 1 root nogroup 1026643 Dec 11 00:02 cli.s

## 3. Native build — scriptc build src/cli.ts -o .scriptc/daf-cli

/home/hatch/workspace/metis/daf-ts/packages/daf/.scriptc/daf-cli
- native build: ok
-rwxrwx--- 1 root nogroup 1008992 Dec 11 00:03 /home/hatch/workspace/metis/daf-ts/packages/daf/.scriptc/daf-cli

## 4. Differential test — Node vs native binary, byte-for-byte

- node exit: 0; native exit: 0
- stdout: BYTE-IDENTICAL

Node output:
```
{"op":"post","success":true,"resourceId":"res_1"}
{"op":"query","success":true,"data":55,"cacheHit":false}
{"op":"query","success":true,"data":55,"cacheHit":true}
```

## 5. FFI compatibility note

The emitted C is a standalone scriptc program. It does not link
libdaf_ffi. The daf-ffi compatibility check is: (a) the TS
`DafFfiFunctions` declarations mirror the seven verified Rust symbols
(see packages/daf/src/ffi.ts), and (b) the CLI transcript above is the
same JSON-envelope behaviour the Rust/Python backends produce. A real
native call from scriptc output into the Rust cdylib is future work.
