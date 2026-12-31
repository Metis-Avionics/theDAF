#!/usr/bin/env python3
"""
Floci SQS round-trip benchmark — stdlib only (no boto3 / aws CLI required).

Scope label: LOCAL EMULATOR BENCHMARK. Floci on localhost, single host.
This measures the Floci-emulated SQS queue round-trip path on this machine.
It does NOT measure real AWS SQS, and it does NOT measure production anything.

Design (same load profile intended for the theDAF+Apalis native comparison):
  - 1 producer thread and 1 consumer thread run CONCURRENTLY.
  - Producer: SendMessage, one call per message, payload = --payload-bytes,
    body embeds the send timestamp (epoch ns) so the consumer can compute
    true end-to-end queue round-trip latency per message.
  - Consumer: ReceiveMessage batch=10, long-poll WaitTimeSeconds=5,
    "process" = parse body (no artificial work), DeleteMessageBatch.
  - Reports: wall time, overall throughput (msgs/s, first send -> last delete),
    send-API latency percentiles, end-to-end latency percentiles.

SQS access: Query protocol (Action=...&Version=2012-11-05) with SigV4 signing
implemented in stdlib. Floci accepts any non-empty credentials by default
(per its docs); the dummy credentials below are for signing shape only.

Usage:
  python3 bench_sqs.py [--endpoint http://localhost:4566] [--n 2000]
                       [--payload-bytes 256] [--queue floci-bench]
                       [--out ../evidence/floci-kpis.json]
Exit codes: 0 ok, 2 endpoint/queue failure, 3 incomplete (consumer short).
"""
import argparse, hashlib, hmac, json, sys, threading, time, urllib.parse, urllib.request

ACCESS, SECRET, REGION = "test", "test", "us-east-1"
SERVICE = "sqs"

def _sign(key, msg): return hmac.new(key, msg.encode(), hashlib.sha256).digest()
def _sig_key(secret, date, region, service):
    k = _sign(("AWS4" + secret).encode(), date)
    k = _sign(k, region); k = _sign(k, service); return _sign(k, "aws4_request")

def sqs_call(endpoint, params, timeout=30):
    """One signed SQS Query-protocol POST. Returns parsed-ish raw text."""
    body = urllib.parse.urlencode(params).encode()
    now = time.gmtime()
    amzdate = time.strftime("%Y%m%dT%H%M%SZ", now); date = time.strftime("%Y%m%d", now)
    host = urllib.parse.urlparse(endpoint).netloc
    headers = {"content-type": "application/x-www-form-urlencoded", "host": host, "x-amz-date": amzdate}
    canon = "POST\n/\n\n" + "".join(f"{k}:{headers[k]}\n" for k in sorted(headers)) + "\n" + ";".join(sorted(headers)) + "\n" + hashlib.sha256(body).hexdigest()
    scope = f"{date}/{REGION}/{SERVICE}/aws4_request"
    sts = f"AWS4-HMAC-SHA256\n{amzdate}\n{scope}\n{hashlib.sha256(canon.encode()).hexdigest()}"
    sig = hmac.new(_sig_key(SECRET, date, REGION, SERVICE), sts.encode(), hashlib.sha256).hexdigest()
    headers["Authorization"] = f"AWS4-HMAC-SHA256 Credential={ACCESS}/{scope}, SignedHeaders={';'.join(sorted(headers))}, Signature={sig}"
    req = urllib.request.Request(endpoint + "/", data=body, headers=headers, method="POST")
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return r.read().decode()

def extract(text, tag):
    # Tiny XML extractor sufficient for Floci/LocalStack-style Query responses.
    import re
    m = re.search(rf"<{tag}>(.*?)</{tag}>", text, re.S)
    return m.group(1) if m else None

def extract_all(text, tag):
    import re
    return re.findall(rf"<{tag}>(.*?)</{tag}>", text, re.S)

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
    ap.add_argument("--queue", default="floci-bench")
    ap.add_argument("--out", default="")
    a = ap.parse_args()

    try:
        resp = sqs_call(a.endpoint, {"Action": "CreateQueue", "QueueName": a.queue, "Version": "2012-11-05"})
    except Exception as e:
        print(f"FATAL create-queue failed: {e}", file=sys.stderr); return 2
    qurl = extract(resp, "QueueUrl")
    if not qurl:
        print(f"FATAL no QueueUrl in response: {resp[:500]}", file=sys.stderr); return 2
    print(f"queue_url={qurl}")

    send_lat, e2e_lat, state = [], [], {"received": 0, "error": None}
    pad = "x" * max(0, a.payload_bytes - 24)
    t0 = time.time_ns()

    def producer():
        for i in range(a.n):
            body = f"{time.time_ns():020d}:{i:06d}:{pad}"[: a.payload_bytes + 32]
            s = time.perf_counter_ns()
            try:
                sqs_call(a.endpoint, {"Action": "SendMessage", "QueueUrl": qurl,
                                      "MessageBody": body, "Version": "2012-11-05"})
            except Exception as e:
                state["error"] = f"send {i}: {e}"; return
            send_lat.append((time.perf_counter_ns() - s) / 1e6)

    def consumer():
        idle_deadline = time.time() + 120
        while state["received"] < a.n and time.time() < idle_deadline:
            try:
                resp = sqs_call(a.endpoint, {"Action": "ReceiveMessage", "QueueUrl": qurl,
                                             "MaxNumberOfMessages": "10", "WaitTimeSeconds": "5",
                                             "Version": "2012-11-05"}, timeout=15)
            except Exception as e:
                state["error"] = f"receive: {e}"; return
            bodies = extract_all(resp, "Body")
            handles = extract_all(resp, "ReceiptHandle")
            if not bodies: continue
            now_ns = time.time_ns()
            entries = []
            for j, (b, h) in enumerate(zip(bodies, handles)):
                try: sent_ns = int(urllib.parse.unquote(b).split(":")[0])
                except Exception: sent_ns = now_ns
                e2e_lat.append((now_ns - sent_ns) / 1e6)
                entries.append({"Id": f"m{j}", "ReceiptHandle": h})
            params = {"Action": "DeleteMessageBatch", "QueueUrl": qurl, "Version": "2012-11-05"}
            for j, e in enumerate(entries):
                params[f"DeleteMessageBatchRequestEntry.{j+1}.Id"] = e["Id"]
                params[f"DeleteMessageBatchRequestEntry.{j+1}.ReceiptHandle"] = e["ReceiptHandle"]
            try: sqs_call(a.endpoint, params)
            except Exception as e:
                state["error"] = f"delete: {e}"; return
            state["received"] += len(bodies)

    ct = threading.Thread(target=consumer); pt = threading.Thread(target=producer)
    ct.start(); pt.start(); pt.join(); ct.join(timeout=130)
    wall_s = (time.time_ns() - t0) / 1e9

    result = {
        "scope": "Floci local emulator (localhost:4566), single host, SQS Query protocol, stdlib Python client, 1 producer + 1 consumer thread, batch receive/delete = 10",
        "not_scope": "NOT real AWS SQS; NOT production performance; NOT the theDAF+Apalis native side (separate lane)",
        "endpoint": a.endpoint, "queue": a.queue, "n_requested": a.n,
        "n_received": state["received"], "payload_bytes": a.payload_bytes,
        "wall_s": round(wall_s, 3),
        "throughput_msgs_per_s_overall": round(a.n / wall_s, 2) if wall_s else None,
        "send_api_latency": stats(send_lat), "end_to_end_queue_roundtrip_latency": stats(e2e_lat),
        "error": state["error"],
    }
    print(json.dumps(result, indent=2))
    if a.out:
        with open(a.out, "w") as f: json.dump(result, f, indent=2)
    if state["error"]: return 2
    return 0 if state["received"] >= a.n else 3

if __name__ == "__main__":
    sys.exit(main())
