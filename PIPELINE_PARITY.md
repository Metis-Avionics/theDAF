# PIPELINE_PARITY — theDAF's CI vs hooks vs `scripts/ci-battery.sh`

Recorded by the cross-repo enforcement closeout wave (2026-12-16; closes
matrix rows **DAF-G1 + DAF-G5** — metis-program/evidence/cross-repo-gates).
Doctrine: the pipelines and hooks must be **the same**, with deferred deltas
**named** rather than silent. theDAF's materialization is
**`scripts/ci-battery.sh`** (mitred's pattern, from the directus-rs gate
doctrine): the battery declared once; the hooks (`fast`, `full`) and ci.yml
are projections of it. Template lineage: directus-rs
`.githooks/{pre-commit,commit-msg,pre-push}` → mitred's `ci-battery.sh` +
lib → theDAF.

## 1. The hook trio (fresh in this repo as of this wave)

| lane | script | what runs |
|---|---|---|
| **pre-commit — fast lane** | `scripts/ci-battery.sh fast` | ruff (src/ tests/) → cargo fmt --check → clippy -D (all-targets, all-features) → `cargo check --workspace --all-targets` (the test slot's build) → `pytest --collect-only -q` |
| **pre-commit — tetanus quick-greps** | `.githooks/lib/tetanus_quick_greps.sh` | rules 7/1 on staged ADDED lines (mitred's lib, byte-identical — theDAF and mitred share the `crates/` and `crates/*ffi*` matcher scopes; daf-ffi is the ffi boundary) |
| **pre-commit — YAML parse gate** | inline | staged `.github/workflows/*.yml` must `yaml.safe_load` (GitHub "workflow file issue" class; loud PyYAML-missing failure) |
| **commit-msg — authorship gate** | `.githooks/commit-msg` | the authorship triad (normalized-key `Co-Authored-By` ban, generated-with/by ban, robot marker U+1F916), values redacted |
| **pre-push — full gate** | `scripts/ci-battery.sh full` | the ci.yml job closure, serially fail-fast (below) |
| **hook wiring** | `git config core.hooksPath .githooks` | per clone — git config is not tracked; this line is the bootstrap of record (do it once per checkout) |

## 2. The battery (full scope) ≡ the ci.yml job closure

ci.yml declares 11 jobs; the battery runs the same commands in job order
(one ordered fail-fast list, `uv sync` once up front):

1. `uv sync --frozen --group dev` (CI runs per job; battery once — named delta 1)
2. ruff check src/ tests/ · mypy src/ --strict (job `lint`)
3. cargo fmt --check · clippy --workspace --all-targets --all-features -D warnings (job `rust-lint`)
4. pytest tests/ -q (job `pytest`)
5. cargo test --workspace (job `rust-test`)
6. rustdoc -D warnings, all-features (job `rustdoc`)
7. power_of_ten.py src/ (job `power-of-ten`) · power_of_ten_rust.py (job `power-of-ten-rust` — whose fmt+clippy prefix the battery already ran; delta 3)
8. deny (advisories bans licenses sources) · machete · audit (job `supply-chain`)
9. daf-parity build (manifest-path crates/daf-ffi) + test_differential_parity.py (job `parity-differential`)
10. graphify report + affected (job `graphify`; battery uses CI's own fallback `origin/main` — delta 2)
11. uv build (job `build`)

Structural difference, named: **CI runs the jobs in parallel with a
needs-graph (build gated on all eight); the battery is the same work
serialized fail-fast.** One gate, two schedules. CI adds environment
provisioning (toolchain/action installs) that has no local-hook counterpart
by design.

## 3. Named-declared pending deltas (silent no)

1. **`--locked` discipline**: theDAF's ci.yml cargo steps run without
   `--locked` (no lock-discipline slots, unlike mitred); the battery mirrors
   the line-identical commands. If ci.yml adopts `--locked`, adopt it here in
   the same commit.
2. **advisory disposition policy**: DAF13's four-field deny.toml waiver is
   CI-enforced (`cargo deny check ...` step); no separate hook leg exists.
3. **DAF-G2's `[verification.attribution]` block + history-wide CI leg**: a
   later named wave (this wave ports the trio only; the commit-msg hook is
   the commit-time enforcement already).
4. **theDAF mirror sync** (`/home/mint/Downloads/theDAF`, the published-state
   mirror): not this wave's tree; its hooks/battery sync is the mirror lane's
   commit after this lands.
