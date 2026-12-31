//! Worker-pool durability proofs (audit #74): with a [`PoolStore`]
//! attached, the delivery state — queue, dedupe set, in-flight
//! reservations, dead letters, counters — survives a pool rebuild over
//! the same store (the in-process shape of a process restart), in-flight
//! jobs are requeued with attempts preserved, and a corrupt snapshot
//! fails closed at construction.

use daf_crypto::Keyring;
use daf_messaging::worker::JobEnvelope;
use daf_messaging::worker::config::{WorkerPoolConfig, WorkerTransport};
use daf_messaging::worker::events::DeadLetterWhy;
use daf_messaging::worker::failure::JobFailure;
use daf_messaging::worker::hook::NoopGenerations;
use daf_messaging::worker::job::{JobId, JobMeta, ProducerId};
use daf_messaging::worker::pool::{DispatchOutcome, WorkerPool, WorkerPoolError};
use daf_messaging::worker::registry::{SealedJob, Worker, WorkerCx, WorkerRegistry};
use daf_messaging::worker::store::{FilePoolStore, MemoryPoolStore, PoolStore, PoolStoreError};
use daf_messaging::worker::topic::JobTopic;
use std::sync::Arc;

fn real_unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn keys(node: &str) -> Keyring {
    Keyring::generate(node).unwrap()
}

fn mail_meta(producer: &str, job: &str) -> JobMeta {
    JobMeta::new(
        JobTopic::Mail,
        ProducerId::parse(producer).unwrap(),
        JobId::parse(job).unwrap(),
        1_700_000_000,
    )
    .unwrap()
}

fn config() -> WorkerPoolConfig {
    WorkerPoolConfig {
        max_concurrent_jobs: 2,
        max_queue_depth: 8,
        max_attempts: 2,
        backoff_base_millis: 50,
        backoff_max_millis: 400,
        breaker_failure_threshold: 2,
        breaker_probe_millis: 30,
        job_timeout_millis: 1_000,
        tick_millis: 1,
        max_retained_dead_letters: 3,
        max_retained_events: 32,
        transport: WorkerTransport::NamedPlaintextLocal,
    }
}

struct MailWorker;

#[async_trait::async_trait]
impl Worker for MailWorker {
    fn name(&self) -> &str {
        "mail-worker"
    }
    fn topics(&self) -> Vec<JobTopic> {
        vec![JobTopic::Mail]
    }
    async fn handle(&self, _job: &SealedJob, _cx: &WorkerCx) -> Result<(), JobFailure> {
        Ok(())
    }
}

fn registry() -> WorkerRegistry {
    let mut registry = WorkerRegistry::new();
    registry.register(Arc::new(MailWorker)).unwrap();
    registry
}

fn stored_pool(store: Arc<dyn PoolStore>, node: &str) -> WorkerPool {
    WorkerPool::with_store(
        config(),
        registry(),
        Arc::new(keys(node)),
        Arc::new(NoopGenerations),
        store,
    )
    .unwrap()
}

fn seal(meta: JobMeta, body: &[u8], node: &Keyring) -> JobEnvelope {
    JobEnvelope::seal(node, meta, body).unwrap()
}

#[test]
fn queue_in_flight_and_dedupe_survive_a_restart() {
    let store: Arc<dyn PoolStore> = Arc::new(MemoryPoolStore::new());
    let node = keys("pool-node");
    {
        let pool = stored_pool(Arc::clone(&store), "pool-node");
        assert!(
            pool.restore_report().is_none(),
            "first build restores nothing"
        );
        for job in ["job-1", "job-2", "job-3"] {
            let out = pool
                .dispatch(seal(mail_meta("sched", job), b"mail body", &node))
                .unwrap();
            assert!(matches!(out, DispatchOutcome::Accepted { .. }));
        }
        // Claim two (the concurrency bound): job-1 and job-2 go in flight,
        // job-3 stays queued. The pool is then dropped WITHOUT shutdown —
        // the crash shape.
        let claimed = pool.claim_due(10_000, real_unix_now());
        assert_eq!(claimed.len(), 2);
        assert!(claimed.iter().all(|r| r.claim.attempt() == 1));
        assert_eq!(pool.metrics().in_flight, 2);
        assert_eq!(pool.metrics().queue_depth, 1);
    }

    let pool = stored_pool(Arc::clone(&store), "pool-node");
    let report = pool.restore_report().expect("the restart restores");
    assert_eq!(report.queued_restored, 1);
    assert_eq!(report.in_flight_requeued, 2);
    assert_eq!(report.dead_letters_restored, 0);
    assert_eq!(pool.metrics().dispatches, 3, "counters survive");
    assert_eq!(pool.metrics().queue_depth, 3, "queued + requeued");
    assert_eq!(pool.persistence_error(), None);

    // Dedupe survived: replaying a live key is still suppressed.
    let out = pool
        .dispatch(seal(mail_meta("sched", "job-1"), b"mail body", &node))
        .unwrap();
    assert!(matches!(out, DispatchOutcome::Duplicate));

    // The requeued in-flight jobs come back at attempt 2 (their consumed
    // attempt survived); the never-claimed job is still on attempt 1.
    let mut attempts: Vec<u8> = Vec::new();
    for _ in 0..2 {
        let claimed = pool.claim_due(10_000, real_unix_now());
        for reserved in claimed {
            attempts.push(reserved.claim.attempt());
            pool.complete(reserved.claim, real_unix_now()).unwrap();
        }
    }
    attempts.sort_unstable();
    assert_eq!(attempts, vec![1, 2, 2]);
    assert_eq!(pool.metrics().completed_total, 3);
}

#[test]
fn dead_letters_survive_a_restart() {
    let store: Arc<dyn PoolStore> = Arc::new(MemoryPoolStore::new());
    let node = keys("pool-node");
    {
        let pool = stored_pool(Arc::clone(&store), "pool-node");
        pool.dispatch(seal(mail_meta("sched", "job-x"), b"body", &node))
            .unwrap();
        let claimed = pool.claim_due(10_000, real_unix_now());
        assert_eq!(claimed.len(), 1);
        let outcome = pool
            .fail(
                claimed.into_iter().next().unwrap().claim,
                &JobFailure::Terminal {
                    reason: "mailbox gone".to_string(),
                },
                real_unix_now(),
                10_000,
            )
            .unwrap();
        assert!(matches!(
            outcome,
            daf_messaging::worker::pool::ResolvedOutcome::DeadLettered
        ));
        // dropped without shutdown — the crash shape
    }

    let pool = stored_pool(Arc::clone(&store), "pool-node");
    let report = pool.restore_report().expect("the restart restores");
    assert_eq!(report.dead_letters_restored, 1);
    assert_eq!(pool.metrics().dead_lettered_total, 1);
    let dead = pool.dead_letter_take();
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].envelope.meta.job_id.as_str(), "job-x");
    assert!(matches!(
        &dead[0].why,
        DeadLetterWhy::Terminal { reason } if reason == "mailbox gone"
    ));
}

#[test]
fn file_store_round_trips_a_restart() {
    let path = std::env::temp_dir().join(format!(
        "daf-pool-store-test-{}-file.snapshot",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let node = keys("pool-node");
    {
        let store: Arc<dyn PoolStore> = Arc::new(FilePoolStore::new(path.clone()));
        let pool = stored_pool(store, "pool-node");
        pool.dispatch(seal(mail_meta("sched", "job-f"), b"body", &node))
            .unwrap();
        assert_eq!(pool.persistence_error(), None);
    }
    let store: Arc<dyn PoolStore> = Arc::new(FilePoolStore::new(path.clone()));
    let pool = stored_pool(store, "pool-node");
    let report = pool.restore_report().expect("the file snapshot restores");
    assert_eq!(report.queued_restored, 1);
    let claimed = pool.claim_due(10_000, real_unix_now());
    assert_eq!(claimed.len(), 1);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn corrupt_snapshot_fails_closed_at_construction() {
    let store = MemoryPoolStore::new();
    store.save(b"not a pool snapshot").unwrap();
    let built = WorkerPool::with_store(
        config(),
        registry(),
        Arc::new(keys("pool-node")),
        Arc::new(NoopGenerations),
        Arc::new(store),
    );
    let err = match built {
        Ok(_) => panic!("a corrupt snapshot must not build a pool"),
        Err(e) => e,
    };
    assert!(
        matches!(err, WorkerPoolError::Store(PoolStoreError::Corrupt(_))),
        "a corrupt snapshot is a typed fail-closed reject, got: {err}"
    );
}

#[test]
fn pool_without_a_store_reports_no_restore_and_no_persistence_error() {
    let pool = WorkerPool::new(
        config(),
        registry(),
        Arc::new(keys("pool-node")),
        Arc::new(NoopGenerations),
    )
    .unwrap();
    assert!(pool.restore_report().is_none());
    assert_eq!(pool.persistence_error(), None);
}
