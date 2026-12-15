//! The object-safe async [`Worker`] trait and its registry. A worker names
//! itself, declares the topics it serves, and handles claimed sealed jobs.
//! The registry is the loud misconfiguration boundary: duplicate worker
//! names, duplicate topics and reserved topics are typed rejects at
//! registration — never silent parking at dispatch.

use super::envelope::{JobBody, JobEnvelope, JobEnvelopeError};
use super::failure::JobFailure;
use super::job::IdentField;
use super::job::{DedupeKey, JobMeta};
use super::topic::JobTopic;
use async_trait::async_trait;
use daf_crypto::Keyring;
use std::sync::Arc;

/// The per-handling context a worker sees. Policy-sized values only — the
/// concurrency bounds live on the pool config, never ambient.
#[derive(Clone)]
pub struct WorkerCx {
    /// Attempt the job is on (1-based at the first claim).
    pub attempt: u8,
    /// Pool-now in unix seconds (deadline checks).
    pub now_unix_seconds: u64,
    /// The envelope deadline, when one was minted.
    pub deadline_unix_seconds: Option<u64>,
    /// The queue-lane keyring: seals / opens envelopes on this fabric node.
    pub keys: Arc<Keyring>,
}

impl WorkerCx {
    /// Deadline past-check against the context clock.
    pub fn deadline_is_past(&self) -> bool {
        let past = self
            .deadline_unix_seconds
            .is_some_and(|d| d <= self.now_unix_seconds);
        debug_assert!(
            self.attempt >= 1,
            "contexts ride claimed (1-based) attempts"
        );
        past
    }
}

/// A claimed sealed job — what workers receive. The body is reachable ONLY
/// through [`SealedJob::open`] with the node keyring; there is no plaintext
/// accessor by construction (the compile-visible tripwire).
pub struct SealedJob {
    /// The verified routing metadata (topic, producer, dedupe key, attempts).
    pub meta: JobMeta,
    /// Which attempt (1-based) this claim runs as.
    pub attempt: u8,
    /// The sealed body; reachable only via [`SealedJob::open`].
    sealed: daf_crypto::SealedEntry,
}

impl SealedJob {
    pub(crate) fn from_envelope(envelope: JobEnvelope, attempt: u8) -> Self {
        debug_assert!(attempt > 0, "claims are 1-based");
        Self {
            meta: envelope.meta,
            attempt,
            sealed: envelope.sealed,
        }
    }
    /// The topic lane of the claimed job.
    pub fn topic(&self) -> &JobTopic {
        debug_assert!(
            self.meta.topic.is_producible(),
            "claimed jobs ride producible lanes"
        );
        &self.meta.topic
    }
    /// The Inbox dedupe key `(producer, job_id)`.
    pub fn dedupe_key(&self) -> DedupeKey {
        debug_assert!(
            !self.meta.job_id.as_str().is_empty(),
            "claimed jobs name their job"
        );
        self.meta.dedupe_key()
    }
    /// Open the sealed body (consume step) — the ONLY route to the payload.
    ///
    /// # Errors
    /// [`JobEnvelopeError`] — typed rejections (unknown identity, tamper,
    /// meta-chain mismatch, malformed).
    pub fn open(&self, keys: &Keyring) -> Result<JobBody, JobEnvelopeError> {
        debug_assert!(
            !self.sealed.key_id.is_empty(),
            "sealed jobs ride a named key"
        );
        let envelope = JobEnvelope {
            meta: self.meta.clone(),
            sealed: self.sealed.clone(),
        };
        envelope.open(keys)
    }
}

impl std::fmt::Debug for SealedJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // No sealed material in Debug — the sealed field stays non-exhaustive.
        f.debug_struct("SealedJob")
            .field("topic", &self.meta.topic.to_string())
            .field("job_id", &self.meta.job_id.as_str())
            .field("attempt", &self.attempt)
            .finish_non_exhaustive()
    }
}

/// The async, object-safe worker contract. `topics()` is read once at
/// registration and cached in the registry.
#[async_trait]
pub trait Worker: Send + Sync {
    /// The worker's name (grammar-checked at registration).
    fn name(&self) -> &str;
    /// The topics this worker serves.
    fn topics(&self) -> Vec<JobTopic>;
    /// Handle one claimed sealed job. Returning `Ok(())` acks the job (the
    /// pool then drives the generation hook); a typed [`JobFailure`] enters
    /// the bounded retry / dead-letter ladder.
    ///
    /// # Errors
    /// [`JobFailure`] — the failure taxonomy.
    async fn handle(&self, job: &SealedJob, cx: &WorkerCx) -> Result<(), JobFailure>;
}

/// Registration failures — loud misconfiguration at build time, never at
/// dispatch time.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegistryError {
    #[error("worker name {0:?} is not a valid identity")]
    /// The name failed the shared identity grammar.
    BadName(String),
    #[error("worker with duplicate name {0:?}")]
    /// Two workers in one registration batch claim the same name.
    DuplicateName(String),
    #[error("worker {worker:?} declares an invalid topic: {why}")]
    /// A declared topic failed the topic grammar.
    BadTopic {
        /// The worker whose topic declaration failed.
        worker: String,
        /// Why the topic string failed.
        why: String,
    },
    #[error("worker {worker:?} declares no topic (a worker must serve at least one lane)")]
    /// A worker registered with an empty topic set.
    NoTopics {
        /// The worker that serves nothing.
        worker: String,
    },
    #[error("topic {topic} is already served by another worker than {worker:?}")]
    /// Two workers claim one delivery lane.
    DuplicateTopic {
        /// The contested topic.
        topic: String,
        /// The worker whose declaration collided with a registered lane.
        worker: String,
    },
    #[error("worker {worker:?} declared topic {topic} twice")]
    /// One worker's declaration list contains a repeat.
    RepeatedTopic {
        /// The worker whose own declaration list repeats a topic.
        worker: String,
        /// The repeated topic.
        topic: String,
    },
    #[error("worker {worker:?} declared the reserved topic {topic} (dispatch owns that lane)")]
    /// A worker tried to register on a lane the pool reserves.
    ReservedTopic {
        /// The worker that tried to claim the reserved lane.
        worker: String,
        /// The reserved topic string.
        topic: String,
    },
}

/// A registered worker and its validated topic set.
pub struct Registration {
    worker: Arc<dyn Worker>,
    name: String,
    topics: Vec<JobTopic>,
}

impl Registration {
    /// The worker handle.
    pub fn worker(&self) -> Arc<dyn Worker> {
        debug_assert!(!self.name.is_empty(), "registrations ride validated names");
        Arc::clone(&self.worker)
    }
    /// The validated name.
    pub fn name(&self) -> &str {
        debug_assert!(!self.name.is_empty(), "grammar-checked names are non-empty");
        &self.name
    }
    /// The validated topics.
    pub fn topics(&self) -> &[JobTopic] {
        debug_assert!(
            !self.topics.is_empty(),
            "registrations serve at least one lane"
        );
        &self.topics
    }
}

/// The worker registry: topic → worker resolution with the misconfiguration
/// gate built in.
#[derive(Default)]
pub struct WorkerRegistry {
    entries: Vec<Registration>,
}

impl WorkerRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }
    /// Registered count.
    pub fn len(&self) -> usize {
        debug_assert!(
            !self.entries.iter().any(|e| e.name.is_empty()),
            "every registration carries a name"
        );
        self.entries.len()
    }
    /// Whether the registry is empty.
    pub fn is_empty(&self) -> bool {
        let empty = self.entries.is_empty();
        debug_assert!(
            empty || self.len() >= 1,
            "a non-empty registry serves a worker"
        );
        empty
    }
    /// Register a worker — validates the name and every declared topic
    /// (grammar + uniqueness + reservation), then caches the topic list.
    ///
    /// # Errors
    /// [`RegistryError`] on any misconfiguration.
    pub fn register(&mut self, worker: Arc<dyn Worker>) -> Result<(), RegistryError> {
        let raw_name = worker.name();
        let name = IdentField::parse(raw_name)
            .map_err(|_| RegistryError::BadName(raw_name.to_string()))?;
        if self.entries.iter().any(|e| e.name == raw_name) {
            return Err(RegistryError::DuplicateName(raw_name.to_string()));
        }
        let declared = worker.topics();
        if declared.is_empty() {
            return Err(RegistryError::NoTopics {
                worker: raw_name.to_string(),
            });
        }
        let topics = validate_topics(&declared, raw_name)?;
        for existing in &self.entries {
            for topic in &topics {
                if existing.topics.iter().any(|t| t == topic) {
                    return Err(RegistryError::DuplicateTopic {
                        topic: topic.to_string(),
                        worker: raw_name.to_string(),
                    });
                }
            }
        }
        debug_assert_eq!(
            topics.len(),
            declared.len(),
            "validated topics are 1:1 with declared"
        );
        self.entries.push(Registration {
            worker,
            name: name.as_str().to_string(),
            topics,
        });
        Ok(())
    }
    /// Resolve a topic to its registered worker.
    pub fn resolve(&self, topic: &JobTopic) -> Option<&Registration> {
        let hit = self
            .entries
            .iter()
            .find(|e| e.topics.iter().any(|t| t == topic));
        debug_assert!(
            hit.is_none_or(|e| e.topics.iter().any(|t| t == topic)),
            "resolution is by declared-topic membership"
        );
        hit
    }
    /// Every registered (validated) worker name.
    pub fn all_names(&self) -> Vec<&str> {
        let names: Vec<&str> = self.entries.iter().map(|e| e.name.as_str()).collect();
        debug_assert_eq!(names.len(), self.entries.len(), "one name per registration");
        debug_assert!(!names.iter().any(|n| n.is_empty()), "no blank worker names");
        names
    }
}

/// Validate a topic list: unique within the worker, non-reserved, real.
fn validate_topics(declared: &[JobTopic], worker: &str) -> Result<Vec<JobTopic>, RegistryError> {
    let mut seen: Vec<String> = Vec::with_capacity(declared.len());
    for topic in declared {
        if !topic.is_producible() {
            return Err(RegistryError::ReservedTopic {
                worker: worker.to_string(),
                topic: topic.to_string(),
            });
        }
        let wire = topic.to_string();
        if seen.contains(&wire) {
            return Err(RegistryError::RepeatedTopic {
                worker: worker.to_string(),
                topic: wire,
            });
        }
        debug_assert!(!wire.is_empty(), "any typed topic renders non-empty");
        seen.push(wire);
    }
    Ok(declared.to_vec())
}
