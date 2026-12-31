//! Load-ramp driver: ramps offered load in fixed bursts of increasing
//! size past the saturation point, records per-step KPIs, computes the
//! KPI aggregates (Polars when built with `--features polars-stage`,
//! otherwise a labelled hand-rolled fallback), and writes structured
//! JSON + a human-readable summary into `../evidence/`.

use daf_apalis_scale_demo::{
    Counters, Job, Pipeline, PipelineConfig, detect_gpu_adapter,
};
#[cfg(feature = "polars-stage")]
use daf_apalis_scale_demo::RunRecord;
use serde::Serialize;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

#[derive(Serialize)]
struct StepKpi {
    step: u32,
    offered: u64,
    admitted: u64,
    shed_admission: u64,
    completed: u64,
    deduped: u64,
    shed_pool: u64,
    errors: u64,
    queue_depth_max: usize,
    pool_peak_in_use: usize,
    latency_p50_us: u64,
    latency_p95_us: u64,
    latency_p99_us: u64,
    latency_mean_us: f64,
    latency_max_us: u64,
}

#[derive(Serialize)]
struct Report {
    scope: &'static str,
    host_note: &'static str,
    backend: &'static str,
    kpi_engine: String,
    gpu_adapter: Option<String>,
    gpu_status: &'static str,
    config: serde_json::Value,
    steps: Vec<StepKpi>,
    totals: serde_json::Value,
    pool: daf_apalis_scale_demo::PoolStats,
}

fn percentile(sorted: &[u64], pct: u64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() as u64 * pct) / 100).min(sorted.len() as u64 - 1);
    sorted[idx as usize]
}

/// KPI aggregates via Polars (feature `polars-stage`): group run
/// records by step, aggregate count / mean / max of latency with
/// Polars expressions — not hand-rolled.
#[cfg(feature = "polars-stage")]
fn polars_step_agg(
    records: &[RunRecord],
) -> Result<Vec<(u32, u64, f64, u64)>, Box<dyn std::error::Error>> {
    use polars::prelude::*;
    let steps: Vec<u32> = records.iter().map(|r| r.step).collect();
    let lat: Vec<u64> = records.iter().map(|r| r.latency_us).collect();
    let df = df!["step" => steps, "latency_us" => lat]?;
    let out = df
        .lazy()
        .group_by([col("step")])
        .agg([
            col("latency_us").count().alias("n"),
            col("latency_us").mean().alias("mean_us"),
            col("latency_us").max().alias("max_us"),
        ])
        .sort(["step"], SortMultipleOptions::default())
        .collect()?;
    let s = out.column("step")?.u32()?;
    let n = out.column("n")?.u32()?;
    let mean = out.column("mean_us")?.f64()?;
    let max = out.column("max_us")?.u64()?;
    let mut rows = Vec::new();
    for i in 0..out.height() {
        rows.push((
            s.get(i).ok_or("step")?,
            u64::from(n.get(i).ok_or("n")?),
            mean.get(i).ok_or("mean")?,
            max.get(i).ok_or("max")?,
        ));
    }
    Ok(rows)
}

fn snap(c: &Counters) -> (u64, u64, u64, u64, u64, u64, u64) {
    (
        c.offered.load(Ordering::Relaxed),
        c.admitted.load(Ordering::Relaxed),
        c.shed_admission.load(Ordering::Relaxed),
        c.completed.load(Ordering::Relaxed),
        c.deduped.load(Ordering::Relaxed),
        c.shed_pool.load(Ordering::Relaxed),
        c.errors.load(Ordering::Relaxed),
    )
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = PipelineConfig {
        admission_bound: 64,
        concurrency: 4,
        rate_limit_num: 2_000,
        rate_limit_per: Duration::from_secs(1),
        // Above worker concurrency: with pool < concurrency the shed
        // path (microseconds) outruns the work path (milliseconds), so
        // almost every admitted job sheds at the pool — measured in an
        // earlier run of this driver: pool 3 / concurrency 4 gave
        // 645 pool-sheds of 664 admitted. Pool exhaustion as a
        // fail-closed mechanism is proven deterministically in the
        // unit tests; the ramp keeps the pool non-binding so latency
        // KPIs measure the pipeline, and pool peak is still recorded.
        pool_capacity: 8,
        pool_slot_bytes: 8192,
    };
    let adapter = detect_gpu_adapter();
    let pipe = Pipeline::start(cfg).await;
    let bursts: [u32; 5] = [16, 64, 256, 1024, 4096];
    let mut step_kpis = Vec::new();

    for (step_idx, &burst) in bursts.iter().enumerate() {
        let step = step_idx as u32;
        let before = snap(&pipe.counters);
        let admitted_before = pipe.counters.admitted.load(Ordering::Relaxed);
        let terminal_before = pipe.terminal();
        let mut queue_depth_max = 0usize;
        // Offer the whole burst from concurrent producer tasks.
        let mut handles = Vec::new();
        let producers = 8u32;
        for p in 0..producers {
            let admission = pipe.admission.clone();
            handles.push(tokio::spawn(async move {
                let mut i = p;
                while i < burst {
                    let mut payload = vec![0u8; 2048];
                    for (j, b) in payload.iter_mut().enumerate() {
                        *b = ((i as usize * 31 + j) % 251) as u8;
                    }
                    // Shed is an expected, counted outcome under load.
                    let _ = admission.offer(Job {
                        idempotency_key: format!("step{step}-job{i}"),
                        step,
                        payload,
                        enqueued_at: Instant::now(),
                    });
                    i += producers;
                }
            }));
        }
        for h in handles {
            let _ = h.await;
            queue_depth_max = queue_depth_max.max(pipe.admission.depth());
        }
        // Drain: every admitted job reaches a terminal state.
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            queue_depth_max = queue_depth_max.max(pipe.admission.depth());
            let admitted = pipe.counters.admitted.load(Ordering::Relaxed);
            if pipe.admission.depth() == 0
                && pipe.terminal() - terminal_before >= admitted - admitted_before
            {
                // Settle: confirm the pump is not between recv and push.
                tokio::time::sleep(Duration::from_millis(200)).await;
                let admitted2 = pipe.counters.admitted.load(Ordering::Relaxed);
                if admitted2 == admitted
                    && pipe.terminal() - terminal_before >= admitted2 - admitted_before
                {
                    break;
                }
            }
            if Instant::now() > deadline {
                eprintln!("step {step}: drain timeout");
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let after = snap(&pipe.counters);
        let mut lat: Vec<u64> = pipe
            .state
            .records()
            .into_iter()
            .filter(|r| r.step == step)
            .map(|r| r.latency_us)
            .collect();
        lat.sort_unstable();
        let mean = if lat.is_empty() {
            0.0
        } else {
            lat.iter().sum::<u64>() as f64 / lat.len() as f64
        };
        step_kpis.push(StepKpi {
            step,
            offered: after.0 - before.0,
            admitted: after.1 - before.1,
            shed_admission: after.2 - before.2,
            completed: after.3 - before.3,
            deduped: after.4 - before.4,
            shed_pool: after.5 - before.5,
            errors: after.6 - before.6,
            queue_depth_max,
            pool_peak_in_use: pipe.state.pool.stats().peak_in_use,
            latency_p50_us: percentile(&lat, 50),
            latency_p95_us: percentile(&lat, 95),
            latency_p99_us: percentile(&lat, 99),
            latency_mean_us: mean,
            latency_max_us: lat.last().copied().unwrap_or(0),
        });
    }

    let records = pipe.state.records();
    // KPI aggregate stage (Polars when the feature built).
    #[cfg(feature = "polars-stage")]
    let (kpi_engine, polars_rows) = match polars_step_agg(&records) {
        Ok(rows) => (format!("polars-{}", polars::VERSION), Some(rows)),
        Err(e) => (format!("polars-error: {e}"), None),
    };
    #[cfg(not(feature = "polars-stage"))]
    let (kpi_engine, polars_rows): (String, Option<Vec<(u32, u64, f64, u64)>>) = (
        "hand-rolled fallback (polars-stage feature not built)".to_string(),
        None,
    );
    if let Some(rows) = &polars_rows {
        for (step, n, mean, max) in rows {
            println!(
                "polars step {step}: n={n} mean_us={mean:.1} max_us={max}"
            );
        }
    }

    let pool_stats = pipe.state.pool.stats();
    let totals = snap(&pipe.counters);
    let report = Report {
        scope: "prototype crate scope, this host, in-memory backend (VecDequeBackend); durability unproven",
        host_note: "sandbox VM, no GPU; wgpu figures MODELLED/OWED",
        backend: "apalis 1.5.0 VecDequeBackend (in-memory, Clone-shared producer/worker); MemoryStorage is not shareable in 1.5.0 (not Clone; Shared needs WireFormatBackend, unimplemented for it). Admission bound is this crate's mpsc queue, NOT the backend (internally unbounded)",
        kpi_engine,
        gpu_adapter: adapter.clone(),
        gpu_status: match &adapter {
            Some(name) if name.contains("llvmpipe") => {
                "software adapter only (llvmpipe): no hardware GPU; CPU fallback verdicts, identical (tested); shader kernel OWED"
            }
            Some(_) => "hardware adapter detected",
            None => "no adapter: CPU fallback, verdicts identical (tested)",
        },
        config: serde_json::json!({
            "admission_bound": cfg.admission_bound,
            "worker_concurrency": cfg.concurrency,
            "rate_limit": format!("{} per {:?}", cfg.rate_limit_num, cfg.rate_limit_per),
            "pool_capacity": cfg.pool_capacity,
            "pool_slot_bytes": cfg.pool_slot_bytes,
            "payload_bytes": 2048,
            "bursts": bursts,
        }),
        steps: step_kpis,
        totals: serde_json::json!({
            "offered": totals.0, "admitted": totals.1,
            "shed_admission": totals.2, "completed": totals.3,
            "deduped": totals.4, "shed_pool": totals.5, "errors": totals.6,
            "records": records.len(),
            "handler_invocations": pipe.counters.handler_invocations.load(Ordering::Relaxed),
            "handler_peak_in_flight": pipe.counters.handler_peak_in_flight.load(Ordering::Relaxed),
        }),
        pool: pool_stats,
    };

    let evidence_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../evidence");
    std::fs::create_dir_all(&evidence_dir)?;
    let json = serde_json::to_string_pretty(&report)?;
    std::fs::write(evidence_dir.join("demo-kpis.json"), &json)?;
    println!("{json}");
    pipe.shutdown().await;
    Ok(())
}
