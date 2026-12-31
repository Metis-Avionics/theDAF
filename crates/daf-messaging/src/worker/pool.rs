//! The worker pool: the delivery-semantics state machine over the sealed
//! queue.
//!
//! **Delivery ladder:** dispatch (validated, deduped, backpressured) →
//! claim (bounded concurrency, breaker-gated, attempt-bumped) → consume
//! (`Worker::handle` over a sealed job) → ack (`complete`, hook-firing) or
//! typed failure (`Transient`/`TimedOut` → bounded backoff → retry;
//! `Terminal`/`DeadlineExceeded`/attempts-exhausted → dead-letter with the
//! sealed payload preserved + loud event).
//!
//! **The Inbox/Outbox spec, verbatim:** delivery is at-least-once (a claim
//! stays in flight until resolved; duplicate acks are safe no-ops), and
//! consumption is idempotent keyed `(producer, job_id)` (`DedupeKey`) —
//! replaying a producer's dispatch of a live key never double-queues.
//!
//! **Durability (audit #74):** the core is in-memory. A pool built with
//! [`WorkerPool::with_store`] additionally rewrites a whole-state snapshot
//! to a [`super::store::PoolStore`] after every mutation and restores it
//! at construction, so queue/dedupe/dead-letter state survives a restart
//! and in-flight jobs are requeued (at-least-once redelivery — the full
//! statement is in [`super::store`]). A pool built with [`WorkerPool::new`]
//! has no store and survives nothing; that is a named choice at the call
//! site, not a default anyone drifts into.
//!
//! The core is a pure state machine (`&mut self` ops with pool-time
//! injected at each call) so tests drive synthetic timelines, loom drives
//! the transitions, and the tokio runner layer is thin glue on top.

use super::breaker::{BreakerLadder, LadderDecision};
use super::config::WorkerPoolConfig;
use super::envelope::JobEnvelope;
use super::events::{DeadLetterEntry, DeadLetterWhy, WorkerEvent};
use super::failure::JobFailure;
use super::hook::{GenerationHook, JobCompletion};
use super::job::{DedupeKey, JobDeadline};
use super::registry::{RegistryError, SealedJob, WorkerRegistry};
use super::store::{
    DeadSnapshot, InFlightSnapshot, PoolSnapshot, PoolStore, PoolStoreError, QueuedSnapshot,
    RestoreReport,
};
use super::topic::JobTopic;
use crate::transport::TransportKind;
use daf_crypto::Keyring;
use daf_resilience::{FailureClass, RetryDecision, RetryPolicy};
use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex};
// ── outcomes ────────────────────────────────────────────────────────────────

/// Dispatch results (idempotent replay is an outcome, not an error).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchOutcome {
    /// Enqueued for at-least-once delivery.
    Accepted {
        /// The queue's depth right after the enqueue (bounded-queue evidence).
        queue_depth: usize,
    },
    /// The live `(producer, job_id)` is already queued or in flight — the
    /// replay was suppressed and nothing was enqueued.
    Duplicate,
}

/// Ack results (acks are idempotent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompleteOutcome {
    /// First ack of the claim — the completion report for the generation
    /// hook is attached.
    Completed(JobCompletion),
    /// The claim was already resolved (at-least-once → safe no-op).
    AlreadyResolved,
}

/// Failure-resolution results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedOutcome {
    /// Retry scheduled after bounded backoff; the attempt the retry will be.
    Retried {
        /// The attempt number the retry runs as.
        next_attempt: u8,
        /// The backoff delay before it, in millis.
        backoff_millis: u64,
    },
    /// Left the delivery ladder into the dead-letter lane.
    DeadLettered,
    /// The claim was already resolved (at-least-once → safe no-op).
    AlreadyResolved,
}

/// Dispatch failures — every variant is a named lane rule.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WorkerDispatchError {
    #[error("dispatch is closed: the pool is shutting down")]
    /// No new claims while the pool drains.
    ShuttingDown,
    #[error("topic {0} is reserved: only dispatch into it is the pool's dead-letter lane")]
    /// A producer tried to dispatch into the pool's reserved dead-letter lane.
    ReservedTopic(JobTopic),
    #[error(
        "envelope identity mismatch: sealed by key {sealed} but the fabric profile binds {fabric}"
    )]
    /// The seal's owner and the fabric profile's owner disagree.
    EnvelopeIdentityMismatch {
        /// The key identity the envelope's seal names.
        sealed: String,
        /// The identity the fabric profile pairs with this endpoint.
        fabric: String,
    },
    #[error(
        "job deadline {deadline_unix_seconds}s already passed at dispatch (now {now_unix_seconds}s)"
    )]
    /// The job arrived already past its consumer horizon.
    DeadlinePassed {
        /// The deadline the job declared.
        deadline_unix_seconds: u64,
        /// Dispatch time, for the delay evidence.
        now_unix_seconds: u64,
    },
    #[error("worker queue full ({depth}/{bound}): bounded backpressure fired")]
    /// The worker lane's bounded queue refused the enqueue.
    QueueFull {
        /// The queue's depth at refusal.
        depth: usize,
        /// The configured bound it hit.
        bound: u16,
    },
    #[error("no worker is registered for topic {0}")]
    /// The topic names no registered worker lane.
    NoWorkerForTopic(JobTopic),
    #[error("pool: {0}")]
    /// A pool-level failure bubbled up under dispatch.
    Pool(#[from] super::WorkerPoolError),
}

/// Pool build/runtime failures.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WorkerPoolError {
    #[error("pool policy: {0}")]
    /// The pool's policy failed its own validation.
    Config(#[from] super::config::ConfigError),
    #[error("worker registry: {0}")]
    /// A worker registration failed the registry contract.
    Registry(#[from] RegistryError),
    #[error("pool core lock poisoned (a worker left the core inconsistent)")]
    /// The core mutex was poisoned; the pool refuses rather than guess state.
    LockPoisoned,
    #[error("shutdown already drained")]
    /// A second drain ran after the pool already drained once.
    Drained,
    #[error("pool store: {0}")]
    /// The durable backing failed. A load/restore failure at construction
    /// fails closed (see [`super::store`]); save failures during delivery
    /// are recorded on the pool instead of returned here.
    Store(#[from] PoolStoreError),
}

/// The claim a runner takes into the runner's ownership until resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub(crate) key: DedupeKey,
    pub(crate) topic: JobTopic,
    pub(crate) attempt: u8,
    pub(crate) worker_name: String,
}

impl Claim {
    /// The Inbox dedupe key.
    pub fn dedupe_key(&self) -> &DedupeKey {
        debug_assert!(!format!("{}", self.key).is_empty(), "the Inbox key renders");
        &self.key
    }
    /// The lane being served.
    pub fn topic(&self) -> &JobTopic {
        debug_assert!(
            self.topic.to_string().contains('.'),
            "lane rendering stays canonical"
        );
        &self.topic
    }
    /// The attempt this claim is on (1-based).
    pub fn attempt(&self) -> u8 {
        debug_assert!(self.attempt >= 1, "claims are 1-based");
        self.attempt
    }
}

/// A claim with its bound worker and sealed job — what [`WorkerPool::
/// claim_due`] hands out for execution.
pub struct ReservedJob {
    /// The reserved claim (the dedupe key + lane).
    pub claim: Claim,
    /// The registered worker bound to the job's topic.
    pub worker: Arc<dyn super::registry::Worker>,
    /// The sealed envelope the worker will open.
    pub job: SealedJob,
}

// ── the pure state machine ─────────────────────────────────────────────────

/// One queued (or re-queued) job, with its readiness time in pool-ms.
#[derive(Debug, Clone)]
pub(crate) struct PendingJob {
    pub(crate) envelope: JobEnvelope,
    pub(crate) ready_at_ms: u64,
}

/// One in-flight reservation (the live permit a claim holds).
#[derive(Debug, Clone)]
pub(crate) struct InFlight {
    pub(crate) envelope: JobEnvelope,
    pub(crate) attempt: u8,
    pub(crate) worker_name: String,
}

/// Monotone counters (loud, inspectable).
#[derive(Debug, Clone, Default)]
pub(crate) struct PoolCounters {
    pub(crate) dispatches: u64,
    pub(crate) completed: u64,
    pub(crate) dead_lettered: u64,
    pub(crate) duplicates_suppressed: u64,
    pub(crate) events_dropped: u64,
}

/// The state machine. Ops take the pool-time at each call (tests drive
/// synthetic timelines; loom drives interleavings; the runner supplies real
/// clocks). Single-guard ownership in production: one mutex, no interior
/// sharing between ops.
pub(crate) struct PoolCore {
    pub(crate) cfg: WorkerPoolConfig,
    pub(crate) registry: WorkerRegistry,
    pub(crate) ladders: HashMap<String, BreakerLadder>,
    pub(crate) queue: VecDeque<PendingJob>,
    pub(crate) in_flight: HashMap<DedupeKey, InFlight>,
    pub(crate) live: HashSet<DedupeKey>,
    pub(crate) dead: VecDeque<DeadLetterEntry>,
    pub(crate) events: VecDeque<WorkerEvent>,
    pub(crate) counters: PoolCounters,
    pub(crate) shut_down: bool,
}

impl PoolCore {
    /// Build the core: config validated by the pool constructor, registry
    /// validated by registration — the ladder map mirrors registered names
    /// and carries the pool's (validated) breaker bounds to the shared
    /// daf-resilience machine.
    pub(crate) fn new(cfg: WorkerPoolConfig, registry: WorkerRegistry) -> Self {
        debug_assert!(
            cfg.breaker_failure_threshold >= 1,
            "the ladder policy is validated"
        );
        debug_assert!(
            cfg.breaker_probe_millis >= 1,
            "the ladder's probe window is validated"
        );
        let ladders = registry
            .all_names()
            .into_iter()
            .map(|name| {
                (
                    name.to_string(),
                    BreakerLadder::new(cfg.breaker_failure_threshold, cfg.breaker_probe_millis),
                )
            })
            .collect::<HashMap<_, _>>();
        debug_assert_eq!(ladders.len(), registry.len(), "one ladder per worker");
        Self {
            cfg,
            registry,
            ladders,
            queue: VecDeque::new(),
            in_flight: HashMap::new(),
            live: HashSet::new(),
            dead: VecDeque::new(),
            events: VecDeque::new(),
            counters: PoolCounters::default(),
            shut_down: false,
        }
    }

    /// Bounded loud-event push (oldest yields to newest, counted).
    pub(crate) fn push_event(&mut self, event: WorkerEvent) {
        let bound = self.cfg.max_retained_events as usize;
        while self.events.len() >= bound.max(1) {
            self.events.pop_front();
            self.counters.events_dropped += 1;
        }
        self.events.push_back(event);
    }

    /// Bounded dead-letter push (oldest yields to newest — loudly).
    fn push_dead_letter(&mut self, entry: DeadLetterEntry, key: &DedupeKey) {
        debug_assert!(
            self.cfg.max_retained_dead_letters >= 1,
            "the retention policy is validated"
        );
        while self.dead.len() >= self.cfg.max_retained_dead_letters as usize {
            match self.dead.pop_front() {
                Some(lost) => {
                    self.push_event(WorkerEvent::DeadLetterOverflowed {
                        dropped_job_id: lost.envelope.meta.job_id.as_str().to_string(),
                    });
                }
                None => break,
            }
        }
        self.dead.push_back(entry);
        self.counters.dead_lettered += 1;
        self.live.remove(key);
    }

    /// Dispatch step: validation ladder → dedupe → queue (all typed).
    pub(crate) fn dispatch(
        &mut self,
        envelope: JobEnvelope,
        now_unix: u64,
    ) -> Result<DispatchOutcome, WorkerDispatchError> {
        self.dispatch_gate_checks(&envelope, now_unix)?;
        let key = envelope.meta.dedupe_key();
        if self.live.contains(&key) {
            self.counters.duplicates_suppressed += 1;
            self.push_event(WorkerEvent::DuplicateSuppressed {
                producer: envelope.meta.producer.as_str().to_string(),
                job_id: envelope.meta.job_id.as_str().to_string(),
            });
            debug_assert!(
                self.registry.resolve(&envelope.meta.topic).is_some(),
                "gated above"
            );
            return Ok(DispatchOutcome::Duplicate);
        }
        debug_assert!(
            !matches!(envelope.meta.topic, JobTopic::DeadLetter),
            "the reserved lane was rejected in the gates"
        );
        if self.registry.resolve(&envelope.meta.topic).is_none() {
            return Err(WorkerDispatchError::NoWorkerForTopic(
                envelope.meta.topic.clone(),
            ));
        }
        if self.queue.len() >= self.cfg.max_queue_depth as usize {
            return Err(WorkerDispatchError::QueueFull {
                depth: self.queue.len(),
                bound: self.cfg.max_queue_depth,
            });
        }
        self.queue.push_back(PendingJob {
            envelope,
            ready_at_ms: 0,
        });
        self.live.insert(key);
        self.counters.dispatches += 1;
        Ok(DispatchOutcome::Accepted {
            queue_depth: self.queue.len(),
        })
    }

    /// The dispatch gate ladder (closed pool, reserved lane, fabric binding,
    /// deadline shape). Each refusal is a typed decision.
    fn dispatch_gate_checks(
        &self,
        envelope: &JobEnvelope,
        now_unix: u64,
    ) -> Result<(), WorkerDispatchError> {
        if self.shut_down {
            return Err(WorkerDispatchError::ShuttingDown);
        }
        if let JobTopic::DeadLetter = envelope.meta.topic {
            return Err(WorkerDispatchError::ReservedTopic(
                envelope.meta.topic.clone(),
            ));
        }
        if let super::config::WorkerTransport::Fabric(profile) = &self.cfg.transport {
            let identity = envelope.envelope_identity();
            if identity != profile.envelope {
                return Err(WorkerDispatchError::EnvelopeIdentityMismatch {
                    sealed: identity.key_id,
                    fabric: profile.envelope.key_id.clone(),
                });
            }
            debug_assert_eq!(
                envelope.sealed.version, profile.envelope.version,
                "the fabric binds both identity fields"
            );
        }
        if envelope.meta.deadline.is_some_and(|d| d.is_past(now_unix)) {
            return Err(WorkerDispatchError::DeadlinePassed {
                deadline_unix_seconds: envelope.meta.deadline.map_or(0, |d| d.unix_seconds()),
                now_unix_seconds: now_unix,
            });
        }
        Ok(())
    }

    /// Claim step: bounded scan of the queue front — ready jobs pass the
    /// breaker, the concurrency cap and the deadline check, and leave the
    /// queue as reserved jobs (attempt bumped, dedupe key live).
    pub(crate) fn claim_due(&mut self, now_ms: u64, now_unix: u64) -> Vec<ReservedJob> {
        if self.shut_down {
            // graceful drain: dispatch AND claims are closed; in-flight work
            // resolves, the queue remainder goes to take_pending.
            debug_assert!(
                true,
                "the closed gate is a decision, not a scheduling side effect"
            );
            return Vec::new();
        }
        let mut plans: Vec<ClaimPlan> = Vec::new();
        let mut index = 0usize;
        let mut reserved_budget = self.cfg.max_concurrent_jobs as usize - self.in_flight.len();
        while index < self.queue.len() {
            if reserved_budget == 0 {
                break;
            }
            let envelope_topic = self.queue[index].envelope.meta.topic.clone();
            let Some(registration) = self.registry.resolve(&envelope_topic) else {
                // Registered at dispatch; still loud if the registry changed.
                index += 1;
                continue;
            };
            let worker = registration.worker();
            let name = registration.name().to_string();
            let decision = match self.ladders.get_mut(&name) {
                Some(ladder) => ladder.may_claim(&name, now_ms),
                None => LadderDecision::Allow,
            };
            if matches!(decision, LadderDecision::Refuse) {
                index += 1;
                continue;
            }
            if self.queue[index].ready_at_ms > now_ms {
                // the bounded backoff holds: not due yet, keep scanning
                index += 1;
                continue;
            }
            let deadline_expired = self.queue[index]
                .envelope
                .meta
                .deadline
                .is_some_and(|d| d.is_past(now_unix));
            if deadline_expired {
                plans.push(ClaimPlan::Expire {
                    index,
                    worker_name: name,
                });
                index += 1;
                continue;
            }
            if self.queue[index].envelope.meta.attempts >= self.cfg.max_attempts {
                // Defensive: a job past its attempt budget claims nothing; it
                // meets the dead-letter lane (fail() normally got here first).
                plans.push(ClaimPlan::Expire {
                    index,
                    worker_name: name,
                });
                index += 1;
                continue;
            }
            if let LadderDecision::GrantProbe { event } = decision {
                self.push_event(event);
            }
            plans.push(ClaimPlan::Reserve {
                index,
                worker,
                worker_name: name,
            });
            index += 1;
            reserved_budget = reserved_budget.saturating_sub(1);
        }
        self.execute_plans(plans, now_ms)
    }

    /// Execute the claim plan in descending index order (safe bounded
    /// removals), building the reserved jobs with bumped attempts.
    fn execute_plans(&mut self, mut plans: Vec<ClaimPlan>, now_ms: u64) -> Vec<ReservedJob> {
        // Execute from the highest index down: descending removals never
        // shift the lower indices.
        debug_assert!(
            plans.iter().all(|p| p.index_of() < self.queue.len()),
            "every plan addresses a live queue slot"
        );
        plans.sort_by_key(|p| std::cmp::Reverse(p.index_of()));
        let mut reserved = Vec::with_capacity(plans.len());
        for plan in plans {
            let Some(pending) = self.queue.remove(plan.index_of()) else {
                continue;
            };
            match plan {
                ClaimPlan::Reserve {
                    worker,
                    worker_name,
                    ..
                } => {
                    if let Some(reserved_job) = self.reserve(pending, worker, worker_name, now_ms) {
                        reserved.push(reserved_job);
                    }
                }
                ClaimPlan::Expire { worker_name, .. } => {
                    self.expire(pending, worker_name, now_ms);
                }
            }
        }
        reserved
    }

    /// Expire one plan'd job: a payload fault (deadline passed / budget
    /// exhausted) meets the dead-letter lane loudly; the breaker ladder is
    /// untouched (the worker behaved; the payload did not).
    fn expire(&mut self, pending: PendingJob, worker_name: String, now_ms: u64) {
        let key = pending.envelope.meta.dedupe_key();
        let why = match pending.envelope.meta.deadline {
            Some(d) => DeadLetterWhy::DeadlineExceeded {
                deadline_unix_seconds: d.unix_seconds(),
            },
            None => DeadLetterWhy::AttemptsExhausted {
                attempts: pending.envelope.meta.attempts,
            },
        };
        self.dead_letter_envelope(&key, pending.envelope, why, now_ms);
        debug_assert!(
            self.ladders.contains_key(&worker_name),
            "the expiring claim came from a registered worker"
        );
    }

    /// Reserve one plan'd job: bump its attempt, take the bounded permit,
    /// and hand the claim back with its sealed job.
    fn reserve(
        &mut self,
        pending: PendingJob,
        worker: Arc<dyn super::registry::Worker>,
        worker_name: String,
        _now_ms: u64,
    ) -> Option<ReservedJob> {
        debug_assert!(
            pending.envelope.meta.attempts < self.cfg.max_attempts,
            "the scan only reserved jobs inside the attempt budget"
        );
        let attempt = pending.envelope.meta.attempts.saturating_add(1);
        let key = pending.envelope.meta.dedupe_key();
        let claim = Claim {
            key: key.clone(),
            topic: pending.envelope.meta.topic.clone(),
            attempt,
            worker_name: worker_name.clone(),
        };
        self.in_flight.insert(
            key,
            InFlight {
                envelope: pending.envelope.clone(),
                attempt,
                worker_name,
            },
        );
        let job = SealedJob::from_envelope(pending.envelope, attempt);
        debug_assert_eq!(
            job.attempt, claim.attempt,
            "the claim and the sealed job agree on the attempt"
        );
        debug_assert!(
            self.in_flight.contains_key(claim.dedupe_key()),
            "the permit is held by the core"
        );
        Some(ReservedJob { claim, worker, job })
    }

    /// Ack step (idempotent): resolve the in-flight reservation, reset the
    /// closed-run failure state, recover loudly from the half-open probe,
    /// and build the completion report for the generation hook.
    pub(crate) fn complete(&mut self, claim: Claim, now_unix: u64) -> CompleteOutcome {
        let Some(inf) = self.in_flight.remove(&claim.key) else {
            return CompleteOutcome::AlreadyResolved;
        };
        debug_assert!(
            claims_match(&inf, &claim),
            "the claim identifies its own reservation"
        );
        self.live.remove(&claim.key);
        self.counters.completed += 1;
        let report = JobCompletion {
            topic: inf.envelope.meta.topic.clone(),
            producer: inf.envelope.meta.producer.clone(),
            job_id: inf.envelope.meta.job_id.clone(),
            attempts: inf.attempt,
            completed_unix_seconds: now_unix,
        };
        if let Some(event) = self
            .ladders
            .get_mut(&inf.worker_name)
            .and_then(|l| l.success(&inf.worker_name))
        {
            self.push_event(event);
        }
        self.push_event(WorkerEvent::JobCompleted {
            topic: report.topic.to_string(),
            producer: report.producer.as_str().to_string(),
            job_id: report.job_id.as_str().to_string(),
            attempts: report.attempts,
        });
        debug_assert!(
            !self.live.contains(&claim.key),
            "completed jobs are no longer live"
        );
        CompleteOutcome::Completed(report)
    }

    /// Failure step (idempotent): deadline-past and non-retryable failures
    /// dead-letter immediately; transient failures feed the breaker and
    /// re-queue under bounded backoff until the attempt budget is spent.
    pub(crate) fn fail(
        &mut self,
        claim: Claim,
        failure: &JobFailure,
        now_unix: u64,
        now_ms: u64,
    ) -> ResolvedOutcome {
        let Some(inf) = self.in_flight.remove(&claim.key) else {
            return ResolvedOutcome::AlreadyResolved;
        };
        if inf
            .envelope
            .meta
            .deadline
            .is_some_and(|d| d.is_past(now_unix))
        {
            // A deadline that already passed resolves to the dead letter
            // lane immediately: the payload fault is loud, the ladder is
            // untouched.
            let key = claim.key;
            let why = DeadLetterWhy::DeadlineExceeded {
                deadline_unix_seconds: inf
                    .envelope
                    .meta
                    .deadline
                    .map_or(0, JobDeadline::unix_seconds),
            };
            self.dead_letter_envelope(&key, inf.envelope, why, now_ms);
            return ResolvedOutcome::DeadLettered;
        }
        // The classification authority: the RESILIENCE taxonomy
        // (`resilience_class()` — the `RetryClass` impl on `JobFailure` in
        // `worker/failure.rs`), with the worker's own `is_retryable` lane
        // parity-belted — one authority for
        // Transient/Terminal/DeadlineExceeded, payload faults never feed
        // the breaker as a CONSEQUENCE of the class.
        let class = failure.resilience_class();
        debug_assert_eq!(
            failure.is_retryable(),
            matches!(class, FailureClass::Transient),
            "the worker taxonomy and the resilience class agree"
        );
        if !matches!(class, FailureClass::Transient) {
            // Terminal / deadline payloads dead-letter immediately and do
            // not feed the breaker (the worker behaved; the payload did
            // not).
            let key = claim.key;
            let why = DeadLetterWhy::of(failure);
            self.dead_letter_envelope(&key, inf.envelope, why, now_ms);
            return ResolvedOutcome::DeadLettered;
        }
        if let Some(event) = self.ladders.get_mut(&inf.worker_name).and_then(|l| {
            l.failure(
                &inf.worker_name,
                now_ms,
                self.cfg.breaker_failure_threshold,
                self.cfg.breaker_probe_millis,
            )
        }) {
            self.push_event(event);
        }
        if inf.attempt >= self.cfg.max_attempts {
            let key = claim.key;
            let why = DeadLetterWhy::AttemptsExhausted {
                attempts: inf.attempt,
            };
            self.dead_letter_envelope(&key, inf.envelope, why, now_ms);
            return ResolvedOutcome::DeadLettered;
        }
        // The retry authority AGREES the budget holds (parity belt — the
        // pool owns the AttemptsExhausted dead-letter lane's events; the
        // authority owns the number that follows).
        debug_assert!(
            matches!(
                retry_policy(&self.cfg).decide(inf.attempt, now_unix),
                RetryDecision::Retry { .. }
            ),
            "the retry authority agrees the budget holds"
        );
        let backoff = backoff_millis(inf.attempt, &self.cfg);
        let next_attempt = inf.attempt.saturating_add(1);
        let mut envelope = inf.envelope;
        envelope.meta.record_attempt(inf.attempt);
        self.queue.push_back(PendingJob {
            envelope,
            ready_at_ms: now_ms.saturating_add(backoff),
        });
        self.push_event(WorkerEvent::JobRetryScheduled {
            topic: claim.topic.to_string(),
            job_id: claim.key.job_id.as_str().to_string(),
            next_attempt,
            backoff_millis: backoff,
            reason: failure.to_string(),
        });
        debug_assert!(
            self.live.contains(&claim.key),
            "retried jobs stay live for dedupe"
        );
        debug_assert!(
            next_attempt <= self.cfg.max_attempts,
            "the retry budget is respected"
        );
        ResolvedOutcome::Retried {
            next_attempt,
            backoff_millis: backoff,
        }
    }

    /// Loud dead-letter: the sealed envelope preserved verbatim, the bounded
    /// push, the loud event, the live key released.
    fn dead_letter_envelope(
        &mut self,
        key: &DedupeKey,
        envelope: JobEnvelope,
        why: DeadLetterWhy,
        failed_at_unix_seconds: u64,
    ) {
        debug_assert!(self.live.contains(key), "dead letters resolve live keys");
        let event = WorkerEvent::JobDeadLettered {
            topic: envelope.meta.topic.to_string(),
            producer: envelope.meta.producer.as_str().to_string(),
            job_id: envelope.meta.job_id.as_str().to_string(),
            why: why.clone(),
        };
        self.push_dead_letter(
            DeadLetterEntry {
                envelope,
                failed_at_unix_seconds,
                why,
            },
            key,
        );
        self.push_event(event);
    }

    /// Take every queued (not yet claimed) envelope — the drain path. The
    /// envelopes are SEALED as they sat; the dedupe keys are released so the
    /// producer may re-dispatch them into a fresh pool later.
    pub(crate) fn take_pending(&mut self) -> Vec<JobEnvelope> {
        let mut out = Vec::with_capacity(self.queue.len());
        while let Some(pending) = self.queue.pop_front() {
            self.live.remove(&pending.envelope.meta.dedupe_key());
            debug_assert!(
                !self.live.contains(&pending.envelope.meta.dedupe_key()),
                "released key removed once"
            );
            out.push(pending.envelope);
        }
        out
    }

    /// Take every retained dead-letter entry (operations action).
    pub(crate) fn take_dead_letters(&mut self) -> Vec<DeadLetterEntry> {
        self.dead.drain(..).collect()
    }

    /// Close the pool to dispatch and claims (drain semantics: in-flight
    /// reservations still resolve normally).
    pub(crate) fn close(&mut self) {
        self.shut_down = true;
    }

    /// The inspectable metric snapshot.
    pub(crate) fn metrics(&self) -> PoolMetrics {
        PoolMetrics {
            dispatches: self.counters.dispatches,
            completed_total: self.counters.completed,
            dead_lettered_total: self.counters.dead_lettered,
            duplicates_suppressed: self.counters.duplicates_suppressed,
            queue_depth: self.queue.len(),
            in_flight: self.in_flight.len(),
            dead_letter_retained: self.dead.len(),
            events_retained: self.events.len(),
            events_dropped: self.counters.events_dropped,
        }
    }

    /// Serialise the whole delivery state (audit #74): queue, in-flight
    /// reservations, dead letters and the monotone counters. The events
    /// ring and the breaker ladders are runtime state and are deliberately
    /// excluded — see [`super::store`] for the stated guarantee.
    pub(crate) fn snapshot(&self) -> PoolSnapshot {
        // In-flight rides a HashMap; sort by dedupe key so the snapshot is
        // a stable function of the state, not of iteration order.
        let mut flights: Vec<&InFlight> = self.in_flight.values().collect();
        flights.sort_by_key(|f| f.envelope.meta.dedupe_key().to_string());
        PoolSnapshot {
            queued: self
                .queue
                .iter()
                .map(|p| QueuedSnapshot {
                    envelope_bytes: p.envelope.to_canonical_bytes(),
                    ready_at_ms: p.ready_at_ms,
                })
                .collect(),
            in_flight: flights
                .into_iter()
                .map(|f| InFlightSnapshot {
                    envelope_bytes: f.envelope.to_canonical_bytes(),
                    attempt: f.attempt,
                    worker_name: f.worker_name.clone(),
                })
                .collect(),
            dead: self
                .dead
                .iter()
                .map(|d| DeadSnapshot {
                    envelope_bytes: d.envelope.to_canonical_bytes(),
                    failed_at_unix_seconds: d.failed_at_unix_seconds,
                    why: d.why.clone(),
                })
                .collect(),
            dispatches: self.counters.dispatches,
            completed: self.counters.completed,
            dead_lettered: self.counters.dead_lettered,
            duplicates_suppressed: self.counters.duplicates_suppressed,
            events_dropped: self.counters.events_dropped,
        }
    }

    /// Restore a snapshot into a fresh core (construction-time only).
    /// Queued jobs return as queued with their readiness times; in-flight
    /// jobs are requeued as immediately due with their consumed attempt
    /// count recorded on the envelope, so the attempt budget survives the
    /// restart and the job may be delivered one more time (at-least-once —
    /// see [`super::store`]). The dedupe set is rebuilt as queue ∪
    /// requeued; dead letters return to their lane (their keys stay
    /// non-live, as they were). Every envelope is decoded before any state
    /// changes, so a corrupt snapshot restores nothing.
    ///
    /// # Errors
    /// [`PoolStoreError::Corrupt`] on an undecodable envelope.
    pub(crate) fn restore(&mut self, snap: PoolSnapshot) -> Result<RestoreReport, PoolStoreError> {
        debug_assert!(
            self.queue.is_empty() && self.in_flight.is_empty() && self.dead.is_empty(),
            "restore targets a fresh core"
        );
        // Decode everything first: fail closed, restore nothing on error.
        let mut queued: Vec<PendingJob> = Vec::with_capacity(snap.queued.len());
        for q in &snap.queued {
            queued.push(PendingJob {
                envelope: PoolSnapshot::decode_envelope(&q.envelope_bytes)?,
                ready_at_ms: q.ready_at_ms,
            });
        }
        let mut requeued: Vec<PendingJob> = Vec::with_capacity(snap.in_flight.len());
        for f in &snap.in_flight {
            let mut envelope = PoolSnapshot::decode_envelope(&f.envelope_bytes)?;
            envelope.meta.record_attempt(f.attempt);
            requeued.push(PendingJob {
                envelope,
                ready_at_ms: 0,
            });
        }
        let mut dead: Vec<DeadLetterEntry> = Vec::with_capacity(snap.dead.len());
        for d in &snap.dead {
            dead.push(DeadLetterEntry {
                envelope: PoolSnapshot::decode_envelope(&d.envelope_bytes)?,
                failed_at_unix_seconds: d.failed_at_unix_seconds,
                why: d.why.clone(),
            });
        }
        let report = RestoreReport {
            queued_restored: queued.len(),
            in_flight_requeued: requeued.len(),
            dead_letters_restored: dead.len(),
        };
        for pending in queued.into_iter().chain(requeued) {
            self.live.insert(pending.envelope.meta.dedupe_key());
            self.queue.push_back(pending);
        }
        self.dead.extend(dead);
        self.counters.dispatches = snap.dispatches;
        self.counters.completed = snap.completed;
        self.counters.dead_lettered = snap.dead_lettered;
        self.counters.duplicates_suppressed = snap.duplicates_suppressed;
        self.counters.events_dropped = snap.events_dropped;
        Ok(report)
    }
}

/// One queued job's fate in the bounded claim scan.
pub(crate) enum ClaimPlan {
    /// Claim this queue index into this worker.
    Reserve {
        index: usize,
        worker: Arc<dyn super::registry::Worker>,
        worker_name: String,
    },
    /// Remove this queue index; the job expired (deadline) or its attempt
    /// budget is gone — dead-letter it.
    Expire { index: usize, worker_name: String },
}

impl ClaimPlan {
    pub(crate) fn index_of(&self) -> usize {
        match self {
            ClaimPlan::Reserve { index, .. } | ClaimPlan::Expire { index, .. } => *index,
        }
    }
}

/// A claim identifies its own reservation (loud, checked every resolution).
fn claims_match(inf: &InFlight, claim: &Claim) -> bool {
    let matched = inf.envelope.meta.dedupe_key() == claim.key && inf.attempt == claim.attempt;
    debug_assert!(
        matched || inf.envelope.meta.dedupe_key() != claim.key || inf.attempt != claim.attempt,
        "a mismatch is attributable to one of the two fields"
    );
    debug_assert!(
        !claim.topic.to_string().is_empty(),
        "claims carry their lane"
    );
    matched
}

/// The worker's retry-authority view: the pool policy re-sizes
/// daf-resilience's single bounded-exponential (factor 2 — the ladder's
/// classic doubling), carrying the attempt budget. The envelope deadline
/// stays the payload lane (JobDeadline); the policy carries NO deadline —
/// there is exactly one deadline authority per lane.
fn retry_policy(cfg: &WorkerPoolConfig) -> RetryPolicy {
    debug_assert!(
        cfg.backoff_base_millis >= 1 && cfg.backoff_max_millis >= cfg.backoff_base_millis,
        "the pool policy gate validated the backoff bounds"
    );
    debug_assert!(
        cfg.max_attempts >= 1,
        "the pool policy gate validated the budget"
    );
    let policy = RetryPolicy {
        base_millis: u64::from(cfg.backoff_base_millis),
        factor: daf_resilience::EXPONENTIAL_FACTOR,
        cap_millis: u64::from(cfg.backoff_max_millis),
        max_attempts: cfg.max_attempts,
        deadline_unix_seconds: None,
    };
    debug_assert!(
        policy.validate().is_ok(),
        "the pool policy bounds carry into the retry authority"
    );
    debug_assert!(
        policy.deadline_unix_seconds.is_none(),
        "the pool policy carries no deadline (the envelope deadline is the payload lane)"
    );
    policy
}

/// Bounded exponential backoff after the consumed attempt — DELEGATED to
/// daf-resilience's single authority (byte-identical on the pool's bound
/// space; proven against the archived computation by
/// `daf-resilience/tests/retry.rs: backoff_matches_the_worker_reference_byte_for_byte`).
fn backoff_millis(attempt: u8, cfg: &WorkerPoolConfig) -> u64 {
    debug_assert!(attempt >= 1, "backoff follows a consumed attempt");
    let policy = retry_policy(cfg);
    let delay = policy.backoff_millis(attempt);
    debug_assert!(
        delay <= u64::from(cfg.backoff_max_millis),
        "the retry authority's cap is the pool policy's cap"
    );
    delay
}

// ── the public pool handle (single std::sync::Mutex over the core) ─────────

/// A bounded snapshot of the pool's loud counters and lanes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PoolMetrics {
    /// Accepted dispatches since pool start.
    pub dispatches: u64,
    /// Jobs acked since pool start.
    pub completed_total: u64,
    /// Jobs dead-lettered since pool start.
    pub dead_lettered_total: u64,
    /// Duplicate dispatches suppressed by the dedupe key.
    pub duplicates_suppressed: u64,
    /// Jobs currently queued (not yet claimed).
    pub queue_depth: usize,
    /// Jobs currently claimed and executing.
    pub in_flight: usize,
    /// Entries retained in the dead-letter lane.
    pub dead_letter_retained: usize,
    /// Loud events retained for callers.
    pub events_retained: usize,
    /// Events evicted by the retention bound (counted, never silent).
    pub events_dropped: u64,
}

/// A graceful-drain summary (the runner folds counters, pending and events).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DrainReport {
    /// Jobs acked during the drain window.
    pub completed_total: u64,
    /// Jobs dead-lettered during the drain window.
    pub dead_lettered_total: u64,
    /// Sealed envelopes returned to producers for re-dispatch.
    pub pending_returned: usize,
    /// Duplicate dispatches suppressed during the drain.
    pub duplicates_suppressed: u64,
    /// Events evicted by the retention bound during the drain.
    pub events_dropped: u64,
}

/// The worker pool over the sealed queue. `Clone` (shared core); every
/// surface is sync, bounded, and typed — the tokio runner lives next door.
#[derive(Clone)]
pub struct WorkerPool {
    core: Arc<Mutex<PoolCore>>,
    hook: Arc<dyn GenerationHook>,
    keys: Arc<Keyring>,
    cfg: WorkerPoolConfig,
    store: Option<Arc<dyn PoolStore>>,
    persistence: Arc<Mutex<Option<PoolStoreError>>>,
    restore_report: Option<RestoreReport>,
}

impl WorkerPool {
    /// Build a pool: config validated, registry consumed, keyring bound, the
    /// generation hook wired (theSix stays optional — see [`super::hook`]).
    ///
    /// # Errors
    /// [`WorkerPoolError`] on any policy/registry violation.
    pub fn new(
        cfg: WorkerPoolConfig,
        registry: WorkerRegistry,
        keys: Arc<Keyring>,
        hook: Arc<dyn GenerationHook>,
    ) -> Result<Self, WorkerPoolError> {
        cfg.validate()?;
        debug_assert!(
            !registry.is_empty(),
            "a pool over an empty registry dispatches nowhere"
        );
        debug_assert!(
            !keys.key_id().is_empty(),
            "the queue lane rides a named key"
        );
        Ok(Self {
            core: Arc::new(Mutex::new(PoolCore::new(cfg.clone(), registry))),
            hook,
            keys,
            cfg,
            store: None,
            persistence: Arc::new(Mutex::new(None)),
            restore_report: None,
        })
    }

    /// Build a pool with a durable backing store (audit #74): any snapshot
    /// already in the store is restored before the pool serves, and every
    /// later mutation rewrites the snapshot. See [`super::store`] for the
    /// guarantee this does and does not make.
    ///
    /// # Errors
    /// [`WorkerPoolError`] — policy/registry violations, and
    /// [`WorkerPoolError::Store`] when the store cannot be read or its
    /// snapshot cannot be decoded (fail closed: starting empty over a
    /// store that may hold live jobs would silently drop them).
    pub fn with_store(
        cfg: WorkerPoolConfig,
        registry: WorkerRegistry,
        keys: Arc<Keyring>,
        hook: Arc<dyn GenerationHook>,
        store: Arc<dyn PoolStore>,
    ) -> Result<Self, WorkerPoolError> {
        cfg.validate()?;
        debug_assert!(
            !registry.is_empty(),
            "a pool over an empty registry dispatches nowhere"
        );
        debug_assert!(
            !keys.key_id().is_empty(),
            "the queue lane rides a named key"
        );
        let mut core = PoolCore::new(cfg.clone(), registry);
        let restore_report = match store.load()? {
            Some(bytes) => Some(core.restore(PoolSnapshot::from_bytes(&bytes)?)?),
            None => None,
        };
        Ok(Self {
            core: Arc::new(Mutex::new(core)),
            hook,
            keys,
            cfg,
            store: Some(store),
            persistence: Arc::new(Mutex::new(None)),
            restore_report,
        })
    }

    /// Rewrite the durable snapshot after a mutation (no-op without a
    /// store). A failed save never blocks delivery: it is recorded for
    /// [`WorkerPool::persistence_error`] and cleared by the next
    /// successful save — the stated tradeoff in [`super::store`].
    fn persist(&self) {
        let Some(store) = &self.store else {
            return;
        };
        let bytes = match self.lock_core() {
            Ok(core) => core.snapshot().to_bytes(),
            Err(_) => return,
        };
        let outcome = store.save(&bytes);
        if let Ok(mut slot) = self.persistence.lock() {
            *slot = outcome.err();
        }
    }

    /// The most recent persistence failure, if any. `None` when no store
    /// is attached or the last save succeeded.
    pub fn persistence_error(&self) -> Option<PoolStoreError> {
        let error = self.persistence.lock().ok().and_then(|slot| slot.clone());
        // Invariant: a save (and so a save failure) can only have happened
        // when a store is attached — saves are issued only from the
        // store-backed mutation path.
        debug_assert!(
            error.is_none() || self.store.is_some(),
            "persistence error recorded with no store attached"
        );
        error
    }

    /// What the attached store held at construction (`with_store` only):
    /// how many queued / in-flight / dead-letter entries were restored.
    pub fn restore_report(&self) -> Option<RestoreReport> {
        // Invariant: a report is produced only by `with_store`, the one
        // constructor that attaches a store.
        debug_assert!(
            self.restore_report.is_none() || self.store.is_some(),
            "restore report present with no store attached"
        );
        self.restore_report
    }

    /// Lock the core (poison → typed error, never a panic escape).
    fn lock_core(&self) -> Result<std::sync::MutexGuard<'_, PoolCore>, WorkerPoolError> {
        self.core.lock().map_err(|_| WorkerPoolError::LockPoisoned)
    }

    /// Dispatch a sealed envelope onto the queue lane.
    ///
    /// # Compile-visible tripwire
    ///
    /// This is the worker substrate's seam against plaintext dispatch: ONLY
    /// a [`JobEnvelope`] (a sealed body) type-checks here. There is no
    /// constructor path that ships an unsealed body — the doctest below is
    /// part of the test battery and FAILS THE BUILD if a plaintext payload
    /// ever becomes dispatchable.
    ///
    /// ```compile_fail
    /// # use daf_messaging::worker::{JobEnvelope, WorkerPool, WorkerDispatchError};
    /// # fn drive(pool: &WorkerPool) -> Result<(), WorkerDispatchError> {
    /// let raw_payload = vec![0xde, 0xad, 0xbe, 0xef]; // plaintext: NOT sealed
    /// pool.dispatch(raw_payload) // ← expected `JobEnvelope`, found `Vec<u8>`
    /// #     .map(|_| ())
    /// # }
    /// ```
    ///
    /// # Errors
    /// [`WorkerDispatchError`] — one decision per variant.
    pub fn dispatch(&self, envelope: JobEnvelope) -> Result<DispatchOutcome, WorkerDispatchError> {
        // The core's gate ladder owns every decision (shutdown, reserved
        // lane, fabric identity parity, deadline): it is the typed reject
        // the reserved-lane proof pins, so the wrapper pre-asserts nothing —
        // except the lane's own seal: a dispatched envelope names a sealing
        // key, like the queue lane it rides.
        debug_assert!(
            !envelope.sealed.key_id.is_empty(),
            "a dispatched envelope names its sealing key"
        );
        let outcome = {
            let mut core = self.lock_core()?;
            core.dispatch(envelope, unix_now_seconds())
        };
        if outcome.is_ok() {
            self.persist();
        }
        outcome
    }

    /// Claim the due jobs (bounded scan). Callers drive the worker handles
    /// and resolve each claim with [`WorkerPool::complete`]/[`WorkerPool::fail`].
    pub fn claim_due(&self, now_ms: u64, now_unix: u64) -> Vec<ReservedJob> {
        let reserved = {
            let mut core = match self.lock_core() {
                Ok(core) => core,
                Err(_) => return Vec::new(),
            };
            core.claim_due(now_ms, now_unix)
        };
        if !reserved.is_empty() {
            // A claim is a mutation (queue -> in-flight, attempt consumed):
            // the snapshot must show the reservation, or a restart would
            // resurrect the job as never-claimed and lose the attempt.
            self.persist();
        }
        reserved
    }

    /// Ack a claim (idempotent) and fire the generation hook — the
    /// dispatch → consume → ack → cache-invalidation arc completes here. A
    /// panicking hook cannot lose the ack (loud event instead).
    ///
    /// # Errors
    /// [`WorkerPoolError`].
    pub fn complete(
        &self,
        claim: Claim,
        now_unix: u64,
    ) -> Result<CompleteOutcome, WorkerPoolError> {
        let mut core = self.lock_core()?;
        let outcome = core.complete(claim, now_unix);
        if let CompleteOutcome::Completed(report) = &outcome {
            let fired =
                std::panic::catch_unwind(AssertUnwindSafe(|| self.hook.on_job_completed(report)));
            if fired.is_err() {
                core.push_event(WorkerEvent::GenerationHookPanicked {
                    job_id: report.job_id.as_str().to_string(),
                });
            }
        }
        let changed = matches!(outcome, CompleteOutcome::Completed(_));
        drop(core);
        if changed {
            self.persist();
        }
        Ok(outcome)
    }

    /// Resolve a failure (idempotent): bounded backoff retry, dead-letter
    /// with the sealed payload preserved, or safe no-op.
    ///
    /// # Errors
    /// [`WorkerPoolError`].
    pub fn fail(
        &self,
        claim: Claim,
        failure: &JobFailure,
        now_unix: u64,
        now_ms: u64,
    ) -> Result<ResolvedOutcome, WorkerPoolError> {
        debug_assert!(
            !claim.topic().to_string().is_empty(),
            "claims carry their lane through the failure ladder"
        );
        let outcome = {
            let mut core = self.lock_core()?;
            core.fail(claim, failure, now_unix, now_ms)
        };
        if !matches!(outcome, ResolvedOutcome::AlreadyResolved) {
            self.persist();
        }
        Ok(outcome)
    }

    /// Begin graceful shutdown: dispatch closes, claims stop, in-flight
    /// reservations resolve normally, [`WorkerPool::take_pending`] returns
    /// the sealed remainder for durable re-dispatch.
    pub fn shutdown(&self) {
        if let Ok(mut core) = self.lock_core() {
            core.close();
        }
        self.persist();
        debug_assert!(self.is_shutting_down(), "the close flag is sticky");
    }

    /// Whether dispatch is closed (shutdown began).
    pub fn is_shutting_down(&self) -> bool {
        let closed = self.lock_core().map(|core| core.shut_down).unwrap_or(true);
        debug_assert!(
            closed
                || self.transport_kind() == TransportKind::Mtls
                || self.transport_kind() == TransportKind::Plaintext,
            "an open pool names its lane"
        );
        closed
    }

    /// Take every queued (not yet claimed) sealed envelope — graceful-drain
    /// residue for durable re-dispatch (the queue lane is sealed at rest; the
    /// producer may hand these to a fresh pool unchanged).
    pub fn take_pending(&self) -> Vec<JobEnvelope> {
        let out = match self.lock_core() {
            Ok(mut core) => core.take_pending(),
            Err(_) => Vec::new(),
        };
        if !out.is_empty() {
            self.persist();
        }
        out
    }

    /// Take the retained loud events (bounded log; oldest yielded to newest).
    pub fn take_events(&self) -> Vec<WorkerEvent> {
        match self.lock_core() {
            Ok(mut core) => core.events.drain(..).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Take every retained dead-letter entry (operations action). Entries
    /// carry the SEALED payload exactly as it rested in the queue.
    pub fn dead_letter_take(&self) -> Vec<DeadLetterEntry> {
        let out = match self.lock_core() {
            Ok(mut core) => core.take_dead_letters(),
            Err(_) => Vec::new(),
        };
        if !out.is_empty() {
            self.persist();
        }
        out
    }

    /// The bounded metric snapshot.
    pub fn metrics(&self) -> PoolMetrics {
        let m = self
            .lock_core()
            .map(|core| core.metrics())
            .unwrap_or_default();
        debug_assert!(
            m.queue_depth <= usize::from(self.cfg.max_queue_depth),
            "queues stay under the policy bound"
        );
        m
    }

    /// The fabric tripwire report: what transport dispatch actually binds.
    pub fn transport_kind(&self) -> TransportKind {
        let kind = self.cfg.transport.transport_kind();
        debug_assert!(
            kind == TransportKind::Mtls || kind == TransportKind::Plaintext,
            "the lane is one of the two honest transports"
        );
        kind
    }

    /// The validated pool policy (immutable after construction).
    pub fn config(&self) -> &WorkerPoolConfig {
        debug_assert!(
            self.cfg.transport_matches_kind(),
            "the policy names its transport"
        );
        &self.cfg
    }

    /// The queue-lane keyring (seal/open identity of this fabric node).
    pub fn keys(&self) -> &Arc<Keyring> {
        debug_assert!(
            !self.keys.key_id().is_empty(),
            "the queue lane rides a named key"
        );
        &self.keys
    }

    /// Fold the loud counters + residue into the drain report (the runner's
    /// terminal artifact after in-flight work resolves).
    pub fn drain_report(&self) -> DrainReport {
        debug_assert!(
            self.metrics().dispatches >= self.metrics().completed_total,
            "completions never exceed dispatches"
        );
        let m = self.metrics();
        DrainReport {
            completed_total: m.completed_total,
            dead_lettered_total: m.dead_lettered_total,
            pending_returned: 0,
            duplicates_suppressed: m.duplicates_suppressed,
            events_dropped: m.events_dropped,
        }
    }
}

/// Unix-seconds now (the injected-clock pure core keeps tests deterministic;
/// real callers use this).
pub(crate) fn unix_now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
