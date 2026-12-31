# daf-httptest — the findings-v1 emission lane's test harness

The security-matrix's largest L-effort gap for theDAF: **theDAF publishes zero
findings**. This crate closes the gap in three parts, WITHOUT touching
`daf-http` / `daf-crypto` / `daf-agents` sources (the POT-RATCHET lane owns
those; the scanner seam lives here — a missing public export from the edge
would be recorded as an escalation, never patched here by editing the edge).

1. **The seam** — `daf_httptest::boot` boots the daf-http TLS edge in-process
   per the edge's own model: TLS 1.3-only, hybrid `X25519MLKEM768` KX first,
   classical ECDSA P-256 dev cert slot (self-provisioned per boot — the
   recorded future recipe's dev cert-generating step), HSTS, ALPN
   placeholder. Two doors on the reserved loopback addresses of record:

   | door | address | TLS profile | scanned? |
   |---|---|---|---|
   | edge | `https://127.0.0.1:8059` | `EdgeTlsProfile` (hybrid PQ, ECDSA slot, no client auth) | YES — ZAP + sqlmap target |
   | fabric | `https://127.0.0.1:8069` | `InternalMtlsProfile` (ML-DSA-65, client certs REQUIRED) | NO — honest exclusion: browser-based scanners cannot negotiate ML-DSA client certs; the client-cert posture is proven by the crate battery, not by ZAP |

   Served routes (edge door): `/healthz` (deterministic, clock-free), the
   façade's recorded routes `GET /query/{resource_id}` · `POST /data` ·
   `PUT|DELETE /data/{resource_id}` (over the real `daf-application`
   `DataAccess` façade on a `MemoryRepository` + native cache, one scan
   fixture seeded per boot), and the ONE parameterized scanner route
   `GET /scan-probe?name=…`, grammar `[a-z0-9-]{1,32}` — a typed-grammar
   refusal boundary with NO database behind it (probes and their typed 400
   refusals are the honest sqlmap evidence, exactly the mitred-serve
   posture; `fnv1a-32 mod 101` render, two-boot byte-identical).

2. **The emission** — the crate parses raw scan/tool outputs into
   `mitred.findings/v1` rows: ZAP report JSON, Nuclei JSONL, sqlmap batch
   logs (normalizers in `src/findings.rs`, mapping rules mirrored verbatim
   from the schema's own `x-mitred-mapping`), plus the deterministic
   aggregate in the schema's `[nuclei, zap, sqlmap]` order with LOUD
   missing-tool rows. The schema contract is the committed BYTE-FAITHFUL
   copy `​.scanning/findings-schema.json`, copied from mitred's fixtures
   (`/home/mint/Downloads/mitred/.scanning/findings-schema.json`, sha256
   `2984ad563219077abd40adadb85705ffb0f0248e15f1e2630bc37a556f4ad606` —
   identical to the directus-rs producer copy; cited also in
   [`crate::FINDINGS_SCHEMA_PROVENANCE`]).

3. **The bins** (the workflow's interface, no Python in theDAF's lane):
   - `daf-httptest-scan-target` — the bounded boot (state + endpoints
     manifest + edge cert PEM written to `target/daf-httptest/`, all removed
     on exit: throwaway dev material per boot).
   - `daf-httptest-emit` — one tool artifact → findings JSON
     (`--fail-on <severity>` exit-2 gate, `--schema` self-check exit-3 gate).
   - `daf-httptest-validate` — the ingest-verify of record: files →
     schema check against the byte-faithful copy.
   - `daf-httptest-aggregate` — merge + missing rows + summary table.
   - `daf-httptest-baseline-diff` — the strict weekly gate vs the committed
     baseline (`.zap/baseline-full.json`, itself a findings/v1 file starting
     EMPTY by design, extended only by reviewed triage PRs).
   - `daf-httptest-sqlmap-targets` — derives the sqlmap target files from
     the boot state (parameterized surfaces only; refuses a base URL that
     does not match the booted origin).

## Power-of-Ten posture

`src/**` carries zero `unwrap` and zero `expect` (typed refusals everywhere —
`HttptestError`), no `unsafe`, no unbounded loops (accept loops are
deadline-checked via `select` on sleep), functions held small, no
`macro_rules!`. The only clock reads are boot-state metadata and
`generated_at` emission envelopes; rendered route bodies are clock-free
constants or pure functions of their input.

## Ingest-verify (what runs where, honestly)

- IN theDAF CI: the byte-faithful schema copy + `daf-httptest-validate`
  (this crate's schema walker). That is the ingest-verify of record for
  this lane.
- NOT in theDAF CI: mitred's own CLI (`mitred ingest-findings`) — a
  cross-repo toolchain dependency the findings job must not pay. The
  cross-repo CLI pass over these ledgers is the renderer's NEXT RIDE (ride
  note recorded in the PR; the ledger + schema are stable join points, and
  mitred's fixture README names the byte-faithful copies the bridge).

## Live defect caught by the boot battery (Escalation-F4)

The harness's first wire boot PROVED that daf-http's recorded
path-parameterized routes never match at serve time on the pinned stack:
`matchit 0.7.3` (the matcher axum 0.7.9 pulls) recognizes ONLY `:`/`*`
wildcards (matchit-0.7.3 `src/tree.rs:653-654`), while daf-http registers
`/query/{resource_id}` / `/data/{resource_id}` with the matchit-0.8 brace
syntax — so those routes register as LITERALS and every recorded
GET/PUT/DELETE shape falls to axum's empty-body 404 fallback. Only the
`POST /data` literal route serves. The façade's own logic is intact
in-process (the harness battery proves post+query works through the real
`DataAccess`). The fix belongs to daf-http's SOURCE (`:param` on the 0.7
pin, or the axum 0.8 bump) — outside this lane's collision guard — so the
harness (a) pins the live behavior with
`escalation_f4_the_recorded_param_shapes_fall_to_the_fallback`, and (b)
marks the two shape routes in the boot-state endpoints manifest with
`recorded_defect: escalation-F4`. The sqlmap lane still probes the recorded
shape (its refusals are honest evidence either way).

## The scanner-compat ALPN posture (Escalation-F5)

Observed live: the edge profile's `ALPN_PLACEHOLDER` (`daf-http/1`) rejects
every ALPN-advertising client with `no_application_protocol` (first curl
attempt of the boot proof). The scan boot therefore serves the SAME profile
with an EMPTY ALPN (`SURVEY_DOOR_ALPN`, state.json `alpn: []` +
`alpn_note`) while the crate battery still proves the placeholder shape
negotiates end-to-end with non-advertising clients. Choosing per-protocol
ALPN naming for the edge is a daf-http-side decision — recorded, not fixed
here.

## Escalations recorded (ride notes for the PR)

- `Escalation-F1`: the sqlmap lane's tool bootstrap rides the uv-venv
  recipe with the pinned git tag `1.10.12`
  (`0e3c13741aecc42dce4536d8a11d832c074d0fb5` asserted at bootstrap); the
  pinned version row lives in the workflow header, not in this crate.
- `Escalation-F2`: nuclei is deliberately OUT of the findings-v1 workflow's
  scan set for v1 (ZAP passive/full + sqlmap cover the seam's two lanes);
  the FINDINGS job carries the honest missing-tool row for it either way.
- `Escalation-F3`: cross-repo mitred-CLI verification deferred (above).

## Local proofs (no CI needed)

```sh
cargo test -p daf-httptest                       # the boot + emission battery
cargo run --bin daf-httptest-scan-target -- --secs 30   # the boot proof, curls at 127.0.0.1:8059
target/release/daf-httptest-validate \
  --schema crates/daf-httptest/.scanning/findings-schema.json <findings file>
```
