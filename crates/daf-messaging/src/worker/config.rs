//! The worker pool policy surface. Every knob is explicit — there is no
//! `Default` here by design: concurrency, bounded backoff, breaker thresholds
//! and the dead-letter budget are policy the OPERATOR states, never ambient
//! defaults the substrate invents. The explicitly-named plaintext lane is the
//! MCP-lane tripwire doctrine mirrored internally: plaintext is a named
//! decision, never an assumed fallback.

use crate::transport::{FabricProfile, TransportKind};

/// Cap on `max_concurrent_jobs` (bounded policy — the pool rejects more).
pub const MAX_CONCURRENCY_CAP: u16 = 4096;
/// Cap on `max_queue_depth`.
pub const MAX_QUEUE_DEPTH_CAP: u16 = 65_535;
/// Cap on `backoff_max_millis` (15 minutes — bounded retries, bounded waits).
pub const MAX_BACKOFF_MILLIS_CAP: u32 = 15 * 60_000;
/// Cap on `breaker_probe_millis`.
pub const MAX_PROBE_MILLIS_CAP: u32 = 15 * 60_000;
/// Cap on `job_timeout_millis` (1 hour wall clock per attempt).
pub const MAX_JOB_TIMEOUT_MILLIS_CAP: u32 = 3_600_000;
/// Cap on `tick_millis` (the runner's wake interval).
pub const MAX_TICK_MILLIS_CAP: u32 = 10_000;
/// Cap on retained dead-letter entries.
pub const MAX_RETAINED_DEAD_LETTERS: u16 = 10_000;
/// Cap on retained loud events.
pub const MAX_RETAINED_EVENTS: u16 = 4_096;
/// Cap on `breaker_failure_threshold`.
pub const MAX_BREAKER_THRESHOLD: u8 = 255;

/// How sealed envelopes travel on the queue lane. Mirrors the fabric seam:
/// the mTLS ML-DSA-65 lane carries a [`FabricProfile`] and binds the
/// envelope identity at dispatch; the local lane is a NAMED, honest
/// decision (as loud as daf-http's `PlaintextConnector`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerTransport {
    /// The fabric lane: mTLS ML-DSA-65 profile. Every dispatched envelope's
    /// identity (sealed key_id + version) must pair with this profile's
    /// envelope side — a foreign keyring is a typed dispatch reject.
    Fabric(FabricProfile),
    /// The explicitly-named local lane (tests, staged rollout, single-node
    /// substrate). Reports `TransportKind::Plaintext` honestly; never claims
    /// mTLS.
    NamedPlaintextLocal,
}

impl WorkerTransport {
    /// What the lane actually is — loud even on success.
    pub fn transport_kind(&self) -> TransportKind {
        let kind = match self {
            WorkerTransport::Fabric(_) => TransportKind::Mtls,
            WorkerTransport::NamedPlaintextLocal => TransportKind::Plaintext,
        };
        debug_assert!(
            matches!(kind, TransportKind::Mtls) == matches!(self, WorkerTransport::Fabric(_)),
            "the lane reporting is honest in both directions"
        );
        kind
    }
}

/// The pool policy. No `Default` — sizing is a decision (policy-sized, never
/// ambient). [`WorkerPoolConfig::validate`] enforces every bound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerPoolConfig {
    /// Jobs concurrently claimed at most (bounded concurrency).
    pub max_concurrent_jobs: u16,
    /// Queue depth bound (bounded backpressure — a full queue is a typed
    /// dispatch error, never silent growth).
    pub max_queue_depth: u16,
    /// Attempts before a transient job dead-letters (≥ 1).
    pub max_attempts: u8,
    /// Exponential-backoff base in millis.
    pub backoff_base_millis: u32,
    /// Exponential-backoff cap in millis.
    pub backoff_max_millis: u32,
    /// Consecutive (transient) failures that open a worker's breaker.
    pub breaker_failure_threshold: u8,
    /// Half-open probe window in millis.
    pub breaker_probe_millis: u32,
    /// Per-attempt execution timeout in millis (runner layer).
    pub job_timeout_millis: u32,
    /// The runner's wake interval in millis.
    pub tick_millis: u32,
    /// Dead-letter retention bound (oldest yields, loudly, to newest).
    pub max_retained_dead_letters: u16,
    /// Loud-event retention bound (oldest yields, counted, to newest).
    pub max_retained_events: u16,
    /// The transport lane (fabric profile or the named plaintext lane).
    pub transport: WorkerTransport,
}

/// Config failures — field-named, loud.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("pool policy {field}: {why}")]
    /// A pool policy field failed a bound; loud and field-named.
    Policy {
        /// The policy field that refused validation.
        field: &'static str,
        /// What shape it required.
        why: &'static str,
    },
}

impl WorkerPoolConfig {
    /// The policy's lane and its reported kind agree (the config never lies).
    pub fn transport_matches_kind(&self) -> bool {
        let kind = self.transport.transport_kind();
        debug_assert!(
            matches!(kind, TransportKind::Mtls | TransportKind::Plaintext),
            "the report is one of the two honest transports"
        );
        matches!(self.transport, WorkerTransport::Fabric(_)) == matches!(kind, TransportKind::Mtls)
            && matches!(self.transport, WorkerTransport::NamedPlaintextLocal)
                == matches!(kind, TransportKind::Plaintext)
    }

    /// The concurrency + queue shape (the policy's first half).
    fn validate_bound_counts(&self) -> Result<(), ConfigError> {
        if self.max_concurrent_jobs == 0 || self.max_concurrent_jobs > MAX_CONCURRENCY_CAP {
            return Err(ConfigError::Policy {
                field: "max_concurrent_jobs",
                why: "must be in 1..=4096",
            });
        }
        // (the depth cap IS u16::MAX — the type itself carries the bound)
        if self.max_queue_depth == 0 {
            return Err(ConfigError::Policy {
                field: "max_queue_depth",
                why: "must be in 1..=65535",
            });
        }
        if self.max_attempts == 0 {
            return Err(ConfigError::Policy {
                field: "max_attempts",
                why: "must be at least 1",
            });
        }
        if self.breaker_failure_threshold == 0 {
            return Err(ConfigError::Policy {
                field: "breaker_failure_threshold",
                why: "must be at least 1",
            });
        }
        debug_assert!(
            self.transport_matches_kind(),
            "the policy names its transport"
        );
        Ok(())
    }

    /// The backoff + probe + clock windows (the policy's second half).
    fn validate_windows(&self) -> Result<(), ConfigError> {
        if self.backoff_base_millis == 0 || self.backoff_max_millis < self.backoff_base_millis {
            return Err(ConfigError::Policy {
                field: "backoff_max_millis",
                why: "must be >= backoff_base_millis >= 1",
            });
        }
        if self.backoff_base_millis > MAX_BACKOFF_MILLIS_CAP
            || self.backoff_max_millis > MAX_BACKOFF_MILLIS_CAP
        {
            return Err(ConfigError::Policy {
                field: "backoff_base_millis",
                why: "must stay within the bounded backoff window (900000ms)",
            });
        }
        if self.breaker_probe_millis == 0 || self.breaker_probe_millis > MAX_PROBE_MILLIS_CAP {
            return Err(ConfigError::Policy {
                field: "breaker_probe_millis",
                why: "must be in 1..=900000",
            });
        }
        if self.job_timeout_millis == 0 || self.job_timeout_millis > MAX_JOB_TIMEOUT_MILLIS_CAP {
            return Err(ConfigError::Policy {
                field: "job_timeout_millis",
                why: "must be in 1..=3600000",
            });
        }
        if self.tick_millis == 0 || self.tick_millis > MAX_TICK_MILLIS_CAP {
            return Err(ConfigError::Policy {
                field: "tick_millis",
                why: "must be in 1..=10000",
            });
        }
        Ok(())
    }

    /// The retention budget (the policy's third half).
    fn validate_retention(&self) -> Result<(), ConfigError> {
        if self.max_retained_dead_letters == 0
            || self.max_retained_dead_letters > MAX_RETAINED_DEAD_LETTERS
        {
            return Err(ConfigError::Policy {
                field: "max_retained_dead_letters",
                why: "must be in 1..=10000",
            });
        }
        if self.max_retained_events == 0 || self.max_retained_events > MAX_RETAINED_EVENTS {
            return Err(ConfigError::Policy {
                field: "max_retained_events",
                why: "must be in 1..=4096",
            });
        }
        debug_assert!(
            self.max_attempts >= 1,
            "the attempts bound rode the counts pass"
        );
        Ok(())
    }

    /// Validate every bound (fail closed at pool construction).
    ///
    /// # Errors
    /// [`ConfigError`] naming the violated bound.
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.validate_bound_counts()?;
        self.validate_windows()?;
        self.validate_retention()?;
        // A fabric lane with a nameless/chainless identity is not a
        // fabric lane: refuse at config time, not at first dispatch.
        if let WorkerTransport::Fabric(profile) = &self.transport
            && profile.validate().is_err()
        {
            return Err(ConfigError::Policy {
                field: "transport",
                why: "fabric profile identity must be named and chained",
            });
        }
        debug_assert!(
            self.transport_matches_kind(),
            "the policy names its transport"
        );
        Ok(())
    }
}
