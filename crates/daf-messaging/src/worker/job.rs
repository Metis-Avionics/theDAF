//! The job identity surface: producer / job id, the Inbox dedupe key
//! `(producer, job_id)`, the deadline field, and the unsealed routing
//! metadata (`JobMeta`) with its canonical bytes.
//!
//! The program's Inbox/Outbox spec is carried verbatim here: the queue is
//! **at-least-once**, and consumption is **idempotent keyed
//! `(producer, job_id)`** — that pair is the dedupe key ([`DedupeKey`]).
//! The deadline field exists NOW with shape validation (nonzero unix
//! seconds, monotonic past-check); NIS2/CER horizons for report-type jobs
//! arrive later as consumer policy on top of [`JobDeadline`].

use super::canon::{Canon, CanonError, put_u64};
use super::topic::{JobTopic, ShardId, TopicError, TopicName};
use std::fmt;

/// Identity grammar bound: 1..=64 ASCII bytes.
pub const IDENT_MAX: usize = 64;

/// Hard cap on the canonical meta form (guards the sealed chain prefix).
pub const META_CANON_MAX: usize = 256;

/// Identity/deadline field failures.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JobFieldError {
    #[error("identity is empty")]
    /// An identity field was the empty string; the grammar floor is 1 byte.
    Empty,
    #[error("identity is {got} bytes (max {max})")]
    /// An identity field exceeded the 64-byte grammar cap.
    TooLong {
        /// The identity grammar's cap (64).
        max: usize,
        /// The length the input had.
        got: usize,
    },
    #[error("invalid identity {name:?}: only ASCII [A-Za-z0-9_.-] is allowed")]
    /// An identity field carried characters outside the grammar.
    Grammar {
        /// The rejected string (byte-safe rendering by the grammar).
        name: String,
    },
    #[error("deadline of zero seconds is not a deadline (use None)")]
    /// A zero-second deadline asserts "already expired at dispatch" — name that
    /// explicitly instead of encoding it here.
    DeadlineZero,
}

/// A grammar-checked identity: producer name, job id, worker name share this
/// shape (`[A-Za-z0-9_.-]`, 1..=64 bytes — bounded, whitespace-free).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IdentField {
    text: String,
}

impl IdentField {
    /// Parse + grammar-check (fail closed).
    ///
    /// # Errors
    /// [`JobFieldError`] on empty, over-long or ungrammatical names.
    pub fn parse(text: &str) -> Result<Self, JobFieldError> {
        let bytes = text.as_bytes();
        if bytes.is_empty() {
            return Err(JobFieldError::Empty);
        }
        if bytes.len() > IDENT_MAX {
            return Err(JobFieldError::TooLong {
                max: IDENT_MAX,
                got: bytes.len(),
            });
        }
        if !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-' || *b == b'.')
        {
            return Err(JobFieldError::Grammar {
                name: text.to_string(),
            });
        }
        debug_assert!(!text.is_empty(), "emptiness was rejected above");
        Ok(Self {
            text: text.to_string(),
        })
    }
    /// The validated identity as `str`.
    pub fn as_str(&self) -> &str {
        debug_assert!(
            !self.text.is_empty(),
            "grammar-checked identities are non-empty"
        );
        &self.text
    }
}

impl fmt::Display for IdentField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// The producer that minted a job (identity-typed alias of [`IdentField`]).
pub type ProducerId = IdentField;

/// The producer-assigned job id (identity-typed alias of [`IdentField`]).
pub type JobId = IdentField;

/// The Inbox dedupe key — exactly the pair the Inbox/Outbox spec names:
/// at-least-once delivery, idempotent consume keyed `(producer, job_id)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DedupeKey {
    /// The producer half of the Inbox dedupe pair.
    pub producer: ProducerId,
    /// The job-id half of the Inbox dedupe pair.
    pub job_id: JobId,
}

impl DedupeKey {
    /// Pair a producer with its job id.
    pub fn new(producer: ProducerId, job_id: JobId) -> Self {
        Self { producer, job_id }
    }
}

impl fmt::Display for DedupeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.producer, self.job_id)
    }
}

/// A validated job deadline (unix seconds). Shape validation lives here; the
/// NIS2/CER report horizons are consumer policy layered on top later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JobDeadline {
    unix_seconds: u64,
}

impl JobDeadline {
    /// New deadline: zero is not a deadline (typed reject).
    ///
    /// # Errors
    /// [`JobFieldError::DeadlineZero`].
    pub fn from_unix_seconds(unix_seconds: u64) -> Result<Self, JobFieldError> {
        if unix_seconds == 0 {
            return Err(JobFieldError::DeadlineZero);
        }
        debug_assert!(unix_seconds > 0, "zero was rejected above");
        Ok(Self { unix_seconds })
    }
    /// The unix-seconds bound.
    pub fn unix_seconds(self) -> u64 {
        debug_assert!(self.unix_seconds > 0, "validated deadlines are never zero");
        self.unix_seconds
    }
    /// Monotonic past-check: inclusive at the second — at second T the
    /// deadline has already passed (dispatch/claim/fail fail on it).
    pub fn is_past(self, now_unix_seconds: u64) -> bool {
        debug_assert!(
            self.unix_seconds > 0,
            "past-checks ride validated deadlines"
        );
        now_unix_seconds >= self.unix_seconds
    }
}

impl fmt::Display for JobDeadline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}s", self.unix_seconds)
    }
}

/// The unsealed routing metadata that rides beside (and inside) the sealed
/// body: who produced it, which topic it serves, its id, its attempt count,
/// when it was created and when it expires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobMeta {
    /// The lane the job serves (drives worker placement).
    pub topic: JobTopic,
    /// Who dispatched the job (dedupe key, audit).
    pub producer: ProducerId,
    /// The job's id within the producer's address space.
    pub job_id: JobId,
    /// Attempts already consumed by claims (0 == fresh dispatch).
    pub attempts: u8,
    /// When the producer created the job (unix seconds; never zero).
    pub created_unix_seconds: u64,
    /// The consumer horizon, when one was declared.
    pub deadline: Option<JobDeadline>,
}

/// Meta construction/decode failures.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JobMetaError {
    #[error("meta field: {0}")]
    /// An identity field failed its grammar.
    Field(#[from] JobFieldError),
    #[error("meta topic: {0}")]
    /// The topic string failed the topic grammar.
    Topic(#[from] TopicError),
    #[error("meta created timestamp of zero is not a timestamp")]
    /// A zero creation timestamp would make every deadline arithmetic wrong.
    CreatedZero,
    #[error("meta canonical form: {0}")]
    /// The meta's canonical byte form failed length/version/digest checks.
    Canon(#[from] CanonError),
}

impl JobMeta {
    /// The canonical-length bound (identity fields are grammar-capped).
    fn canonical_bytes_len_bound(&self) -> bool {
        debug_assert!(
            self.producer.as_str().len() + self.job_id.as_str().len() <= 2 * IDENT_MAX,
            "identity fields are grammar-capped"
        );
        let producer = self.producer.as_str().len();
        let job = self.job_id.as_str().len();
        let name_cap = match &self.topic {
            JobTopic::Schedule(n) | JobTopic::Flow(n) => n.as_str().len(),
            _ => 0,
        };
        let bound = 4usize + 1 + (4 + name_cap) + (4 + producer) + (4 + job) + 1 + 8 + 8;
        bound <= META_CANON_MAX
    }
    /// The chain bound: the canonical form without the attempt counter.
    fn chain_len_bound(&self) -> bool {
        debug_assert!(
            self.topic.is_producible() || matches!(self.topic, JobTopic::DeadLetter),
            "every typed lane has a domain"
        );
        self.canonical_bytes_len_bound()
    }

    /// Fresh routing metadata (attempts = 0).
    ///
    /// # Errors
    /// [`JobMetaError`] on a zero timestamp.
    pub fn new(
        topic: JobTopic,
        producer: ProducerId,
        job_id: JobId,
        created_unix_seconds: u64,
    ) -> Result<Self, JobMetaError> {
        if created_unix_seconds == 0 {
            return Err(JobMetaError::CreatedZero);
        }
        debug_assert!(
            topic.is_producible() || matches!(topic, JobTopic::DeadLetter),
            "any topic is constructible; dispatch gates the reserved lane"
        );
        Ok(Self {
            topic,
            producer,
            job_id,
            attempts: 0,
            created_unix_seconds,
            deadline: None,
        })
    }

    /// Attach a deadline (the envelope field validated NOW; horizon policy is
    /// the consumer's, later).
    ///
    /// # Errors
    /// [`JobMetaError`] from [`JobDeadline::from_unix_seconds`].
    pub fn with_deadline(mut self, deadline_unix_seconds: u64) -> Result<Self, JobMetaError> {
        self.deadline = Some(JobDeadline::from_unix_seconds(deadline_unix_seconds)?);
        debug_assert!(self.deadline.is_some(), "a validated deadline is attached");
        Ok(self)
    }

    /// The Inbox dedupe key `(producer, job_id)` — single authority: the key
    /// is derived from the meta, never stored twice.
    pub fn dedupe_key(&self) -> DedupeKey {
        debug_assert!(
            !self.producer.as_str().is_empty() && !self.job_id.as_str().is_empty(),
            "the Inbox key is a real (producer, job_id) pair"
        );
        DedupeKey::new(self.producer.clone(), self.job_id.clone())
    }

    /// Record a consumed attempt (called by the pool at claim time).
    pub(crate) fn record_attempt(&mut self, attempt: u8) {
        self.attempts = attempt;
    }

    /// Canonical bytes — the self-describing form both the dead-letter
    /// record and the sealed chain use. Field order is fixed; the deadline
    /// rides as `0` when absent.
    #[must_use]
    pub fn canonical_bytes(&self) -> Vec<u8> {
        debug_assert!(
            self.canonical_bytes_len_bound(),
            "the canonical meta stays under META_CANON_MAX"
        );
        let mut out = Vec::new();
        out.extend_from_slice(b"DMO1");
        encode_topic(&mut out, &self.topic);
        super::canon::put_block(&mut out, self.producer.as_str().as_bytes());
        super::canon::put_block(&mut out, self.job_id.as_str().as_bytes());
        out.push(self.attempts);
        put_u64(&mut out, self.created_unix_seconds);
        put_u64(&mut out, self.deadline.map_or(0, |d| d.unix_seconds()));
        out
    }

    /// The META-CHAIN bytes: everything EXCEPT `attempts` — the immutable
    /// identity + routing shape bound into the sealed body. The attempt
    /// counter legitimately evolves through retries, so the chain must not
    /// pin it; any other drift between the outside meta and the sealed
    /// chain is a typed tamper reject.
    #[must_use]
    pub fn chain_bytes(&self) -> Vec<u8> {
        debug_assert!(
            self.chain_len_bound(),
            "the chain prefix is every meta field except the attempt counter"
        );
        let mut out = Vec::new();
        out.extend_from_slice(b"DMO1");
        encode_topic(&mut out, &self.topic);
        super::canon::put_block(&mut out, self.producer.as_str().as_bytes());
        super::canon::put_block(&mut out, self.job_id.as_str().as_bytes());
        out.push(0);
        put_u64(&mut out, self.created_unix_seconds);
        put_u64(&mut out, self.deadline.map_or(0, |d| d.unix_seconds()));
        out
    }

    /// Decode canonical bytes back ([`JobMeta::canonical_bytes`] inverse).
    ///
    /// # Errors
    /// [`JobMetaError`].
    pub fn from_canonical(bytes: &[u8]) -> Result<Self, JobMetaError> {
        let mut cur = Canon::new(bytes);
        let magic = cur.block(4)?;
        if magic != b"DMO1".as_slice() {
            return Err(CanonError::Magic {
                found: [magic[0], magic[1], magic[2], magic[3]],
            }
            .into());
        }
        let topic = decode_topic(&mut cur)?;
        let producer = decode_ident(&mut cur, |p| p)?;
        let job_id = decode_ident(&mut cur, |p| p)?;
        let attempts = cur.u8()?;
        let created_unix_seconds = cur.u64()?;
        if created_unix_seconds == 0 {
            return Err(JobMetaError::CreatedZero);
        }
        let deadline_raw = cur.u64()?;
        let deadline = if deadline_raw == 0 {
            None
        } else {
            Some(JobDeadline::from_unix_seconds(deadline_raw)?)
        };
        cur.exact()?;
        debug_assert_eq!(
            deadline_raw,
            deadline.map_or(0, JobDeadline::unix_seconds),
            "the decoded deadline round-trips"
        );
        Ok(Self {
            topic,
            producer,
            job_id,
            attempts,
            created_unix_seconds,
            deadline,
        })
    }
}

/// Encode the topic domain + name/shard field.
fn encode_topic(out: &mut Vec<u8>, topic: &JobTopic) {
    debug_assert!(
        matches!(
            topic.domain(),
            "schedule" | "flow" | "mail" | "export" | "worker"
        ),
        "encoders cover the typed domains"
    );
    // domain tags are the codec's private enum order — not the wire string.
    let (tag, name_bytes): (u8, Vec<u8>) = match topic {
        JobTopic::Schedule(name) => (1, name.as_str().as_bytes().to_vec()),
        JobTopic::Flow(name) => (2, name.as_str().as_bytes().to_vec()),
        JobTopic::Mail => (3, Vec::new()),
        JobTopic::Export(shard) => (4, shard.index().to_string().into_bytes()),
        JobTopic::DeadLetter => (5, Vec::new()),
    };
    out.push(tag);
    super::canon::put_block(out, &name_bytes);
}

/// Decode the topic field (typed domains preserved round-trip).
fn decode_topic(cur: &mut Canon) -> Result<JobTopic, JobMetaError> {
    let tag = cur.u8()?;
    let name = cur.block_capped(TOPIC_NAME_CAP)?;
    let name = std::str::from_utf8(name).map_err(|_| CanonError::TooLong {
        cap: TOPIC_NAME_CAP,
        got: name.len(),
    })?;
    let topic = match tag {
        1 => JobTopic::Schedule(TopicName::parse(name)?),
        2 => JobTopic::Flow(TopicName::parse(name)?),
        3 if name.is_empty() => JobTopic::Mail,
        4 => JobTopic::Export(ShardId::new(name.parse::<u16>().map_err(|_| {
            CanonError::TooLong {
                cap: TOPIC_NAME_CAP,
                got: name.len(),
            }
        })?)),
        5 if name.is_empty() => JobTopic::DeadLetter,
        _ => {
            return Err(CanonError::Magic {
                found: [tag, 0, 0, 0],
            }
            .into());
        }
    };
    Ok(topic)
}

const TOPIC_NAME_CAP: usize = super::topic::TOPIC_NAME_MAX;

/// Decode a length-prefixed identity field.
fn decode_ident<T>(cur: &mut Canon, into: fn(IdentField) -> T) -> Result<T, JobMetaError> {
    let block = cur.block_capped(IDENT_MAX)?;
    let text = std::str::from_utf8(block).map_err(|_| CanonError::TooLong {
        cap: IDENT_MAX,
        got: block.len(),
    })?;
    let ident = IdentField::parse(text)?;
    debug_assert!(
        !ident.as_str().is_empty(),
        "paranoid: parsed identities are non-empty"
    );
    Ok(into(ident))
}
