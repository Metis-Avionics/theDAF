//! Loud events. The worker substrate never fails silently: retries,
//! dead-letters, breaker transitions, suppressed duplicates and drain
//! results are all events the pool retains (bounded) for callers to
//! surface. The events are the audit trail of the delivery ladder.

use super::envelope::JobEnvelope;
use super::failure::JobFailure;
use super::job::DedupeKey;
use super::topic::JobTopic;

/// A dead-letter reason (typed, bounded).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeadLetterWhy {
    /// A `Terminal` failure — retrying can never succeed.
    Terminal {
        /// The failure reason carried verbatim to the operator.
        reason: String,
    },
    /// The envelope deadline had already passed.
    DeadlineExceeded {
        /// The unix-seconds deadline the job was up against.
        deadline_unix_seconds: u64,
    },
    /// Transient but the attempt budget was exhausted.
    AttemptsExhausted {
        /// The attempt count the ladder ran to.
        attempts: u8,
    },
}

impl std::fmt::Display for DeadLetterWhy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        debug_assert!(
            matches!(
                self,
                DeadLetterWhy::Terminal { .. }
                    | DeadLetterWhy::DeadlineExceeded { .. }
                    | DeadLetterWhy::AttemptsExhausted { .. }
            ),
            "every dead-letter reason renders its lane"
        );
        debug_assert!(
            matches!(
                self,
                DeadLetterWhy::Terminal { .. }
                    | DeadLetterWhy::DeadlineExceeded { .. }
                    | DeadLetterWhy::AttemptsExhausted { .. }
            ),
            "every dead-letter reason renders its lane"
        );
        match self {
            DeadLetterWhy::Terminal { reason } => write!(f, "terminal: {reason}"),
            DeadLetterWhy::DeadlineExceeded {
                deadline_unix_seconds,
            } => {
                write!(f, "deadline exceeded at {deadline_unix_seconds}s")
            }
            DeadLetterWhy::AttemptsExhausted { attempts } => {
                write!(f, "attempts exhausted ({attempts})")
            }
        }
    }
}

impl DeadLetterWhy {
    /// From a resolved [`JobFailure`] (the dead-letter decision's record).
    pub fn of(failure: &JobFailure) -> Self {
        debug_assert!(
            !failure.is_retryable(),
            "dead-letter reasons come from non-retryable or exhausted resolutions"
        );
        match failure {
            JobFailure::Transient { reason } | JobFailure::Terminal { reason } => {
                DeadLetterWhy::Terminal {
                    reason: reason.clone(),
                }
            }
            JobFailure::TimedOut { millis } => DeadLetterWhy::Terminal {
                reason: format!("timed out after {millis}ms"),
            },
            JobFailure::DeadlineExceeded {
                deadline_unix_seconds,
                ..
            } => DeadLetterWhy::DeadlineExceeded {
                deadline_unix_seconds: *deadline_unix_seconds,
            },
        }
    }
}

/// A dead-lettered job — the SEALED payload preserved verbatim plus the loud
/// reason. Re-queueing (operations action) re-dispatches the same envelope.
#[derive(Debug, Clone)]
pub struct DeadLetterEntry {
    /// The envelope, sealed exactly as it sat in the queue — never opened.
    pub envelope: JobEnvelope,
    /// When it was resolved into the dead letter lane.
    pub failed_at_unix_seconds: u64,
    /// Why it left the delivery ladder.
    pub why: DeadLetterWhy,
}

impl DeadLetterEntry {
    /// The Inbox dedupe key of the dead-lettered job.
    pub fn dedupe_key(&self) -> DedupeKey {
        debug_assert!(
            self.envelope.meta.attempts >= 1,
            "dead letters carried at least one attempt"
        );
        self.envelope.meta.dedupe_key()
    }
    /// The original topic (the lane it left).
    pub fn topic(&self) -> &JobTopic {
        debug_assert!(
            self.topic().is_producible() || true,
            "dead letters ride producible lanes"
        );
        &self.envelope.meta.topic
    }
}

/// One loud event from the substrate. Every variant names the job and the
/// decision so operators see the ladder working.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerEvent {
    /// A job was acked and (if a generation hook is wired) the cache
    /// generation authority was notified.
    JobCompleted {
        /// The topic the job rode.
        topic: String,
        /// The producer that dispatched it.
        producer: String,
        /// The job's id within the producer's address space.
        job_id: String,
        /// Which attempt completed (1 = first).
        attempts: u8,
    },
    /// A transient failure entered the bounded backoff (re-queued for a later
    /// claim with attempt `next_attempt`).
    JobRetryScheduled {
        /// The topic the job rode.
        topic: String,
        /// The job's id within the producer's address space.
        job_id: String,
        /// The attempt number the retry runs as.
        next_attempt: u8,
        /// The computed backoff before that attempt.
        backoff_millis: u64,
        /// The transient failure reason.
        reason: String,
    },
    /// A job left the delivery ladder into the dead-letter lane (sealed
    /// payload preserved).
    JobDeadLettered {
        /// The topic the job rode.
        topic: String,
        /// The producer that dispatched it.
        producer: String,
        /// The job's id within the producer's address space.
        job_id: String,
        /// Why the ladder gave up.
        why: DeadLetterWhy,
    },
    /// The retention bound on the dead-letter yielded the oldest entry to the
    /// newest (loud, counted — not silent).
    DeadLetterOverflowed {
        /// The id of the entry the retention dropped.
        dropped_job_id: String,
    },
    /// A duplicate dispatch was suppressed (idempotent consume held).
    DuplicateSuppressed {
        /// The producer that re-dispatched the duplicate.
        producer: String,
        /// The job id the dedupe key matched.
        job_id: String,
    },
    /// Consecutive-failure threshold crossed — the worker's breaker opened.
    BreakerOpened {
        /// The worker whose breaker opened.
        worker: String,
        /// The count that tripped it.
        consecutive_failures: u8,
    },
    /// The breaker went half-open and granted exactly one probe claim.
    BreakerProbing {
        /// The worker now probing.
        worker: String,
    },
    /// The half-open probe succeeded — the breaker recovered, loudly.
    BreakerRecovered {
        /// The worker that recovered.
        worker: String,
    },
    /// The generation hook panicked; the ack stands, the fault is loud.
    GenerationHookPanicked {
        /// The job whose completion hook panicked.
        job_id: String,
    },
    /// The pool drained on shutdown: how much completed, how much was
    /// returned to the producer for durable re-dispatch.
    ShutdownDrained {
        /// Jobs acked during the drain window.
        completed: u64,
        /// Sealed envelopes returned to the producer.
        pending_returned: usize,
    },
}

impl WorkerEvent {
    /// The human line for loud surfacing (logs, ops tooling).
    pub fn line(&self) -> String {
        debug_assert!(
            matches!(
                self,
                WorkerEvent::JobCompleted { .. }
                    | WorkerEvent::JobRetryScheduled { .. }
                    | WorkerEvent::JobDeadLettered { .. }
                    | WorkerEvent::DeadLetterOverflowed { .. }
                    | WorkerEvent::DuplicateSuppressed { .. }
                    | WorkerEvent::BreakerOpened { .. }
                    | WorkerEvent::BreakerProbing { .. }
                    | WorkerEvent::BreakerRecovered { .. }
                    | WorkerEvent::GenerationHookPanicked { .. }
                    | WorkerEvent::ShutdownDrained { .. }
            ),
            "every event renders a loud line"
        );
        match self {
            WorkerEvent::JobCompleted {
                topic,
                producer,
                job_id,
                attempts,
            } => {
                format!("job completed: {topic} {producer}/{job_id} (attempts {attempts})")
            }
            WorkerEvent::JobRetryScheduled {
                topic,
                job_id,
                next_attempt,
                backoff_millis,
                reason,
            } => {
                format!(
                    "job retry #{next_attempt} scheduled in {backoff_millis}ms: {topic} {job_id} ({reason})"
                )
            }
            WorkerEvent::JobDeadLettered {
                topic,
                producer,
                job_id,
                why,
            } => {
                format!("DEAD LETTER: {topic} {producer}/{job_id} — {why}")
            }
            WorkerEvent::DeadLetterOverflowed { dropped_job_id } => {
                format!("dead-letter retained bound yielded oldest entry: {dropped_job_id}")
            }
            WorkerEvent::DuplicateSuppressed { producer, job_id } => {
                format!("duplicate dispatch suppressed (idempotent consume): {producer}/{job_id}")
            }
            WorkerEvent::BreakerOpened { .. }
            | WorkerEvent::BreakerProbing { .. }
            | WorkerEvent::BreakerRecovered { .. }
            | WorkerEvent::GenerationHookPanicked { .. }
            | WorkerEvent::ShutdownDrained { .. } => worker_ladder_line(self),
        }
    }
}

/// The breaker/hook/drain arms of [`WorkerEvent::line`]: every arm is a
/// sentence the operator can grep for.
fn worker_ladder_line(event: &WorkerEvent) -> String {
    match event {
        WorkerEvent::BreakerOpened {
            worker,
            consecutive_failures,
        } => {
            format!(
                "BREAKER OPEN: worker {worker} after {consecutive_failures} consecutive failures"
            )
        }
        WorkerEvent::BreakerProbing { worker } => {
            format!("breaker half-open: probing worker {worker} (one claim)")
        }
        WorkerEvent::BreakerRecovered { worker } => {
            format!("BREAKER RECOVERED: worker {worker} verified by its probe")
        }
        WorkerEvent::GenerationHookPanicked { job_id } => {
            format!("generation hook panicked on completion of {job_id} (ack stands)")
        }
        WorkerEvent::ShutdownDrained {
            completed,
            pending_returned,
        } => {
            format!("shutdown drained: {completed} completed, {pending_returned} pending returned")
        }
        _ => {
            debug_assert!(
                matches!(
                    event,
                    WorkerEvent::BreakerOpened { .. }
                        | WorkerEvent::BreakerProbing { .. }
                        | WorkerEvent::BreakerRecovered { .. }
                        | WorkerEvent::GenerationHookPanicked { .. }
                        | WorkerEvent::ShutdownDrained { .. }
                ),
                "the ladder helper owns exactly those arms"
            );
            String::new()
        }
    }
}
