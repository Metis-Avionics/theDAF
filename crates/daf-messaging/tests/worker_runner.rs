//! Runner (tokio) proofs: the bounded per-claim execution with the
//! per-attempt timeout typed into the ladder, the graceful drain report, and
//! the flag-gated bounded worker storm (default OFF —
//! `DAF_WORKERS_SOAK=1 cargo test -p daf-messaging`).
//!
//! Contract rows: `workers.timeout_typed`, `workers.soak` —
//! see theDAF.toml [workers].

use daf_crypto::Keyring;
use daf_messaging::worker::config::{WorkerPoolConfig, WorkerTransport};
use daf_messaging::worker::failure::JobFailure;
use daf_messaging::worker::hook::NoopGenerations;
use daf_messaging::worker::job::{JobId, JobMeta, ProducerId};
use daf_messaging::worker::pool::WorkerPool;
use daf_messaging::worker::registry::{SealedJob, Worker, WorkerCx, WorkerRegistry};
use daf_messaging::worker::runner::PoolRunner;
use daf_messaging::worker::topic::JobTopic;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

fn mail_config(tick: u32, timeout: u32) -> WorkerPoolConfig {
    WorkerPoolConfig {
        max_concurrent_jobs: 2,
        max_queue_depth: 32,
        max_attempts: 2,
        backoff_base_millis: 5,
        backoff_max_millis: 20,
        breaker_failure_threshold: 8,
        breaker_probe_millis: 5,
        job_timeout_millis: timeout,
        tick_millis: tick,
        max_retained_dead_letters: 3,
        max_retained_events: 64,
        transport: WorkerTransport::NamedPlaintextLocal,
    }
}

fn meta(job: &str) -> JobMeta {
    JobMeta::new(
        JobTopic::Mail,
        ProducerId::parse("sched").unwrap(),
        JobId::parse(job).unwrap(),
        1_700_000_000,
    )
    .unwrap()
}

/// A worker that fails the first N jobs transiently, times out on the next
/// one, and acknowledges the rest.
struct StormWorker {
    fail_until: StdMutex<u32>,
    timeout_once: StdMutex<bool>,
}

impl StormWorker {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            fail_until: StdMutex::new(1),
            timeout_once: StdMutex::new(true),
        })
    }
}

#[async_trait::async_trait]
impl Worker for StormWorker {
    fn name(&self) -> &str {
        "storm-mail"
    }
    fn topics(&self) -> Vec<JobTopic> {
        vec![JobTopic::Mail]
    }
    async fn handle(&self, _job: &SealedJob, _cx: &WorkerCx) -> Result<(), JobFailure> {
        if *self.fail_until.lock().unwrap() > 0 {
            *self.fail_until.lock().unwrap() -= 1;
            return Err(JobFailure::transient("storming"));
        }
        let timed_out_once = std::mem::take(&mut *self.timeout_once.lock().unwrap());
        if timed_out_once {
            tokio::time::sleep(Duration::from_millis(500)).await; // > 60ms timeout
            return Ok(());
        }
        Ok(())
    }
}

fn build_pool(worker: Arc<dyn Worker>, tick: u32, timeout: u32) -> Arc<WorkerPool> {
    let mut registry = WorkerRegistry::new();
    registry.register(worker).unwrap();
    WorkerPool::new(
        mail_config(tick, timeout),
        registry,
        Arc::new(Keyring::generate("runner-node").unwrap()),
        Arc::new(NoopGenerations),
    )
    .unwrap()
    .into()
}

#[tokio::test]
async fn the_runner_runs_the_ladder_and_drains_gracefully() {
    let worker = StormWorker::new();
    let pool = build_pool(worker, 1, 60);
    // dispatch five jobs: one transient-fails then retries, one times out,
    // three acknowledge
    for job in ["r-1", "r-2", "r-3", "r-4", "r-5"] {
        let envelope =
            daf_messaging::worker::JobEnvelope::seal(pool.keys(), meta(job), b"body").unwrap();
        pool.dispatch(envelope).unwrap();
    }
    let runner = PoolRunner::new(Arc::clone(&pool));
    let latch = runner.latch().clone();
    let handle = tokio::spawn(async move {
        let mut runner = runner;
        runner.run().await
    });
    // let the ladder run: transient retries under backoff (5ms base), the
    // timeout fires (60ms), then drain
    tokio::time::sleep(Duration::from_millis(900)).await;
    latch.release();
    let report = handle.await.unwrap();
    // every dispatch key is accounted: the transient job retried to success,
    // the timed-out job retried to success, three acknowledged directly
    assert_eq!(
        report.completed_total, 5,
        "all five jobs acknowledged: {report:?}"
    );
    assert_eq!(
        report.pending_returned, 0,
        "nothing left in the queue: {report:?}"
    );
    // every dispatch key is accounted: completed + retried + pending + dead
    let m = pool.metrics();
    assert_eq!(
        m.dead_letter_retained, 0,
        "nothing dead-lettered in this storm: {m:?}"
    );
    assert_eq!(m.duplicates_suppressed, 0, "no duplicate storms");
    // the timed-out job is a TYPED failure, loud in the events
    let events = pool.take_events();
    assert!(
        events.iter().any(|e| e.line().contains("timed out")),
        "the per-attempt timeout is typed into the ladder: {events:?}"
    );
}

#[tokio::test]
async fn a_released_latch_stops_claims_and_reports_the_drain() {
    let worker = StormWorker::new();
    *worker.timeout_once.lock().unwrap() = false;
    let pool = build_pool(worker, 1, 1_000);
    let runner = PoolRunner::new(Arc::clone(&pool));
    let latch = runner.latch().clone();
    latch.release();
    let report = tokio::spawn(async move {
        let mut runner = runner;
        runner.run().await
    })
    .await
    .unwrap();
    assert_eq!(report.pending_returned, 0, "nothing was dispatched");
    assert_eq!(report.completed_total, 0);
    assert!(pool.is_shutting_down(), "the run() drain closed dispatch");
}

// ── soak: flag-gated bounded worker storm (default OFF) ─────────────────────

#[tokio::test(flavor = "multi_thread")]
async fn soak_worker_storm_bounded_and_flag_gated() {
    let Ok(flag) = std::env::var("DAF_WORKERS_SOAK") else {
        eprintln!("skipped: set DAF_WORKERS_SOAK=1 to run the bounded worker storm");
        return;
    };
    if flag.is_empty() || flag == "0" {
        eprintln!("skipped: DAF_WORKERS_SOAK unset/0");
        return;
    }
    // Bounded budget: 96 jobs through 4 permits with a mixed ladder.
    let worker = StormWorker::new();
    *worker.timeout_once.lock().unwrap() = false;
    let cfg = WorkerPoolConfig {
        max_concurrent_jobs: 4,
        max_queue_depth: 128,
        max_attempts: 3,
        ..mail_config(1, 500)
    };
    let mut registry = WorkerRegistry::new();
    registry.register(worker).unwrap();
    let pool: Arc<WorkerPool> = WorkerPool::new(
        cfg,
        registry,
        Arc::new(Keyring::generate("soak-node").unwrap()),
        Arc::new(NoopGenerations),
    )
    .unwrap()
    .into();
    for i in 0..96 {
        let envelope = daf_messaging::worker::JobEnvelope::seal(
            pool.keys(),
            meta(&format!("soak-{i}")),
            b"body",
        )
        .unwrap();
        pool.dispatch(envelope).unwrap();
    }
    let runner = PoolRunner::new(Arc::clone(&pool));
    let latch = runner.latch().clone();
    let handle = tokio::spawn(async move {
        let mut runner = runner;
        runner.run().await
    });
    tokio::time::sleep(Duration::from_millis(2_500)).await;
    latch.release();
    let report = handle.await.unwrap();
    let m = pool.metrics();
    // the storm is bounded and every job lands somewhere accounted:
    // completed + dead-lettered + pending returned == dispatched (96)
    let settled = report.completed_total
        + m.dead_lettered_total
        + u64::try_from(report.pending_returned).unwrap_or(0);
    assert_eq!(settled, 96, "every job accounted: {report:?} {m:?}");
    assert!(
        m.in_flight == 0,
        "the drain leaves nothing in flight: {m:?}"
    );
}
