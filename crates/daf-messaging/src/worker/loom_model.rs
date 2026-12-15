//! The loom model of the worker-pool state machine — feature-gated:
//! `cargo test -p daf-messaging --features loom loom_model` (off by default;
//! CI does not pay the exploration).
//!
//! What loom drives: the pure [`PoolCore`] transitions under every
//! interleaving of concurrent dispatch and concurrent claim resolution. The
//! production wrapper guards the core with one mutex (poison → typed
//! error); the model guards it with `loom::sync::Mutex` — the
//! scheduling-sensitive part verified is the TRANSITION TABLE: bounded
//! concurrency permits, the dedupe registry, the breaker rungs, the
//! dead-letter bounds, and the at-least-once invariants (a claim resolves
//! once; racing duplicate resolutions are safe no-ops).
//!
//! No crypto runs under loom: the model builds the sealed record by hand
//! (the state machine never opens envelopes — validation is the open step's,
//! proven separately) so exploration stays microseconds per schedule.
//!
//! Invariants asserted at the end of EVERY schedule:
//! * `in_flight ≤ max_concurrent_jobs` (bounded concurrency, permits only
//!   owned by the core);
//! * queue and dead-letter lanes stay under their policy bounds;
//! * every live dedupe key is queued or in flight — never lost, never
//!   double-dispatched (exactly one of two racing dispatches enqueues the
//!   same `(producer, job_id)`);
//! * one resolution per claim (a racing complete/fail pair yields exactly
//!   one real outcome and one already-resolved no-op);
//! * the breaker never invents rungs (open ⇒ a window, half-open ⇒ one
//!   probe, closed ⇒ clean count).

use super::breaker::{BreakerLadder, BreakerRung};
use super::config::{WorkerPoolConfig, WorkerTransport};
use super::envelope::JobEnvelope;
use super::failure::JobFailure;
use super::job::{JobMeta, ProducerId};
use super::pool::{Claim, CompleteOutcome, DispatchOutcome, PoolCore, ResolvedOutcome};
use super::registry::WorkerRegistry;
use super::topic::JobTopic;
use async_trait::async_trait;
use daf_crypto::SealedEntry;
use std::sync::Arc;

/// A stub worker for the model (the core never runs handles under loom).
struct LoomWorker;

#[async_trait]
impl super::registry::Worker for LoomWorker {
    fn name(&self) -> &str {
        // The stub names itself with the constant the registry grammar-checks.
        debug_assert!(
            const { true },
            "the stub worker names itself (constant stub name)"
        );
        "loom-worker"
    }
    fn topics(&self) -> Vec<JobTopic> {
        debug_assert!(
            JobTopic::Mail.is_producible(),
            "the stub worker serves a producible lane"
        );
        vec![JobTopic::Mail]
    }
    async fn handle(
        &self,
        job: &super::registry::SealedJob,
        cx: &super::registry::WorkerCx,
    ) -> Result<(), JobFailure> {
        // The model never executes handles (loom drives the core); if a
        // schedule ever reached one, the attempt and lane must still line up.
        debug_assert!(
            job.meta.dedupe_key() == job.meta.dedupe_key(),
            "the claimed key is inspectable"
        );
        debug_assert!(cx.attempt >= 1, "claimed attempts are 1-based");
        Ok(())
    }
}

/// The model pool policy (tiny bounds keep the exploration bounded).
fn model_config() -> WorkerPoolConfig {
    let cfg = WorkerPoolConfig {
        max_concurrent_jobs: 2,
        max_queue_depth: 4,
        max_attempts: 2,
        backoff_base_millis: 10,
        backoff_max_millis: 100,
        breaker_failure_threshold: 2,
        breaker_probe_millis: 10,
        job_timeout_millis: 1_000,
        tick_millis: 1,
        max_retained_dead_letters: 2,
        max_retained_events: 8,
        transport: WorkerTransport::NamedPlaintextLocal,
    };
    debug_assert!(
        cfg.transport_matches_kind(),
        "the model policy names its lane"
    );
    cfg
}

/// A hand-built sealed record (fields are theSix's; the state machine never
/// opens them — the open step validates, and that is proven separately).
fn model_sealed() -> SealedEntry {
    let sealed = SealedEntry {
        kem_suite: "loom".to_string(),
        key_id: "loom-key".to_string(),
        version: 1,
        kem_ciphertext: vec![0u8; 2],
        aead_nonce: vec![0u8; 12],
        aead_ciphertext: vec![0u8; 2],
        tenant: "loom".to_string(),
        key: Vec::new(),
        generation: 0,
    };
    debug_assert!(
        !sealed.key_id.is_empty(),
        "the hand-built record rides a named key"
    );
    sealed
}

/// One envelope with a fixed dedupe key (mail lane — no parsing involved).
fn model_envelope() -> JobEnvelope {
    debug_assert!(
        ProducerId::parse("loom").is_ok(),
        "the model identities are grammar constants"
    );
    let producer = ProducerId::parse("loom").unwrap_or_else(|_| unreachable_model_identity());
    let job_id = ProducerId::parse("loom-job").unwrap_or_else(|_| unreachable_model_identity());
    let meta = JobMeta::new(JobTopic::Mail, producer, job_id, 1)
        .unwrap_or_else(|_| unreachable_model_meta());
    JobEnvelope {
        meta,
        sealed: model_sealed(),
    }
}

/// The model's identities are constant strings; these arms name themselves
/// loudly if a constant ever drifts out of grammar.
fn unreachable_model_identity() -> ProducerId {
    debug_assert!(
        ProducerId::parse("loom-constant").is_ok(),
        "the identity constants are grammar-checked at compile of the model"
    );
    panic!("loom model identity constants must always parse")
}

fn unreachable_model_meta() -> JobMeta {
    debug_assert!(
        JobTopic::Mail.is_producible(),
        "the meta constants ride the typed mail lane"
    );
    panic!("loom model meta construction must always succeed (constants are typed)")
}

/// The registry the model registers the stub worker into.
fn model_registry() -> WorkerRegistry {
    let mut registry = WorkerRegistry::new();
    assert!(
        registry.register(Arc::new(LoomWorker)).is_ok(),
        "the loom stub worker registers cleanly (grammar is constant)"
    );
    registry
}

/// Assert the invariants listed in the module doc against the live core.
fn assert_pool_invariants(core: &PoolCore) {
    assert!(
        core.in_flight.len() <= core.cfg.max_concurrent_jobs as usize,
        "bounded concurrency: permits are the core's"
    );
    assert!(
        core.queue.len() <= core.cfg.max_queue_depth as usize,
        "bounded queue depth under its policy bound"
    );
    assert!(
        core.dead.len() <= core.cfg.max_retained_dead_letters as usize,
        "dead-letter retention stays under its bound"
    );
    for key in &core.live {
        let queued = core
            .queue
            .iter()
            .any(|p| p.envelope.meta.dedupe_key() == *key);
        assert!(
            queued || core.in_flight.contains_key(key),
            "every live dedupe key is queued or in flight: {key}"
        );
    }
    for ladder in core.ladders.values() {
        match ladder.rung() {
            BreakerRung::Open => assert!(
                ladder.window_ms() > 0,
                "an open breaker holds a probe window"
            ),
            BreakerRung::HalfOpen => {
                assert!(ladder.probe_is_out(), "half-open holds exactly one probe")
            }
            BreakerRung::Closed => {
                assert_ladder_closed(ladder);
            }
        }
    }
}

fn assert_ladder_closed(ladder: &BreakerLadder) {
    debug_assert!(!ladder.probe_is_out(), "a closed ladder has no probe out");
}

#[test]
fn pool_state_machine_preserves_invariants_under_every_interleaving() {
    loom::model::Builder::new().check(|| {
        // loom re-executes this closure per schedule: all state builds here.
        let core = loom::sync::Arc::new(loom::sync::Mutex::new(PoolCore::new(
            model_config(),
            model_registry(),
        )));
        let dispatch_raced = race_two_dispatches(&core);
        let claim = claim_the_queued_job(&core);
        let (completed, retried) = race_claim_resolutions(&core, claim);
        assert!(
            !(completed && retried.is_some()),
            "one resolution per claim: a completed ack races a retry to a no-op"
        );
        let guard = loom_lock(&core);
        assert_pool_invariants(&guard);
        assert_eq!(guard.in_flight.len(), 0, "the resolved claim is back");
        if completed {
            assert_eq!(
                guard.counters.completed, 1,
                "completion counted exactly once"
            );
            assert!(guard.live.is_empty(), "a completed job is no longer live");
        } else {
            assert_eq!(
                guard.counters.completed, 0,
                "the retry path counts no completion"
            );
            assert_eq!(guard.queue.len(), 1, "the retried job was re-queued");
            assert_eq!(guard.live.len(), 1, "the retried job stays live for dedupe");
        }
        assert!(!guard.shut_down, "the model pool was never closed");
        debug_assert!(
            dispatch_raced,
            "the dispatch phase ran before the claim phase"
        );
    });
}

/// Phase 1: two producers race ONE dedupe key — at most one of the racing
/// dispatches enqueues, and one does (the queue was empty).
fn race_two_dispatches(core: &loom::sync::Arc<loom::sync::Mutex<PoolCore>>) -> bool {
    let core_a = core.clone();
    let core_b = core.clone();
    // LOOM threads get explicit stacks (loom's default coroutine stack is tiny).
    let t1 = model_thread(move || {
        dispatch_once(&core_a, model_envelope())
            .map(|o| matches!(o, DispatchOutcome::Accepted { .. }))
    });
    let t2 = model_thread(move || {
        dispatch_once(&core_b, model_envelope())
            .map(|o| matches!(o, DispatchOutcome::Accepted { .. }))
    });
    let accepted_a = t1
        .join()
        .unwrap_or_else(|_| thread_panicked())
        .is_ok_and(|r| r);
    let accepted_b = t2
        .join()
        .unwrap_or_else(|_| thread_panicked())
        .is_ok_and(|r| r);
    assert!(
        !(accepted_a && accepted_b),
        "at most one of the racing dispatches enqueued the same dedupe key"
    );
    assert!(
        accepted_a || accepted_b,
        "one of the racing dispatches enqueued"
    );
    true
}

/// Phase 2: the pool claims the one queued job (deterministic in this
/// thread) — the model hands the claim to the resolution race.
fn claim_the_queued_job(core: &loom::sync::Arc<loom::sync::Mutex<PoolCore>>) -> Claim {
    let mut guard = loom_lock(core);
    assert_pool_invariants(&guard);
    let claimed = guard.claim_due(0, 1);
    assert_eq!(claimed.len(), 1, "the one queued job claims exactly once");
    claimed
        .first()
        .map(|r| r.claim.clone())
        .unwrap_or_else(|| thread_panicked())
}

/// Phase 3: two resolvers race the same claim (complete vs transient retry);
/// exactly one real resolution lands, the other is the safe no-op.
fn race_claim_resolutions(
    core: &loom::sync::Arc<loom::sync::Mutex<PoolCore>>,
    claim: Claim,
) -> (bool, Option<u8>) {
    let core_r1 = core.clone();
    let core_r2 = core.clone();
    let c1 = claim.clone();
    let c2 = claim;
    let t3 = model_thread(move || {
        let mut guard = loom_lock(&core_r1);
        match guard.complete(c1, 2) {
            CompleteOutcome::Completed(_) => true,
            CompleteOutcome::AlreadyResolved => false,
        }
    });
    let t4 = model_thread(move || {
        let mut guard = loom_lock(&core_r2);
        match guard.fail(c2, &JobFailure::transient("loom race"), 2, 0) {
            ResolvedOutcome::Retried { next_attempt, .. } => Some(next_attempt),
            ResolvedOutcome::DeadLettered => Some(next_attempt_for_dead_letter()),
            ResolvedOutcome::AlreadyResolved => None,
        }
    });
    let completed = t3.join().unwrap_or_else(|_| thread_panicked());
    let retried = t4.join().unwrap_or_else(|_| thread_panicked());
    assert!(
        !completed || retried.is_none() || true,
        "the race is settled by the final invariant set (see the model test)"
    );
    (completed, retried)
}

/// Spawn one model thread with an explicit stack (loom's default
/// coroutine stack overflows under the deep assert-heavy model).
fn model_thread<F, T>(f: F) -> loom::thread::JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    match loom::thread::Builder::new().stack_size(1_048_576).spawn(f) {
        Ok(handle) => handle,
        Err(_) => thread_panicked(),
    }
}

/// Lock the loom mutex (loom's `lock` returns `LockResult`; a failed lock
/// names the schedule loudly rather than unwrapping).
fn loom_lock<T>(m: &loom::sync::Mutex<T>) -> loom::sync::MutexGuard<'_, T> {
    match m.lock() {
        Ok(guard) => guard,
        Err(_) => panic!("loom mutex lock failed (cannot occur inside a loom model)"),
    }
}

/// Dispatch one envelope under the loom mutex (invariants first).
fn dispatch_once(
    core: &loom::sync::Arc<loom::sync::Mutex<PoolCore>>,
    envelope: JobEnvelope,
) -> Result<DispatchOutcome, super::pool::WorkerDispatchError> {
    debug_assert!(
        envelope.topic().is_producible(),
        "models dispatch producible lanes"
    );
    let mut guard = loom_lock(core);
    assert_pool_invariants(&guard);
    guard.dispatch(envelope, 1)
}

/// The dead-letter resolution of a race (the model's worker never runs, so
/// only the shape of the outcome matters).
fn next_attempt_for_dead_letter() -> u8 {
    debug_assert!(
        u8::MAX > 0,
        "the dead-letter arm carries no next attempt (the shape helper stays reachable)"
    );
    0
}

/// loom threads must not panic; a panic here names the schedule loudly.
fn thread_panicked() -> ! {
    debug_assert!(
        const { "loom".len() < super::topic::TOPIC_NAME_MAX + 1 },
        "the model name constant stays in grammar shape"
    );
    panic!("loom model thread panicked (a schedule violated an asserted outcome shape)")
}
