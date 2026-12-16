#!/usr/bin/env bash
# ─────────────────────────────────────────────────────────────────────────────
# run_sqlmap.sh — the sqlmap driver for theDAF's findings-v1 lane, shared by
# CI (.github/workflows/security.yml SQLMAP job) and the local proofs, so
# neither can drift.
#
# ADAPTATION CREDIT: the driver shape (single whole-run budget re-exec,
# multi-target GET pass, per-URL POST probes, loud skips) is the
# directus-rs pattern of record (scripts/security/run_sqlmap.sh,
# byte-faithfully ridden by the mitred-serve wave). This copy is ADAPTED,
# not byte-faithful, for theDAF's honest differences:
#   * the target is the daf-httptest TLS edge (https, self-signed dev cert of
#     record) — sqlmap drives with --force-ssl (server cert verification off
#     by sqlmap default; the dev cert is the recorded throwaway);
#   * there is NO bearer token on the edge door (it is unauthenticated by
#     design; the mTLS fabric door is not a scanner target);
#   * sqlmap executes through the uv-vendored environment (sqlmap ships ZERO
#     third-party Python deps — verified; the venv is a uv venv, no pip);
#   * the target holds NO database: probes and their typed refusals are the
#     honest evidence (findings emission produces the empty row set with the
#     honest scan_meta note — the mitred-serve posture, verbatim).
#
# TARGET CONTRACT (loud, by construction): the target is ALWAYS the
# daf-httptest scan target booted by `cargo run --bin daf-httptest-scan-target`
# — a throwaway, per-boot, loopback-only surface on its reserved address of
# record (https://127.0.0.1:8059), with the persist dir removed when the
# boot window ends. Nothing shared is ever in scope.
#
# usage:
#   run_sqlmap.sh <base-url> <urls-file> <posts-tsv> <output-dir> <log-file>
#                 <python-bin> <sqlmap-py> [budget-secs]
#   <python-bin>  the uv-venv python that runs sqlmap (sqlmap ships no deps)
#   <sqlmap-py>   the cloned pin's sqlmap/sqlmap.py entrypoint
# ─────────────────────────────────────────────────────────────────────────────
set -uo pipefail

deny_usage() {
    echo "run_sqlmap.sh: usage: run_sqlmap.sh <base-url> <urls-file> <posts-tsv> <output-dir> <log-file> <python-bin> <sqlmap-py> [budget-secs]" >&2
    exit 2
}
[ $# -ge 7 ] || deny_usage

base_url="$1"; urls_file="$2"; posts_tsv="$3"; out_dir="$4"; log_file="$5"
python_bin="$6"; sqlmap_py="$7"; budget="${8:-600}"

for req in "$urls_file" "$posts_tsv" "$python_bin" "$sqlmap_py"; do
    [ -e "$req" ] || { echo "run_sqlmap.sh: missing $req (did the targets step run? is the uv venv warm?)" >&2; exit 2; }
done

"$python_bin" -c 'import sys; print(sqlmap_banner)' 1>/dev/null 2>&1 || :
"$python_bin" "$sqlmap_py" --version > /dev/null 2>&1 || {
    echo "run_sqlmap.sh: SKIPPED — sqlmap did not answer --version through the uv venv (loud skip, no fake success)" >&2
    exit 2
}
command -v timeout >/dev/null 2>&1 || {
    echo "run_sqlmap.sh: SKIPPED — GNU timeout is not available for the hard budget" >&2
    exit 2
}

# Single-budget re-exec: everything below runs under `timeout` exactly once.
if [ "${_RUN_SQLMAP_BUDGETED:-}" != "1" ]; then
    exec timeout "$budget" env _RUN_SQLMAP_BUDGETED=1 RUN_SQLMAP_BUDGET="$budget" "$0" \
        "$base_url" "$urls_file" "$posts_tsv" "$out_dir" "$log_file" "$python_bin" "$sqlmap_py"
fi

mkdir -p "$out_dir"
log="$log_file"
echo "== daf-httptest sqlmap run — $base_url (throwaway TLS edge, no database behind the parameter), whole-run budget ${RUN_SQLMAP_BUDGET}s ==" >> "$log"
rc=0

# One multi-target pass over the of-record GET surfaces (the parameterized
# scanner route, the façade query route over the boot fixture, healthz
# control). --force-ssl is the recorded TLS posture; --flush-session keeps
# every boot honest (no session replay across boots).
"$python_bin" "$sqlmap_py" \
    --batch --level=2 --risk=2 --timeout=15 --threads=4 \
    --force-ssl --flush-session \
    --output-dir="$out_dir" -m "$urls_file" \
    2>&1 | tee -a "$log" || rc=$?

# POST probes one at a time (the façade's recorded post route, throwaway).
while IFS=$'\t' read -r ident url body; do
    [ -n "$ident" ] || continue
    echo "== sqlmap POST probe: $ident $url ==" | tee -a "$log"
    "$python_bin" "$sqlmap_py" \
        --batch --level=2 --risk=2 --timeout=15 --threads=2 \
        --force-ssl --flush-session \
        --output-dir="$out_dir" -u "$url" --data="$body" \
        2>&1 | tee -a "$log" || rc=$?
done < "$posts_tsv"

if [ "$rc" -ne 0 ]; then
    echo "run_sqlmap.sh: sqlmap exited nonzero (rc=$rc) — INVESTIGATE: budget kill or flagged findings; log: $log" >&2
else
    echo "run_sqlmap.sh: sqlmap pass complete (clean exit — the honest no-injection record rides the findings emission)" >> "$log"
fi
exit "$rc"
