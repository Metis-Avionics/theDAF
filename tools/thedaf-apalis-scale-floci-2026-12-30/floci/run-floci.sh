#!/usr/bin/env bash
# Stand up Floci with podman and run the SQS round-trip benchmark.
# Scope: local emulator benchmark on this host only. See ../FLOCI.md.
set -u
cd "$(dirname "$0")"
PACK="$(cd .. && pwd)"
mkdir -p "$PACK/evidence"

# NOTE: short name "floci/floci" fails on hosts with no unqualified-search
# registries configured (observed in the Muse sandbox 2026-12-30:
# 'short-name "floci/floci:latest" did not resolve to an alias'). Use the
# fully-qualified name.
IMAGE="docker.io/floci/floci:latest"
NAME="floci-bench"

{
  echo "=== $(date -Is) host=$(hostname) ==="
  podman --version
  echo "--- pull $IMAGE ---"
  podman pull "$IMAGE" || { echo "PULL FAILED"; exit 1; }
  podman rm -f "$NAME" >/dev/null 2>&1
  echo "--- run ---"
  # No docker/podman socket mount: SQS is an in-process emulated service and
  # does not need real-container backing. Add
  #   -v /run/podman/podman.sock:/var/run/docker.sock
  # only for Lambda/RDS/ECS-class services.
  podman run -d --name "$NAME" -p 4566:4566 "$IMAGE" || { echo "RUN FAILED"; exit 1; }
  echo "--- wait for health (GET /_floci/health, fallback /) ---"
  ok=""
  for i in $(seq 1 60); do
    for path in /_floci/health /health /; do
      code=$(curl -s -o /dev/null -w '%{http_code}' "http://localhost:4566$path" || true)
      if [ "$code" != "000" ]; then echo "probe $path -> $code (try $i)"; ok=1; break 2; fi
    done
    sleep 2
  done
  [ -n "$ok" ] || { echo "FLOCI NEVER ANSWERED ON 4566"; podman logs "$NAME" | tail -50; exit 1; }
  podman logs "$NAME" | tail -20
  # FALLBACK (used for the real 2026-12-30 sandbox run — see evidence/floci-run.txt):
  # if `podman run` is blocked (no /dev/fuse, no netavark, crun keyring denied) but
  # `podman pull` works, pull with a vfs root on a large filesystem, then run the
  # image's native binary directly from the top unpacked layer:
  #   podman --root /var/tmp/floci-storage --runroot /var/tmp/floci-runroot \
  #          --storage-driver vfs pull docker.io/floci/floci:latest
  #   cd /var/tmp/floci-storage/vfs/dir/<top-layer>/app
  #   LD_LIBRARY_PATH=$PWD ./application -Dquarkus.http.host=0.0.0.0 \
  #          -Dfloci.security.allow-unsafe-network-exposure=true &
  # That is the same Floci binary the container would run; it is NOT container-isolated,
  # and Docker-backed services (Lambda/RDS/...) stay unavailable. Label results accordingly.
  echo "--- benchmark: N=2000, payload=256B ---"
  python3 bench_sqs.py --endpoint http://localhost:4566 --n 2000 --payload-bytes 256 \
      --out "$PACK/evidence/floci-kpis.json"
  echo "BENCH_EXIT=$?"
  echo "--- teardown ---"
  podman rm -f "$NAME"
} 2>&1 | tee "$PACK/evidence/floci-run.txt"
