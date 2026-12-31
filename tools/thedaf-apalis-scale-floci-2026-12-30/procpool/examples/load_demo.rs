//! Small load demo through the process pool (Lane D, prototype scope).
//! Prints scope-labelled numbers consumed by PROCPOOL.md:
//!   * throughput / mean latency for echo jobs at the process cap;
//!   * crash-recovery time: submit `panic`, then time until the next
//!     job completes on the replacement worker.
//!
//! Run: cargo run --release --example load_demo

use procpool::{Admission, Job, JobOutcome, PoolConfig, ProcPool};
use serde_json::json;
use std::time::{Duration, Instant};

fn main() {
    let workers = 4usize;
    let n_jobs = 200usize;
    let cfg = PoolConfig {
        workers,
        per_tenant_quota: 10_000,
        max_inflight: 10_000,
        job_timeout: Duration::from_secs(30),
        acquire_timeout: Duration::from_secs(30),
        max_restarts_per_slot: 16,
        mem_cap_bytes: None,
        // The worker binary sits two levels up from
        // target/<profile>/examples/<this exe>.
        worker_exe: Some(
            std::env::current_exe()
                .unwrap()
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("procpool"),
        ),
    };
    let pool = ProcPool::start(cfg).expect("pool start");
    let adm = Admission::new("demo-secret");

    // --- throughput / latency at cap ---------------------------------
    let start = Instant::now();
    let mut handles = Vec::new();
    let mut submit_times = Vec::new();
    for i in 0..n_jobs {
        let t = Instant::now();
        handles.push(
            pool.submit(
                adm.admit("demo", &format!("job-{i}")),
                Job::new("echo", json!({"n": i})),
            )
            .expect("submit"),
        );
        submit_times.push(t);
    }
    let mut latencies: Vec<Duration> = Vec::new();
    for (i, h) in handles.into_iter().enumerate() {
        let out = h.wait();
        assert!(matches!(out, JobOutcome::Completed(_)), "job {i}: {out:?}");
        latencies.push(submit_times[i].elapsed());
    }
    let wall = start.elapsed();
    latencies.sort();
    let p50 = latencies[latencies.len() / 2];
    let p95 = latencies[(latencies.len() * 95) / 100];
    println!(
        "echo_load: jobs={n_jobs} workers={workers} wall_ms={} throughput_jobs_per_s={:.1} \
         latency_submit_to_complete_ms p50={} p95={} max_concurrent_observed={}",
        wall.as_millis(),
        n_jobs as f64 / wall.as_secs_f64(),
        p50.as_millis(),
        p95.as_millis(),
        pool.max_concurrent_observed(),
    );

    // --- crash recovery ----------------------------------------------
    let t0 = Instant::now();
    let out = pool
        .submit(adm.admit("demo", "boom"), Job::new("panic", json!(null)))
        .expect("submit panic")
        .wait();
    assert_eq!(out, JobOutcome::WorkerDied);
    let out = pool
        .submit(adm.admit("demo", "after"), Job::new("sum", json!([1, 2, 3])))
        .expect("submit after")
        .wait();
    assert_eq!(out, JobOutcome::Completed(json!(6)));
    println!(
        "crash_recovery: panic_detected_and_next_job_completed_ms={} restarts_total={}",
        t0.elapsed().as_millis(),
        pool.snapshot().total_restarts,
    );

    pool.shutdown();
    println!("scope: prototype crate, this host, release build, loopback pipes only");
}
