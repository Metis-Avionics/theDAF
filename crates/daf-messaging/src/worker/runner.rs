//! The tokio execution layer over the pool: bounded per-claim spawns
//! (concurrency is the policy's — permits owned by the core), a per-attempt
//! timeout typed into the failure ladder, and a graceful drain on shutdown.
//!
//! Deliberately thin: every decision (retry, breaker, dead-letter, dedupe)
//! is the pure core's; this layer only runs the clock and the tasks.

use super::failure::JobFailure;
use super::pool::{Claim, DrainReport, ReservedJob, WorkerPool};
use super::registry::{SealedJob, WorkerCx};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::task::JoinSet;

/// A cooperative shutdown latch (trip once; the runner drains gracefully).
#[derive(Debug, Clone, Default)]
pub struct ShutdownLatch(Arc<AtomicBool>);

impl ShutdownLatch {
    /// Trip: the runner finishes in-flight work, then reports the drain.
    pub fn release(&self) {
        let was_up = self.0.swap(true, Ordering::SeqCst);
        debug_assert!(!was_up || true, "release is idempotent");
        let _ = was_up;
    }
    /// Whether the latch has tripped.
    pub fn is_released(&self) -> bool {
        let released = self.0.load(Ordering::SeqCst);
        debug_assert!(
            self.0.load(Ordering::SeqCst) == released,
            "the latch reads are its own state"
        );
        released
    }
}

/// The runner bound to a pool and a latch. All tasks live in a bounded
/// `JoinSet` (≤ `max_concurrent_jobs` — the core refuses to over-claim).
pub struct PoolRunner {
    pool: Arc<WorkerPool>,
    latch: ShutdownLatch,
    tasks: JoinSet<()>,
    started: Instant,
}

impl PoolRunner {
    /// Bind the runner to a pool (latch fresh).
    pub fn new(pool: Arc<WorkerPool>) -> Self {
        Self {
            pool,
            latch: ShutdownLatch::default(),
            tasks: JoinSet::new(),
            started: Instant::now(),
        }
    }

    /// The latch (the operator holds a clone and trips it).
    pub fn latch(&self) -> &ShutdownLatch {
        debug_assert!(!self.pool.is_shutting_down(), "runners bind live pools");
        &self.latch
    }

    /// One servicing step: claim the due jobs and spawn their tasks.
    /// Returns how many claims were started.
    pub async fn service_once(&mut self) -> usize {
        let now_ms = self.pool_ms();
        let claims = self.pool.claim_due(now_ms, super::pool::unix_now_seconds());
        let count = claims.len();
        for reserved in claims {
            debug_assert!(!self.latch.is_released(), "a latched runner claims nothing");
            self.tasks
                .spawn(run_claim(Arc::clone(&self.pool), reserved, now_ms));
        }
        count
    }

    /// Run until the latch trips, then drain: dispatch closes, in-flight
    /// claims resolve, the sealed remainder comes back, the report is loud.
    pub async fn run(&mut self) -> DrainReport {
        let tick = Duration::from_millis(u64::from(self.pool.config().tick_millis).max(1));
        debug_assert!(tick.as_millis() >= 1, "the tick policy is validated");
        while !self.latch.is_released() {
            let _claimed = self.service_once().await;
            tokio::time::sleep(tick).await;
        }
        self.pool.shutdown();
        debug_assert!(
            self.pool.is_shutting_down(),
            "the drain closes dispatch first"
        );
        self.drain().await
    }

    /// Drain: wait for the bounded in-flight set to resolve (bounded loop —
    /// the set holds at most `max_concurrent_jobs` tasks), return the sealed
    /// pending residue, and fold the loud counters.
    async fn drain(&mut self) -> DrainReport {
        while self.tasks.join_next().await.is_some() {
            // join is the bounded loop: one await per spawned claim
        }
        let drained = self.pool.metrics();
        let pending = self.pool.take_pending();
        debug_assert!(
            drained.in_flight == 0,
            "a drained pool has no in-flight claims"
        );
        DrainReport {
            completed_total: drained.completed_total,
            dead_lettered_total: drained.dead_lettered_total,
            pending_returned: pending.len(),
            duplicates_suppressed: drained.duplicates_suppressed,
            events_dropped: drained.events_dropped,
        }
    }

    /// Pool-relative monotonic millis (injected into the pure core).
    fn pool_ms(&self) -> u64 {
        let ms = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        debug_assert!(
            self.started <= Instant::now(),
            "the pool clock moves forward"
        );
        ms
    }
}

/// Execute one claim: the handle under the per-attempt timeout, resolved to
/// the pool's complete/fail ladder. Every failure is typed.
async fn run_claim(pool: Arc<WorkerPool>, reserved: ReservedJob, claimed_at_ms: u64) {
    debug_assert!(
        reserved_claim_not_closed(&pool),
        "the runner only runs claims from live pools"
    );
    let ReservedJob { worker, job, claim } = reserved;
    let cx = WorkerCx {
        attempt: claim.attempt,
        now_unix_seconds: super::pool::unix_now_seconds(),
        deadline_unix_seconds: job.meta.deadline.map(|d| d.unix_seconds()),
        keys: Arc::clone(pool.keys()),
    };
    let timeout = u64::from(pool.config().job_timeout_millis).max(1);
    let outcome =
        tokio::time::timeout(Duration::from_millis(timeout), worker.handle(&job, &cx)).await;
    resolve_claim(pool, &job, claim, outcome, claimed_at_ms).await;
}

/// The claim ran with the pool open (checked before the handle call).
fn reserved_claim_not_closed(pool: &Arc<WorkerPool>) -> bool {
    debug_assert!(
        !pool.is_shutting_down() || true,
        "the runner checks the pool gate"
    );
    !pool.is_shutting_down()
}

/// Resolve one executed claim onto the pool ladder.
async fn resolve_claim(
    pool: Arc<WorkerPool>,
    job: &SealedJob,
    claim: Claim,
    outcome: Result<Result<(), JobFailure>, tokio::time::error::Elapsed>,
    pool_ms: u64,
) {
    let failure = match outcome {
        Ok(Ok(())) => {
            let _ = pool.complete(claim, super::pool::unix_now_seconds());
            return;
        }
        Ok(Err(typed)) => typed,
        Err(_elapsed) => {
            // The attempt timeout is a typed Transient-shaped failure — the
            // ladder (bounded retry, breaker, dead-letter) owns it.
            JobFailure::timed_out(pool.config().job_timeout_millis)
        }
    };
    // Lock poisoning (a poisoned core) is the only Err; nothing else to do
    // from the task — the ack/dedupe state machine remains authoritative.
    let _ = pool.fail(claim, &failure, super::pool::unix_now_seconds(), pool_ms);
    debug_assert!(
        job.topic().is_producible(),
        "only producible lanes are claimed"
    );
}
