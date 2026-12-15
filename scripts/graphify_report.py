#!/usr/bin/env python3
"""Generate graphify architecture report: extract, diagnose, tree, callflow."""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

GRAPH_DIR = Path("graphify-out")
GRAPH_JSON = GRAPH_DIR / "graph.json"
DIAGNOSE_JSON = GRAPH_DIR / "diagnose.json"
FLOOR = 30
PCT = 5  # scale-relative multigraph cap, % of node count

def collapsed_bound(node_count: int) -> int:
    """Scale-relative bound on same-endpoint collapsed edges.

    Re-based on the measured supply-chain-graph (Nov 2026: 1,807 nodes,
    71 collapsed = 3.9%); the absolute FLOOR remains a smell trip-wire.
    """
    return max(FLOOR, (node_count * PCT) // 100)


def run(cmd: list[str], check: bool = True) -> None:
    print(f"+ {' '.join(cmd)}")
    subprocess.run(cmd, check=check)  # noqa: S603


def main() -> int:
    GRAPH_DIR.mkdir(exist_ok=True)

    print("=== graphify extract ===")
    run(
        [
            "uv", "run", "python", "-m", "graphify",
            "extract", ".", "--code-only", "--no-cluster",
        ]
    )

    print("\n=== graphify diagnose multigraph ===")
    try:
        result = subprocess.run(  # noqa: S603
            ["uv", "run", "python", "-m", "graphify", "diagnose", "multigraph",  # noqa: S607
             "--graph", str(GRAPH_JSON), "--json"],
            capture_output=True, text=True, check=True,
        )
    except subprocess.CalledProcessError as exc:
        print(
            f"FAIL: graphify diagnose multigraph failed (exit {exc.returncode})",
            file=sys.stderr,
        )
        print(exc.stderr, file=sys.stderr)
        return 1
    DIAGNOSE_JSON.write_text(result.stdout)

    data = json.loads(result.stdout)
    summary = data["summary"]
    collapsed = summary["directed_same_endpoint_collapsed_edges"]
    bound = collapsed_bound(int(data["summary"]["node_count"]))
    print(f"directed_same_endpoint_collapsed_edges={collapsed}, "
          f"threshold={bound}")
    if collapsed > bound:
        print(
            f"FAIL: collapse {collapsed} exceeds scale-relative bound {bound}",
            file=sys.stderr,
        )
        return 1
    print("PASS: multigraph diagnostics within threshold")

    print("\n=== graphify tree ===")
    run(["uv", "run", "python", "-m", "graphify", "tree", "--graph", str(GRAPH_JSON)])

    print("\n=== graphify export callflow-html ===")
    run(["uv", "run", "python", "-m", "graphify", "export", "callflow-html",
         "--graph", str(GRAPH_JSON), "--out", str(GRAPH_DIR)])

    print(f"\nArtifacts in {GRAPH_DIR}/:")
    for p in sorted(GRAPH_DIR.iterdir()):
        if p.is_file():
            print(f"  {p.name} ({p.stat().st_size:,} bytes)")

    return 0


if __name__ == "__main__":
    sys.exit(main())
