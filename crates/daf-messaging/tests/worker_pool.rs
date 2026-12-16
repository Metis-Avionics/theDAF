//! Worker-pool delivery-semantics proofs: the Inbox/Outbox ladder (dedupe,
//! ack idempotence), bounded backpressure, bounded retry with backoff,
//! dead-letter paths, the breaker rung ladder, graceful drain, and the
//! misconfiguration gates.
//!
//! Contract rows: `workers.inbox_outbox`, `workers.retry_backoff`,
//! `workers.dead_letter`, `workers.breaker_ladder`,
//! `workers.deadline_field`, `workers.generation_hook` — see theDAF.toml
//! [workers]. Transport tripwires live in `worker_transport.rs`.

use daf_crypto::Keyring;

/// Real unix seconds — the dispatch gate runs against the clock the runner
/// supplies, so deadline fixtures hang off it.
fn real_unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}
use daf_messaging::worker::config::{WorkerPoolConfig, WorkerTransport};
use daf_messaging::worker::events::{DeadLetterWhy, WorkerEvent};
use daf_messaging::worker::failure::JobFailure;
use daf_messaging::worker::hook::{GenerationHook, JobCompletion, NoopGenerations};
use daf_messaging::worker::job::{JobId, JobMeta, ProducerId};
use daf_messaging::worker::pool::{
    CompleteOutcome, DispatchOutcome, ResolvedOutcome, WorkerDispatchError, WorkerPool,
};
use daf_messaging::worker::registry::{RegistryError, SealedJob, Worker, WorkerCx, WorkerRegistry};
use daf_messaging::worker::topic::{JobTopic, TopicName};
use std::sync::{Arc, Mutex as StdMutex};

// ── fixtures ────────────────────────────────────────────────────────────────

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

fn config(transport: WorkerTransport) -> WorkerPoolConfig {
    WorkerPoolConfig {
        max_concurrent_jobs: 2,
        max_queue_depth: 4,
        max_attempts: 2,
        backoff_base_millis: 50,
        backoff_max_millis: 400,
        breaker_failure_threshold: 2,
        breaker_probe_millis: 30,
        job_timeout_millis: 1_000,
        tick_millis: 1,
        max_retained_dead_letters: 3,
        max_retained_events: 32,
        transport,
    }
}

fn pool_with(transport: WorkerTransport, worker: Arc<dyn Worker>) -> WorkerPool {
    let mut registry = WorkerRegistry::new();
    registry.register(worker).unwrap();
    WorkerPool::new(
        config(transport),
        registry,
        Arc::new(keys("pool-node")),
        Arc::new(NoopGenerations),
    )
    .unwrap()
}

fn plaintext_pool(worker: Arc<dyn Worker>) -> WorkerPool {
    pool_with(WorkerTransport::NamedPlaintextLocal, worker)
}

fn seal(meta: JobMeta, body: &[u8], node: &Keyring) -> daf_messaging::worker::JobEnvelope {
    daf_messaging::worker::JobEnvelope::seal(node, meta, body).unwrap()
}

/// The acknowledging stub for delivery-path tests.
struct MailWorker;

#[async_trait::async_trait]
impl Worker for MailWorker {
    fn name(&self) -> &str {
        "mail-worker"
    }
    fn topics(&self) -> Vec<JobTopic> {
        vec![JobTopic::Mail]
    }
    async fn handle(&self, job: &SealedJob, cx: &WorkerCx) -> Result<(), JobFailure> {
        assert!(cx.attempt >= 1, "cx carries the 1-based attempt");
        let body = job.open(&cx.keys).unwrap();
        assert_eq!(
            body.meta.topic.to_string(),
            "mail.send",
            "the opened body names its lane"
        );
        Ok(())
    }
}

fn mail_worker() -> Arc<dyn Worker> {
    Arc::new(MailWorker)
}

// ── dispatch / dedupe (the Inbox/Outbox key) ────────────────────────────────

#[test]
fn dispatch_enqueues_exactly_once_and_suppresses_the_live_replay() {
    let pool = plaintext_pool(mail_worker());
    let node = Keyring::clone(pool.keys());
    let out = pool
        .dispatch(seal(mail_meta("sched", "job-1"), b"mail body", &node))
        .unwrap();
    assert!(matches!(out, DispatchOutcome::Accepted { queue_depth: 1 }));
    // the same (producer, job_id) replayed: idempotent consume holds
    let out = pool
        .dispatch(seal(mail_meta("sched", "job-1"), b"mail body", &node))
        .unwrap();
    assert!(matches!(out, DispatchOutcome::Duplicate));
    assert_eq!(pool.metrics().duplicates_suppressed, 1);
    assert_eq!(pool.metrics().queue_depth, 1, "the replay enqueued nothing");
    assert!(
        pool.take_events()[0]
            .line()
            .contains("duplicate dispatch suppressed")
    );
}

#[test]
fn dispatch_is_backpressured_at_the_policy_bound() {
    let pool = plaintext_pool(mail_worker());
    let node = Keyring::clone(pool.keys());
    for job_no in 0..4 {
        let envelope = seal(mail_meta("sched", &format!("job-{job_no}")), b"body", &node);
        assert!(matches!(
            pool.dispatch(envelope),
            Ok(DispatchOutcome::Accepted { .. })
        ));
    }
    let err = pool
        .dispatch(seal(mail_meta("sched", "job-over"), b"body", &node))
        .unwrap_err();
    assert!(
        matches!(err, WorkerDispatchError::QueueFull { depth: 4, bound: 4 }),
        "{err}"
    );
}

#[test]
fn a_job_without_a_topic_worker_is_a_typed_dispatch_reject() {
    let pool = plaintext_pool(mail_worker());
    let node = Keyring::clone(pool.keys());
    let flow_meta = JobMeta::new(
        JobTopic::Flow(TopicName::parse("create-item").unwrap()),
        ProducerId::parse("flows").unwrap(),
        JobId::parse("op-1").unwrap(),
        1_700_000_000,
    )
    .unwrap();
    let err = pool.dispatch(seal(flow_meta, b"body", &node)).unwrap_err();
    assert!(
        matches!(err, WorkerDispatchError::NoWorkerForTopic(_)),
        "{err}"
    );
}

#[test]
fn the_reserved_dead_letter_lane_is_never_a_producer_lane() {
    let pool = plaintext_pool(mail_worker());
    let node = Keyring::clone(pool.keys());
    let envelope = seal(
        JobMeta::new(
            JobTopic::DeadLetter,
            ProducerId::parse("sched").unwrap(),
            JobId::parse("sneaky").unwrap(),
            1_700_000_000,
        )
        .unwrap(),
        b"x",
        &node,
    );
    let err = pool.dispatch(envelope).unwrap_err();
    assert!(
        matches!(err, WorkerDispatchError::ReservedTopic(_)),
        "{err}"
    );
}

// ── delivery ladder: consume → ack → hook ───────────────────────────────────

#[derive(Clone, Default)]
struct RecordingHook {
    reports: Arc<StdMutex<Vec<JobCompletion>>>,
}

impl RecordingHook {
    fn into_arc(self) -> Arc<Self> {
        Arc::new(self)
    }
    fn reports(&self) -> Vec<JobCompletion> {
        self.reports.lock().unwrap().clone()
    }
}

impl GenerationHook for RecordingHook {
    fn on_job_completed(&self, report: &JobCompletion) {
        self.reports.lock().unwrap().push(report.clone());
    }
}

#[test]
fn dispatch_consume_ack_fires_the_generation_hook_exactly_once() {
    let hook = RecordingHook::default().into_arc();
    let mut registry = WorkerRegistry::new();
    registry.register(mail_worker()).unwrap();
    let pool = WorkerPool::new(
        config(WorkerTransport::NamedPlaintextLocal),
        registry,
        Arc::new(keys("hook-node")),
        hook.clone(),
    )
    .unwrap();
    let node = keys("hook-node");
    // dispatch → claim (consume) → ack
    let _ = pool.dispatch(seal(mail_meta("sched", "ack-1"), b"body", &node));
    let reserved = pool.claim_due(0, 1_700_000_000);
    assert_eq!(reserved.len(), 1);
    assert_eq!(reserved[0].job.topic().to_string(), "mail.send");
    let claim = reserved.into_iter().next().map(|r| r.claim).unwrap();
    let outcome = pool.complete(claim.clone(), 1_700_000_100).unwrap();
    assert!(
        matches!(outcome, CompleteOutcome::Completed(_)),
        "{outcome:?}"
    );
    assert_eq!(hook.reports().len(), 1, "the hook fired exactly once");
    assert_eq!(hook.reports()[0].job_id.as_str(), "ack-1");
    assert_eq!(hook.reports()[0].attempts, 1);
    // at-least-once: the SAME claim re-acked is a safe no-op, no second hook
    let outcome = pool.complete(claim, 1_700_000_101).unwrap();
    assert_eq!(outcome, CompleteOutcome::AlreadyResolved);
    assert_eq!(
        hook.reports().len(),
        1,
        "idempotent acks do not re-fire the hook"
    );
}

#[test]
fn a_panicking_generation_hook_cannot_lose_the_ack() {
    struct PanickingHook;
    impl daf_messaging::worker::hook::GenerationHook for PanickingHook {
        fn on_job_completed(&self, _report: &JobCompletion) {
            panic!("hook bug");
        }
    }
    let mut registry = WorkerRegistry::new();
    registry.register(mail_worker()).unwrap();
    let pool = WorkerPool::new(
        config(WorkerTransport::NamedPlaintextLocal),
        registry,
        Arc::new(keys("hook-panic")),
        Arc::new(PanickingHook),
    )
    .unwrap();
    let node = keys("hook-panic");
    let _ = pool.dispatch(seal(mail_meta("sched", "panic-1"), b"body", &node));
    let reserved = pool.claim_due(0, 1_700_000_000);
    let claim = reserved.into_iter().next().map(|r| r.claim).unwrap();
    let outcome = pool.complete(claim, 1_700_000_100).unwrap();
    assert!(
        matches!(outcome, CompleteOutcome::Completed(_)),
        "the ack stands"
    );
    let events = pool.take_events();
    assert!(
        events
            .iter()
            .any(|e| e.line().contains("generation hook panicked")),
        "{events:?}"
    );
    assert_eq!(
        pool.metrics().completed_total,
        1,
        "the completion is counted"
    );
}

// ── retry / dead-letter ─────────────────────────────────────────────────────

#[test]
fn transient_failures_retry_with_bounded_backoff_then_dead_letter() {
    let pool = plaintext_pool(mail_worker());
    let node = Keyring::clone(pool.keys());
    let _ = pool.dispatch(seal(mail_meta("sched", "flaky"), b"body", &node));
    // attempt 1 fails → backoff scheduled (50ms), job stays live
    let claim = pool.claim_due(0, 1_700_000_000).pop().unwrap().claim;
    let out = pool
        .fail(
            claim,
            &JobFailure::transient("downstream down"),
            1_700_000_000,
            100,
        )
        .unwrap();
    assert!(
        matches!(
            out,
            ResolvedOutcome::Retried {
                next_attempt: 2,
                backoff_millis: 50
            }
        ),
        "{out:?}"
    );
    assert_eq!(pool.metrics().queue_depth, 1);
    // the retry waits out its backoff: claim at t=110 (due at 150) yields none
    assert!(
        pool.claim_due(110, 1_700_000_000).is_empty(),
        "the backoff holds"
    );
    // attempt 2 fails → attempts exhausted → dead-letter, sealed payload kept
    let reserved = pool.claim_due(150, 1_700_000_000);
    assert_eq!(reserved.len(), 1);
    let claim = reserved.into_iter().next().unwrap().claim;
    assert_eq!(claim.attempt(), 2);
    let out = pool
        .fail(
            claim,
            &JobFailure::transient("downstream down"),
            1_700_000_000,
            200,
        )
        .unwrap();
    assert!(matches!(out, ResolvedOutcome::DeadLettered));
    let dead = pool.dead_letter_take();
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].envelope.meta.job_id.as_str(), "flaky");
    assert!(matches!(
        dead[0].why,
        DeadLetterWhy::AttemptsExhausted { attempts: 2 }
    ));
    // the sealed payload is preserved verbatim — the node keys reopen it
    let opened = dead[0].envelope.open(&node).unwrap();
    assert_eq!(opened.payload, b"body");
    let events = pool.take_events();
    assert!(
        events.iter().any(|e| e.line().starts_with("DEAD LETTER")),
        "{events:?}"
    );
    assert!(
        events.iter().any(|e| e.line().contains("retry #2")),
        "{events:?}"
    );
}

#[test]
fn terminal_failures_dead_letter_immediately_without_breaker_feed() {
    let pool = plaintext_pool(mail_worker());
    let node = Keyring::clone(pool.keys());
    let _ = pool.dispatch(seal(mail_meta("sched", "poisoned"), b"bad shape", &node));
    let claim = pool.claim_due(0, 1_700_000_000).pop().unwrap().claim;
    let out = pool
        .fail(
            claim,
            &JobFailure::terminal("unparsable body"),
            1_700_000_000,
            0,
        )
        .unwrap();
    assert!(matches!(out, ResolvedOutcome::DeadLettered));
    let dead = pool.dead_letter_take();
    assert!(matches!(dead[0].why, DeadLetterWhy::Terminal { .. }));
    // payload faults do NOT feed the breaker ladder
    let events = pool.take_events();
    assert!(events.iter().any(|e| e.line().starts_with("DEAD LETTER")));
    assert!(
        !events.iter().any(|e| e.line().contains("BREAKER OPEN")),
        "{events:?}"
    );
}

#[test]
fn the_deadline_field_gates_dispatch_claim_and_failure() {
    let pool = plaintext_pool(mail_worker());
    let node = Keyring::clone(pool.keys());
    let now = real_unix_now();
    // claims before the deadline proceed; past the deadline they do not
    let _ = pool.dispatch(seal(
        mail_meta("sched", "report-1")
            .with_deadline(now + 500)
            .unwrap(),
        b"report body",
        &node,
    ));
    assert_eq!(
        pool.claim_due(0, now + 400).len(),
        1,
        "claims inside the horizon"
    );
    let _ = pool.dispatch(seal(
        mail_meta("sched", "report-2")
            .with_deadline(now + 500)
            .unwrap(),
        b"report body",
        &node,
    ));
    let claim_vec = pool.claim_due(2_000, now + 900);
    assert!(claim_vec.is_empty(), "past-deadline jobs claim nothing");
    let dead = pool.dead_letter_take();
    assert_eq!(dead.len(), 1, "the expired job went to the dead letter");
    assert!(matches!(
        dead[0].why,
        DeadLetterWhy::DeadlineExceeded { .. }
    ));
    // a job that fails WITH its deadline passed dead-letters (not re-run)
    let _ = pool.dispatch(seal(
        mail_meta("sched", "report-3")
            .with_deadline(now + 5_000)
            .unwrap(),
        b"body",
        &node,
    ));
    let claim = pool.claim_due(0, now + 4_000).pop().unwrap().claim;
    let out = pool
        .fail(
            claim,
            &JobFailure::transient("slow consumer"),
            now + 5_123,
            5_000,
        )
        .unwrap();
    assert!(matches!(out, ResolvedOutcome::DeadLettered));
    // and a dispatch past its deadline is rejected before it even queues
    let err = pool.dispatch(seal(
        mail_meta("sched", "report-4")
            .with_deadline(now - 1)
            .unwrap(),
        b"late",
        &node,
    ));
    assert!(
        matches!(err, Err(WorkerDispatchError::DeadlinePassed { .. })),
        "{err:?}"
    );
}

// ── the breaker rung ladder ─────────────────────────────────────────────────

struct FlakyMailWorker {
    fail_times: StdMutex<u32>,
}

#[async_trait::async_trait]
impl Worker for FlakyMailWorker {
    fn name(&self) -> &str {
        "flaky-mail"
    }
    fn topics(&self) -> Vec<JobTopic> {
        vec![JobTopic::Mail]
    }
    async fn handle(&self, _job: &SealedJob, _cx: &WorkerCx) -> Result<(), JobFailure> {
        let mut fails = self.fail_times.lock().unwrap();
        if *fails > 0 {
            *fails -= 1;
            return Err(JobFailure::transient("flaky downstream"));
        }
        Ok(())
    }
}

#[test]
fn the_breaker_ladder_opens_probes_and_recovers_loudly() {
    let worker = Arc::new(FlakyMailWorker {
        fail_times: StdMutex::new(3),
    });
    let pool = plaintext_pool(worker);
    let node = Keyring::clone(pool.keys());
    // threshold = 2: two transient failures (retried both times) → OPEN
    let _ = pool.dispatch(seal(mail_meta("sched", "brk-1"), b"body", &node));
    let claim = pool.claim_due(0, 1_700_000_000).pop().unwrap().claim;
    let _ = pool.fail(claim, &JobFailure::transient("down"), 1_700_000_000, 0);
    let claim = pool.claim_due(100, 1_700_000_000).pop().unwrap().claim;
    let out = pool
        .fail(claim, &JobFailure::transient("down"), 1_700_000_000, 100)
        .unwrap();
    assert!(
        matches!(out, ResolvedOutcome::DeadLettered),
        "attempt 2 is the last: {out:?}"
    );
    let opened = pool.take_events();
    assert!(
        opened.iter().any(|e| matches!(
            e,
            WorkerEvent::BreakerOpened {
                consecutive_failures: 2,
                ..
            }
        )),
        "{opened:?}"
    );
    assert!(opened.iter().any(|e| e.line().starts_with("BREAKER OPEN")));

    // open rung: claims are refused until the probe window passes
    let _ = pool.dispatch(seal(mail_meta("sched", "brk-2"), b"body", &node));
    let _ = pool.dispatch(seal(mail_meta("sched", "brk-3"), b"body", &node));
    assert!(
        pool.claim_due(101, 1_700_000_000).is_empty(),
        "the open rung refuses claims (30ms window)"
    );

    // past the window: half-open grants EXACTLY one probe claim
    let granted = pool.claim_due(2_000, 1_700_000_000);
    assert_eq!(granted.len(), 1, "the half-open rung grants one probe");
    let probing = pool.take_events();
    assert!(
        probing
            .iter()
            .any(|e| matches!(e, WorkerEvent::BreakerProbing { .. })),
        "{probing:?}"
    );
    assert!(
        probing
            .iter()
            .any(|e| e.line().contains("breaker half-open"))
    );

    // a second claim while the probe is out is refused
    let _ = pool.dispatch(seal(mail_meta("sched", "brk-4"), b"body", &node));
    assert!(
        pool.claim_due(2_010, 1_700_000_000).is_empty(),
        "one probe at a time"
    );

    // the probe succeeds → recovered, loudly; the rung serves claims again
    let _ = pool.complete(granted.into_iter().next().unwrap().claim, 1_700_000_010);
    let recovered = pool.take_events();
    assert!(
        recovered
            .iter()
            .any(|e| matches!(e, WorkerEvent::BreakerRecovered { .. })),
        "{recovered:?}"
    );
    assert!(
        recovered
            .iter()
            .any(|e| e.line().starts_with("BREAKER RECOVERED"))
    );
    assert_eq!(
        pool.claim_due(2_100, 1_700_000_000).len(),
        2,
        "the closed rung serves the waiting claims"
    );
}

#[test]
fn a_failing_probe_falls_back_to_open() {
    let worker = Arc::new(FlakyMailWorker {
        fail_times: StdMutex::new(10),
    });
    let pool = plaintext_pool(worker);
    let node = Keyring::clone(pool.keys());
    let pool_ms = |n: u64| 10_000 + n * 100; // synthetic timeline clear of windows
    let _ = pool.dispatch(seal(mail_meta("sched", "flaky-1"), b"body", &node));
    for n in 0..2 {
        let claim = pool
            .claim_due(pool_ms(n), 1_700_000_000)
            .pop()
            .unwrap()
            .claim;
        let _ = pool.fail(
            claim,
            &JobFailure::transient("down"),
            1_700_000_000,
            pool_ms(n),
        );
    }
    assert!(
        pool.take_events()
            .iter()
            .any(|e| matches!(e, WorkerEvent::BreakerOpened { .. }))
    );
    // probe granted past the window; the probe fails → open again
    let _ = pool.dispatch(seal(mail_meta("sched", "flaky-2"), b"body", &node));
    let claim = pool
        .claim_due(pool_ms(2), 1_700_000_000)
        .pop()
        .unwrap()
        .claim;
    let _ = pool.fail(
        claim,
        &JobFailure::transient("down"),
        1_700_000_000,
        pool_ms(3),
    );
    let events = pool.take_events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, WorkerEvent::BreakerOpened { .. })),
        "{events:?}"
    );
    assert!(
        pool.claim_due(pool_ms(3), 1_700_000_000).is_empty(),
        "the open rung refuses after the failed probe"
    );
}

// ── graceful drain ──────────────────────────────────────────────────────────

#[test]
fn graceful_drain_returns_the_sealed_remainder_and_closes_dispatch() {
    let pool = plaintext_pool(mail_worker());
    let node = Keyring::clone(pool.keys());
    // 3 jobs, 2 permits: two claim, one stays queued
    let _ = pool.dispatch(seal(mail_meta("sched", "queued-1"), b"one", &node));
    let _ = pool.dispatch(seal(mail_meta("sched", "queued-2"), b"two", &node));
    let _ = pool.dispatch(seal(mail_meta("sched", "queued-3"), b"three", &node));
    let claims = pool.claim_due(0, 1_700_000_000);
    assert_eq!(claims.len(), 2, "bounded concurrency holds the third");
    let _ = pool.complete(claims[0].claim.clone(), 1_700_000_010);
    // shutdown: dispatch closes, claims stop
    assert!(!pool.is_shutting_down());
    pool.shutdown();
    assert!(pool.is_shutting_down());
    let err = pool
        .dispatch(seal(mail_meta("sched", "late"), b"body", &node))
        .unwrap_err();
    assert!(matches!(err, WorkerDispatchError::ShuttingDown));
    assert!(
        pool.claim_due(9_999, 1_700_000_000).is_empty(),
        "a closed pool claims nothing"
    );
    // the in-flight reservation still resolves normally (graceful, not abort)
    let _ = pool.complete(claims[1].claim.clone(), 1_700_000_020);
    assert_eq!(pool.metrics().completed_total, 2);
    // the sealed remainder comes back; dedupe keys are released for replay
    let pending = pool.take_pending();
    assert_eq!(pending.len(), 1, "one enqueued job returned");
    assert_eq!(pending[0].meta.job_id.as_str(), "queued-3");
    let opened = pending[0].open(&node).unwrap();
    assert_eq!(
        opened.payload, b"three",
        "the at-rest envelope is still sealed and openable"
    );
    let residue = pending[0].to_canonical_bytes();
    assert!(
        !residue.windows(b"three".len()).any(|w| w == b"three"),
        "drain residue is SEALED, not opened"
    );
    // the SAME node's fresh pool accepts the residue: durable replay
    let mut registry = WorkerRegistry::new();
    registry.register(mail_worker()).unwrap();
    let other = WorkerPool::new(
        config(WorkerTransport::NamedPlaintextLocal),
        registry,
        Arc::new(node.clone()),
        Arc::new(NoopGenerations),
    )
    .unwrap();
    assert!(matches!(
        other.dispatch(pending[0].clone()),
        Ok(DispatchOutcome::Accepted { .. })
    ));
    let reopened = other
        .claim_due(0, 1_700_000_100)
        .pop()
        .map(|r| r.job.open(&node).unwrap().payload)
        .unwrap();
    assert_eq!(
        reopened, b"three",
        "the replayed job opens on the same node keys"
    );
}

// ── registry: the misconfiguration gate ────────────────────────────────────

struct SecondMailWorker;

#[async_trait::async_trait]
impl Worker for SecondMailWorker {
    fn name(&self) -> &str {
        "second-mail"
    }
    fn topics(&self) -> Vec<JobTopic> {
        vec![JobTopic::Mail]
    }
    async fn handle(&self, _j: &SealedJob, _c: &WorkerCx) -> Result<(), JobFailure> {
        Ok(())
    }
}

struct DeadLetterWorker;

#[async_trait::async_trait]
impl Worker for DeadLetterWorker {
    fn name(&self) -> &str {
        "dl-worker"
    }
    fn topics(&self) -> Vec<JobTopic> {
        vec![JobTopic::DeadLetter]
    }
    async fn handle(&self, _j: &SealedJob, _c: &WorkerCx) -> Result<(), JobFailure> {
        Ok(())
    }
}

#[test]
fn registry_misconfiguration_fails_at_build_time_never_at_dispatch() {
    let mut registry = WorkerRegistry::new();
    // malformed names, empty topic lists, repeated topics, reserved lanes
    struct NoTopicsWorker;
    #[async_trait::async_trait]
    impl Worker for NoTopicsWorker {
        fn name(&self) -> &str {
            "no-topics"
        }
        fn topics(&self) -> Vec<JobTopic> {
            Vec::new()
        }
        async fn handle(&self, _j: &SealedJob, _c: &WorkerCx) -> Result<(), JobFailure> {
            Ok(())
        }
    }
    assert!(matches!(
        registry.register(Arc::new(NoTopicsWorker)),
        Err(RegistryError::NoTopics { .. })
    ));
    registry.register(Arc::new(MailWorker)).unwrap();
    assert!(matches!(
        registry.register(Arc::new(SecondMailWorker)),
        Err(RegistryError::DuplicateTopic { .. })
    ));
    assert!(matches!(
        registry.register(Arc::new(DeadLetterWorker)),
        Err(RegistryError::ReservedTopic { .. })
    ));
    // the same name twice is a duplicate
    assert!(matches!(
        registry.register(Arc::new(MailWorker)),
        Err(RegistryError::DuplicateName(_))
    ));
    // distinct name + distinct topic registers
    struct ExportWorker;
    #[async_trait::async_trait]
    impl Worker for ExportWorker {
        fn name(&self) -> &str {
            "export-worker"
        }
        fn topics(&self) -> Vec<JobTopic> {
            vec![JobTopic::Export(daf_messaging::worker::ShardId::new(0))]
        }
        async fn handle(&self, _j: &SealedJob, _c: &WorkerCx) -> Result<(), JobFailure> {
            Ok(())
        }
    }
    assert!(registry.register(Arc::new(ExportWorker)).is_ok());
    assert_eq!(registry.len(), 2);
}

#[test]
fn the_pool_refuses_an_incomplete_policy_loudly() {
    let bad = config(WorkerTransport::NamedPlaintextLocal);
    let bad_attempts = WorkerPoolConfig {
        max_attempts: 0,
        ..bad.clone()
    };
    let no_concurrency = WorkerPoolConfig {
        max_concurrent_jobs: 0,
        ..bad
    };
    for pool_cfg in [bad_attempts, no_concurrency] {
        let mut registry = WorkerRegistry::new();
        registry.register(mail_worker()).unwrap();
        let err = WorkerPool::new(
            pool_cfg,
            registry,
            Arc::new(keys("pool-node")),
            Arc::new(NoopGenerations),
        );
        assert!(err.is_err(), "the policy is policy-sized, never ambient");
    }
}
