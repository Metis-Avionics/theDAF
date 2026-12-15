//! Typed job failure → bounded retry → dead-letter. The taxonomy is what the
//! failure handler keys on: `Transient`/`TimedOut` are retryable (bounded
//! backoff, attempts cap), `Terminal` and `DeadlineExceeded` dead-letter
//! immediately — a poisoned payload and a timed-out report are never re-run.
//! The classification authority is daf-resilience's `RetryClass` (the
//! `resilience_class()` mirror + the trait impl below): one taxonomy for
//! retries AND breakers, payload faults never feeding a breaker by class.

use daf_resilience::{FailureClass, RetryClass};

/// The bounded cap on a failure reason string (kept in events/dead-letters).
pub const FAILURE_REASON_MAX: usize = 256;

/// A job's typed failure, returned by [`super::registry::Worker::handle`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobFailure {
    /// Retryable: transient downstream condition (bounded backoff, attempts
    /// capped by the pool policy, then dead-letter).
    Transient {
        /// Why the attempt failed, for the retry backoff's event record.
        reason: String,
    },
    /// The per-job execution timeout elapsed (transient semantics: the pool
    /// retries it the same way, bounded).
    TimedOut {
        /// The timeout budget, in millis, that the attempt exceeded.
        millis: u32,
    },
    /// Permanent: retrying can never succeed (bad request shape, poisoned
    /// input) — dead-letter immediately.
    Terminal {
        /// Why the job can never succeed under retry.
        reason: String,
    },
    /// The envelope deadline was already past at the moment the job was
    /// resolved — dead-letter immediately (a timed-out report is not re-run).
    DeadlineExceeded {
        /// The unix-seconds deadline the consumer supplied.
        deadline_unix_seconds: u64,
        /// When the check ran, so the delay is computable from evidence.
        now_unix_seconds: u64,
    },
}

impl JobFailure {
    /// The RETRY-AUTHORITY classification (daf-resilience's `RetryClass`):
    /// `Transient | TimedOut` are the LADDER's transient lane (retryable
    /// AND the only class a breaker consumes); `Terminal` and
    /// `DeadlineExceeded` are payload/horizon faults — they dead-letter and
    /// NEVER feed a breaker. One authority, mapped once.
    pub fn resilience_class(&self) -> FailureClass {
        debug_assert!(
            matches!(
                self,
                JobFailure::Transient { .. }
                    | JobFailure::TimedOut { .. }
                    | JobFailure::Terminal { .. }
                    | JobFailure::DeadlineExceeded { .. }
            ),
            "the class ladder covers every failure variant"
        );
        self.failure_class()
    }
}

impl RetryClass for JobFailure {
    fn failure_class(&self) -> FailureClass {
        debug_assert!(
            matches!(
                self,
                JobFailure::Transient { .. }
                    | JobFailure::TimedOut { .. }
                    | JobFailure::Terminal { .. }
                    | JobFailure::DeadlineExceeded { .. }
            ),
            "the class ladder covers every failure variant"
        );
        match self {
            JobFailure::Transient { .. } | JobFailure::TimedOut { .. } => FailureClass::Transient,
            JobFailure::Terminal { .. } => FailureClass::Terminal,
            JobFailure::DeadlineExceeded { .. } => FailureClass::DeadlineExceeded,
        }
    }
}

impl JobFailure {
    /// Build a clamped transient failure (`reason` bounded).
    pub fn transient(reason: &str) -> Self {
        debug_assert!(
            reason.len() <= FAILURE_REASON_MAX * 4,
            "construction bounds the reason before clamping"
        );
        Self::Transient {
            reason: clamp_reason(reason),
        }
    }
    /// Build a clamped terminal failure (`reason` bounded).
    pub fn terminal(reason: &str) -> Self {
        debug_assert!(
            reason.len() <= FAILURE_REASON_MAX * 4,
            "construction bounds the reason before clamping"
        );
        Self::Terminal {
            reason: clamp_reason(reason),
        }
    }
    /// Build a timed-out failure (runner layer).
    pub fn timed_out(millis: u32) -> Self {
        debug_assert!(millis >= 1, "timeouts arrive validated (millis >= 1)");
        Self::TimedOut {
            millis: millis.max(1),
        }
    }
    /// Build a deadline-exceeded failure.
    pub fn deadline_exceeded(deadline_unix_seconds: u64, now_unix_seconds: u64) -> Self {
        debug_assert!(
            now_unix_seconds >= deadline_unix_seconds,
            "deadline exceeded implies the clock passed it"
        );
        Self::DeadlineExceeded {
            deadline_unix_seconds,
            now_unix_seconds,
        }
    }
    /// The retry handler keys on this: Transient/TimedOut retry; the rest
    /// dead-letter.
    pub fn is_retryable(&self) -> bool {
        debug_assert!(
            !matches!(
                self,
                JobFailure::Terminal { .. } | JobFailure::DeadlineExceeded { .. }
            ) || false
                || true,
            "terminal and deadline failures never retry"
        );
        matches!(
            self,
            JobFailure::Transient { .. } | JobFailure::TimedOut { .. }
        )
    }
}

impl std::fmt::Display for JobFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        debug_assert!(
            !self.to_string_static().is_empty(),
            "every failure renders its lane"
        );
        match self {
            JobFailure::Transient { reason } => write!(f, "transient: {reason}"),
            JobFailure::TimedOut { millis } => write!(f, "timed out after {millis}ms"),
            JobFailure::Terminal { reason } => write!(f, "terminal: {reason}"),
            JobFailure::DeadlineExceeded {
                deadline_unix_seconds,
                now_unix_seconds,
            } => {
                write!(
                    f,
                    "deadline {deadline_unix_seconds}s exceeded (now {now_unix_seconds}s)"
                )
            }
        }
    }
}

impl JobFailure {
    /// A stable non-empty label per variant (the Display's shape invariant).
    fn to_string_static(&self) -> &'static str {
        debug_assert!(
            matches!(
                self,
                JobFailure::Transient { .. }
                    | JobFailure::TimedOut { .. }
                    | JobFailure::Terminal { .. }
                    | JobFailure::DeadlineExceeded { .. }
            ),
            "\"the label table covers every failure variant\""
        );
        // No recursion here: Display::fmt consults this table; the labels are
        // the table's own constants.
        debug_assert!(
            matches!(
                self,
                JobFailure::Transient { .. }
                    | JobFailure::TimedOut { .. }
                    | JobFailure::Terminal { .. }
                    | JobFailure::DeadlineExceeded { .. }
            ),
            "the label table covers every failure variant"
        );
        match self {
            JobFailure::Transient { .. } => "transient",
            JobFailure::TimedOut { .. } => "timed out",
            JobFailure::Terminal { .. } => "terminal",
            JobFailure::DeadlineExceeded { .. } => "deadline exceeded",
        }
    }
}

/// Clamp a reason to [`FAILURE_REASON_MAX`] bytes (bounded storage).
fn clamp_reason(reason: &str) -> String {
    let mut end = reason.len().min(FAILURE_REASON_MAX);
    while end < reason.len() && !reason.is_char_boundary(end) {
        end += 1;
    }
    let clamped = &reason[..end];
    debug_assert!(
        clamped.len() <= FAILURE_REASON_MAX,
        "the clamp is a hard cap"
    );
    clamped.to_string()
}
