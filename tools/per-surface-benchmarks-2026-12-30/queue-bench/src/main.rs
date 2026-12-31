//! Apalis queue round-trip benchmark — the theDAF side of the QUEUE
//! surface segment (per-surface benchmarks, 2026-12-30).
//!
//! Load profile is IDENTICAL to `scripts/bench_sqs.py` (Floci-SQS side):
//!   - N messages (default 2000), one producer, sequential sends.
//!   - Body construction byte-identical to the Python harness:
//!     `format!("{:020}:{:06}:{}", send_ts_ns, seq, "x" * (256-24))`
//!     (260 bytes on the wire; the Python harness's `--payload-bytes 256`
//!     parameter produces the same 260-byte body — recorded in the
//!     segment doc, not hidden).
//!   - Consumer: parse body only (no artificial work), completion of the
//!     handler is the delete-equivalent (job leaves the queue).
//!   - Metrics: wall time, overall throughput, per-message send
//!     (enqueue) latency, per-message end-to-end round-trip latency
//!     (embedded send timestamp -> handler completion).
//!
//! Differences from the SQS side, named rather than hidden:
//!   - Transport: in-process backend push (no HTTP, no SigV4). The SQS
//!     numbers include HTTP + signing in an interpreted client; these do
//!     not. This segment therefore compares queue-path overhead shape,
//!     and the transport delta is part of the result, not noise.
//!   - Backend durability: VecDequeBackend is in-memory. Floci-SQS is
//!     an emulated persistent service. Durability is a semantic
//!     mismatch of this segment (see segments/queue.md); the
//!     Postgres-backed Apalis lane was proven separately on 2026-12-25
//!     and is not re-measured here.
//!   - No admission bound / no shedding in this bench: SQS intake is
//!     effectively unbounded, so like-for-like means the Apalis side
//!     also accepts everything offered. Backpressure behaviour is a
//!     substrate property measured in the parent pack, not this segment.

use apalis::prelude::*;
use apalis_core::backend::dequeue::VecDequeBackend;
use serde::Serialize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct BenchState {
    e2e_ms: Mutex<Vec<f64>>,
    completed: AtomicU64,
}

async fn handle(body: String, data: Data<Arc<BenchState>>) -> Result<(), BoxDynError> {
    let now_ns = time_ns();
    let sent_ns: i128 = body
        .split(':')
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(now_ns);
    let e2e = (now_ns - sent_ns) as f64 / 1e6;
    data.e2e_ms.lock().expect("e2e mutex").push(e2e);
    data.completed.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

fn time_ns() -> i128 {
    // Epoch nanoseconds, matching Python's time.time_ns().
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as i128)
        .unwrap_or(0)
}

#[derive(Serialize)]
struct Stats {
    count: usize,
    min_ms: Option<f64>,
    p50_ms: Option<f64>,
    p95_ms: Option<f64>,
    p99_ms: Option<f64>,
    max_ms: Option<f64>,
    mean_ms: Option<f64>,
}

fn pct(sorted: &[f64], p: f64) -> f64 {
    // Same percentile rule as bench_sqs.py: round(p/100 * (len-1)).
    let i = ((p / 100.0) * (sorted.len() as f64 - 1.0)).round() as usize;
    sorted[i.min(sorted.len() - 1)]
}

fn stats(mut vals: Vec<f64>) -> Stats {
    vals.sort_by(|a, b| a.partial_cmp(b).expect("no NaN latencies"));
    let n = vals.len();
    let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
    Stats {
        count: n,
        min_ms: vals.first().map(|&v| r3(v)),
        p50_ms: if n > 0 { Some(r3(pct(&vals, 50.0))) } else { None },
        p95_ms: if n > 0 { Some(r3(pct(&vals, 95.0))) } else { None },
        p99_ms: if n > 0 { Some(r3(pct(&vals, 99.0))) } else { None },
        max_ms: vals.last().map(|&v| r3(v)),
        mean_ms: if n > 0 {
            Some(r3(vals.iter().sum::<f64>() / n as f64))
        } else {
            None
        },
    }
}

#[derive(Serialize)]
struct Report {
    scope: &'static str,
    not_scope: &'static str,
    side: &'static str,
    n_requested: usize,
    n_received: u64,
    payload_param_bytes: usize,
    body_bytes_on_wire: usize,
    wall_s: f64,
    throughput_msgs_per_s_overall: f64,
    send_api_latency: Stats,
    end_to_end_queue_roundtrip_latency: Stats,
    error: Option<String>,
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut n: usize = 2000;
    let mut out = String::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--n" => {
                n = args[i + 1].parse().expect("--n value");
                i += 2;
            }
            "--out" => {
                out = args[i + 1].clone();
                i += 2;
            }
            other => {
                eprintln!("unknown arg {other}");
                std::process::exit(2);
            }
        }
    }

    let state = Arc::new(BenchState::default());
    let storage = VecDequeBackend::<String>::new();
    let mut sink = storage.clone();
    let worker_state = Arc::clone(&state);
    let worker = tokio::spawn(async move {
        WorkerBuilder::new("queue-bench-worker")
            .backend(storage)
            .concurrency(1)
            .data(worker_state)
            .build(handle)
            .run()
            .await
    });

    // Producer: sequential sends, byte-identical body construction.
    let pad = "x".repeat(256usize.saturating_sub(24));
    let mut send_ms: Vec<f64> = Vec::with_capacity(n);
    let mut body_len = 0usize;
    let t0 = Instant::now();
    for seq in 0..n {
        let body = format!("{:020}:{:06}:{}", time_ns(), seq, pad);
        body_len = body.len();
        let s = Instant::now();
        if let Err(e) = sink.push(body).await {
            eprintln!("FATAL push {seq}: {e}");
            std::process::exit(2);
        }
        send_ms.push(s.elapsed().as_secs_f64() * 1000.0);
    }

    // Drain: wait for all completions (idle deadline like the SQS side).
    let deadline = Instant::now() + Duration::from_secs(120);
    while state.completed.load(Ordering::Relaxed) < n as u64 {
        if Instant::now() > deadline {
            eprintln!("FATAL consumer short: {}", state.completed.load(Ordering::Relaxed));
            std::process::exit(3);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let wall_s = t0.elapsed().as_secs_f64();
    worker.abort();

    let e2e = state.e2e_ms.lock().expect("e2e mutex").clone();
    let report = Report {
        scope: "Apalis 1.5.0 VecDequeBackend (in-memory), single host, native Rust client, 1 producer (sequential push) + 1-concurrency worker, handler = parse-only, completion = delete-equivalent",
        not_scope: "NOT the Postgres-backed Apalis lane (durability not measured here); NOT production performance; NOT comparable to the parent pack's burst/admission ramp (different profile by design)",
        side: "thedaf-apalis",
        n_requested: n,
        n_received: state.completed.load(Ordering::Relaxed),
        payload_param_bytes: 256,
        body_bytes_on_wire: body_len,
        wall_s: (wall_s * 1000.0).round() / 1000.0,
        throughput_msgs_per_s_overall: ((n as f64 / wall_s) * 100.0).round() / 100.0,
        send_api_latency: stats(send_ms),
        end_to_end_queue_roundtrip_latency: stats(e2e),
        error: None,
    };
    let json = serde_json::to_string_pretty(&report).expect("serialize report");
    println!("{json}");
    if !out.is_empty() {
        std::fs::write(&out, format!("{json}\n")).expect("write out file");
    }
}
