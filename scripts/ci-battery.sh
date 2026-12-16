#!/usr/bin/env bash
# ─────────────────────────────────────────────────────────────────────────────
# ci-battery.sh — THE one declaration of the theDAF battery.
#
# theDAF's port of the directus-rs gate doctrine via the mitred materialization
# (the mitred port is itself the directus-rs template — see
# scripts/ci-battery.sh there and mitred's PIPELINE_PARITY.md; theDAF lineage:
# ./PIPELINE_PARITY.md). theDAF is a HYBRID repo (python package + rust
# workspace), so the battery is the ci.yml JOB CLOSURE as one ordered list —
# every job's run-commands appear here in [the same order ci.yml declares the
# jobs]. Both hook entry points are projections of this one list:
#
#   pre-push hook  →  scripts/ci-battery.sh full   (the ci.yml job closure)
#   pre-commit     →  scripts/ci-battery.sh fast   (the compilation prefix, per
#                                                    the DAF-G5 recipe: ruff +
#                                                    fmt + clippy + cargo check
#                                                    + pytest collect-only)
#   CI             →  .github/workflows/ci.yml (11 jobs) — each job's
#                  commands are the line-identical projections above; a parity
#                  note in the workflow names this file. CI runs the jobs in
#                  parallel (needs-graph for build), the battery declares the
#                  same work serially fail-fast.
#
# Named, non-silent deltas from CI (recorded here and in PIPELINE_PARITY.md):
#   1. `uv sync --frozen --group dev` runs once up front (CI runs it per job).
#   2. graphify_affected falls back to `--base origin/main` locally (CI passes
#      the PR base sha with the same `|| 'origin/main'` fallback).
#   3. CI's pot-rust job repeats fmt+clippy inside the job; the battery runs
#      them once (steps 2-3 above already ran them).
#
# Fail-fast: the first red step stops the battery with the step's name.
# Tools fail closed, loudly, with the fix — never a silent skip. Usage:
#
#   bash scripts/ci-battery.sh [full|fast]
# ─────────────────────────────────────────────────────────────────────────────
set -u

REPO_ROOT="$(git rev-parse --show-toplevel)" \
    || { echo "battery: not inside a git repository" >&2; exit 1; }
cd "$REPO_ROOT" || { echo "battery: cannot cd to repo root $REPO_ROOT" >&2; exit 1; }

scope="${1:-full}"
case "$scope" in
    full | fast) ;;
    *)
        echo "usage: bash scripts/ci-battery.sh [full|fast]" >&2
        exit 2
        ;;
esac

# ci.yml installs rust tools through taiki-e/install-action and the python
# env through astral-sh/setup-uv; locally they must be on PATH. Fail closed,
# loudly, with the fix — never a silent skip.
for tool in uv cargo cargo-deny cargo-machete cargo-audit; do
    command -v "$tool" > /dev/null || {
        echo "battery: '$tool' not on PATH — install it (cargo install $tool --locked; uv per https://docs.astral.sh/uv/) or run the battery where CI runs it" >&2
        exit 1
    }
done

# Force the CI root-target layout for the battery: CI builds into
# REPO_ROOT/target (no host-wide overrides exist there); this host's global
# ~/.cargo/config.toml points build.target-dir at a shared pool, which breaks
# the parity harness's contract (tests/unit/test_differential_parity.py
# resolves the built binary at REPO_ROOT/target/debug/daf-parity and builds
# it with this same env) and couples the battery to whatever else is writing
# the pool. The battery is the CI posture, locally: root target, sccache
# wrapper unchanged.
export CARGO_TARGET_DIR="$REPO_ROOT/target"

battery_i=0
step() { # step <label> <cmd...>
    local label="$1"
    shift
    battery_i=$((battery_i + 1))
    printf 'battery[%s %d]: %s\n' "$scope" "$battery_i" "$label"
    if ! "$@"; then
        printf 'battery[%s %d]: FAILED — %s\n' "$scope" "$battery_i" "$label" >&2
        exit 1
    fi
}

step "uv sync (python env, frozen --group dev)" uv sync --frozen --group dev

case "$scope" in
    full)
        # The ci.yml job closure in job order: lint → rust-lint → pytest →
        # rust-test → rustdoc → power-of-ten (python, rust) → supply-chain →
        # parity-differential → graphify → build.
        step "ruff (src/ tests/)"              uv run ruff check src/ tests/
        step "mypy --strict (src/)"            uv run mypy src/ --strict
        step "fmt (--check)"                   cargo fmt --check
        step "clippy -D warnings (all-targets, all-features)" \
            cargo clippy --workspace --all-targets --all-features -- -D warnings
        step "pytest (tests/)"                 uv run pytest tests/ -q
        step "rust test (--workspace)"         cargo test --workspace
        step "rustdoc -D warnings (docs.rs posture, all-features)" \
            env RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features
        step "power-of-ten (python)"           uv run python scripts/power_of_ten.py src/
        step "power-of-ten (rust)"             python3 scripts/power_of_ten_rust.py
        step "deny (advisories bans licenses sources)" \
            cargo deny check advisories bans licenses sources
        step "machete (unused declared dependencies)" cargo machete
        step "audit (RustSec)"                 cargo audit
        step "parity: daf-parity build (manifest-path crates/daf-ffi)" \
            cargo build --bin daf-parity --manifest-path crates/daf-ffi/Cargo.toml
        step "parity: differential tests"      uv run pytest tests/unit/test_differential_parity.py -v
        step "graphify report"                 uv run python scripts/graphify_report.py
        step "graphify affected (--base origin/main = CI's fallback)" \
            uv run python scripts/graphify_affected.py --base origin/main
        step "build (dist)"                    uv build
        ;;
    fast)
        # The pre-commit compilation prefix: python lint + rust fmt/clippy +
        # cargo check (the build the rust-test slot runs) + pytest collect-only.
        step "ruff (src/ tests/)"              uv run ruff check src/ tests/
        step "fmt (--check)"                   cargo fmt --check
        step "clippy -D warnings (all-targets, all-features)" \
            cargo clippy --workspace --all-targets --all-features -- -D warnings
        step "compile (check, the full test slot's build)" \
            cargo check --workspace --all-targets
        step "pytest --collect-only (tests/)"  uv run pytest tests/ --collect-only -q
        ;;
esac

printf 'battery[%s]: PASS — all %d steps green (%s scope)\n' "$scope" "$battery_i" "$REPO_ROOT"
