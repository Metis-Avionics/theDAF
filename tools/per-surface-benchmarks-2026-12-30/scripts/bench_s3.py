#!/usr/bin/env python3
"""
Floci S3 segment benchmark — stdlib only. Storage surface, Floci side.

Scope label: LOCAL EMULATOR BENCHMARK. Floci on localhost, single host.
Measures sequential PutObject then sequential GetObject of N objects of
exactly --payload-bytes each, one client, no concurrency. This is the
Floci-side baseline for the storage segment; the theSix side is NOT
run like-for-like in this pack (interface mismatch — see
segments/storage-cache.md). NOT real AWS S3, NOT production.

Usage: python3 bench_s3.py [--endpoint http://localhost:4566] [--n 2000]
                           [--payload-bytes 256] [--bucket seg-bench]
                           [--out ../evidence/floci-s3-kpis.json]
Exit codes: 0 ok, 2 endpoint/bucket failure.
"""
import argparse, hashlib, hmac, json, sys, time, urllib.request, urllib.error

ACCESS, SECRET, REGION = "test", "test", "us-east-1"
SERVICE = "s3"

def _sign(key, msg): return hmac.new(key, msg.encode(), hashlib.sha256).digest()
def _sig_key(secret, date, region, service):
    k = _sign(("AWS4" + secret).encode(), date)
    k = _sign(k, region); k = _sign(k, service); return _sign(k, "aws4_request")

def s3_req(endpoint, method, path, body=b"", timeout=30):
    now = time.gmtime()
    amzdate = time.strftime("%Y%m%dT%H%M%SZ", now); date = time.strftime("%Y%m%d", now)
    host = urllib.parse.urlparse(endpoint).netloc if False else endpoint.split("://", 1)[1]
    payload_hash = hashlib.sha256(body).hexdigest()
    headers = {"host": host, "x-amz-date": amzdate, "x-amz-content-sha256": payload_hash}
    canon_headers = "".join(f"{k}:{headers[k]}\n" for k in sorted(headers))
    canon = f"{method}\n{path}\n\n{canon_headers}\n{';'.join(sorted(headers))}\n{payload_hash}"
    scope = f"{date}/{REGION}/{SERVICE}/aws4_request"
    sts = f"AWS4-HMAC-SHA256\n{amzdate}\n{scope}\n{hashlib.sha256(canon.encode()).hexdigest()}"
    sig = hmac.new(_sig_key(SECRET, date, REGION, SERVICE), sts.encode(), hashlib.sha256).hexdigest()
    headers["Authorization"] = f"AWS4-HMAC-SHA256 Credential={ACCESS}/{scope}, SignedHeaders={';'.join(sorted(headers))}, Signature={sig}"
    req = urllib.request.Request(endpoint + path, data=body if method in ("PUT", "POST") else None,
                                 headers=headers, method=method)
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return r.status, r.read()

def pct(sorted_vals, p):
    if not sorted_vals: return None
    i = min(len(sorted_vals) - 1, int(round((p / 100.0) * (len(sorted_vals) - 1))))
    return sorted_vals[i]

def stats(vals_ms):
    s = sorted(vals_ms)
    return {"count": len(s), "min_ms": round(s[0], 3) if s else None,
            "p50_ms": round(pct(s, 50), 3) if s else None, "p95_ms": round(pct(s, 95), 3) if s else None,
            "p99_ms": round(pct(s, 99), 3) if s else None, "max_ms": round(s[-1], 3) if s else None,
            "mean_ms": round(sum(s) / len(s), 3) if s else None}

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--endpoint", default="http://localhost:4566")
    ap.add_argument("--n", type=int, default=2000)
    ap.add_argument("--payload-bytes", type=int, default=256)
    ap.add_argument("--bucket", default="seg-bench")
    ap.add_argument("--out", default="")
    a = ap.parse_args()

    try:
        s3_req(a.endpoint, "PUT", f"/{a.bucket}")
    except Exception as e:
        print(f"FATAL create-bucket failed: {e}", file=sys.stderr); return 2

    body = bytes((i % 251) for i in range(a.payload_bytes))
    put_lat, get_lat = [], []
    t0 = time.time()
    for i in range(a.n):
        s = time.perf_counter_ns()
        try:
            s3_req(a.endpoint, "PUT", f"/{a.bucket}/obj-{i:06d}", body)
        except Exception as e:
            print(f"FATAL put {i}: {e}", file=sys.stderr); return 2
        put_lat.append((time.perf_counter_ns() - s) / 1e6)
    for i in range(a.n):
        s = time.perf_counter_ns()
        try:
            _, data = s3_req(a.endpoint, "GET", f"/{a.bucket}/obj-{i:06d}")
            assert data == body, f"payload mismatch at {i}"
        except Exception as e:
            print(f"FATAL get {i}: {e}", file=sys.stderr); return 2
        get_lat.append((time.perf_counter_ns() - s) / 1e6)
    wall = time.time() - t0

    result = {
        "scope": "Floci local emulator (localhost:4566), single host, S3 REST XML path-style, stdlib Python client, sequential single client, put-all-then-get-all",
        "not_scope": "NOT real AWS S3; NOT production performance; NO theSix counterpart run (interface mismatch, see segments/storage-cache.md)",
        "side": "floci-s3",
        "endpoint": a.endpoint, "bucket": a.bucket, "n_objects": a.n,
        "payload_bytes": a.payload_bytes, "wall_s": round(wall, 3),
        "put_latency": stats(put_lat), "get_latency": stats(get_lat),
        "error": None,
    }
    print(json.dumps(result, indent=2))
    if a.out:
        with open(a.out, "w") as f: json.dump(result, f, indent=2)
    return 0

if __name__ == "__main__":
    sys.exit(main())
