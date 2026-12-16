//! The worker job topic taxonomy: where Node-side worker domains land.
//!
//! "daf-messaging should be used for workers where Node workers would ALSO
//! have been used." This module fixes the naming so a `directus-rs` wave
//! cannot invent a second taxonomy:
//!
//! | Node app (Directus)            | daf-messaging topic            |
//! |--------------------------------|--------------------------------|
//! | `api/src/schedules` cron jobs  | `schedule.<name>`              |
//! | `flows.ts` async flow ops      | `flow.<operation>`             |
//! | `mailer` queue                 | `mail.send`                    |
//! | export / bulk operations       | `export.<shard>`               |
//!
//! The names are grammar-checked at construction (fail closed): lowercase
//! kebab segments, bounded length, one reserved lane
//! (`worker.dead-letter`) that producers may reference but never dispatch
//! into. Topic strings and the strong types round-trip.

use std::fmt;

/// Grammar bound: 1..=48 bytes per topic name segment.
pub const TOPIC_NAME_MAX: usize = 48;

/// The six Node-side cron surfaces (`api/src/schedules`) — the pinned map the
/// `directus-rs` schedules port walks when registering `schedule.*` workers.
pub const NODE_SCHEDULE_SURFACES: [&str; 6] = [
    "metrics",
    "oauth-cleanup",
    "project",
    "retention",
    "telemetry",
    "tus",
];

/// Topic failures — every one is meant to reach the operator who typed it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TopicError {
    #[error("topic name is empty")]
    /// An empty topic name; the grammar floor is 1 byte.
    Empty,
    #[error("topic name is {got} bytes (max {max})")]
    /// The topic string exceeded its grammar cap.
    TooLong {
        /// The grammar's length cap.
        max: usize,
        /// The length the input had.
        got: usize,
    },
    #[error("invalid topic name {name:?}: only [a-z0-9] segments joined by single '-' are allowed")]
    /// The topic string failed the segment grammar.
    Grammar {
        /// The rejected name, quoted for the operator.
        name: String,
    },
    #[error("unknown topic domain {domain:?}: expected schedule|flow|mail|export|worker")]
    /// The domain half named no Node-side worker surface.
    UnknownDomain {
        /// The domain segment that did not resolve.
        domain: String,
    },
    #[error("invalid topic {topic:?}: domain {domain:?} requires {shape}")]
    /// The domain resolved but its remainder violated the domain's grammar.
    BadRest {
        /// The full rejected topic string.
        topic: String,
        /// The domain half, which did resolve.
        domain: String,
        /// What the domain's remainder grammar requires.
        shape: &'static str,
    },
    #[error("invalid export shard {rest:?}: expected a decimal index in 0..={max}")]
    /// The export shard remainder is not a decimal index inside the bound.
    BadShard {
        /// The shard segment that failed to parse as an index.
        rest: String,
        /// The inclusive shard bound.
        max: u16,
    },
}

/// A grammar-checked topic name segment (`[a-z0-9]` joined by single `-`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TopicName {
    text: String,
}

impl TopicName {
    /// Parse + grammar-check. Fail closed: a malformed name never constructs.
    ///
    /// # Errors
    /// [`TopicError`] on empty, over-long or ungrammatical names.
    pub fn parse(text: &str) -> Result<Self, TopicError> {
        let bytes = text.as_bytes();
        if bytes.is_empty() {
            return Err(TopicError::Empty);
        }
        if bytes.len() > TOPIC_NAME_MAX {
            return Err(TopicError::TooLong {
                max: TOPIC_NAME_MAX,
                got: bytes.len(),
            });
        }
        if !is_kebab_segment(bytes) {
            return Err(TopicError::Grammar {
                name: text.to_string(),
            });
        }
        debug_assert!(!text.is_empty(), "grammar check implies non-empty name");
        Ok(Self {
            text: text.to_string(),
        })
    }

    /// The validated segment as `str`.
    pub fn as_str(&self) -> &str {
        debug_assert!(!self.text.is_empty(), "grammar-checked names are non-empty");
        &self.text
    }
}

impl fmt::Display for TopicName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// `[a-z0-9]` runs joined by single `-`; no leading/trailing/double `-`.
fn is_kebab_segment(bytes: &[u8]) -> bool {
    if bytes.is_empty() || bytes[0] == b'-' || bytes[bytes.len() - 1] == b'-' {
        return false;
    }
    let mut prev_dash = false;
    for b in bytes {
        let alnum = b.is_ascii_lowercase() || b.is_ascii_digit();
        if *b == b'-' {
            if prev_dash {
                return false;
            }
            prev_dash = true;
            continue;
        }
        if !alnum {
            return false;
        }
        prev_dash = false;
    }
    true
}

/// An export/bulk fan-out shard index (the `export.<shard>` suffix).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ShardId {
    index: u16,
}

impl ShardId {
    /// New shard index (u16, inherently bounded).
    pub fn new(index: u16) -> Self {
        debug_assert!(!index.to_string().is_empty(), "the shard renders its index");
        Self { index }
    }
    /// The shard index.
    pub fn index(self) -> u16 {
        debug_assert!(
            !self.index.to_string().is_empty(),
            "the rendered shard names its index"
        );
        self.index
    }
}

impl fmt::Display for ShardId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.index)
    }
}

/// The typed job-topic domains. `Display` and [`JobTopic::parse`] are exact
/// inverses — the wire/queue string is always the canonical one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum JobTopic {
    /// `schedule.<name>` — cron-scheduled work (`api/src/schedules`).
    Schedule(TopicName),
    /// `flow.<operation>` — async flow operations (`api/src/flows`).
    Flow(TopicName),
    /// `mail.send` — the mailer queue domain.
    Mail,
    /// `export.<shard>` — export/bulk fan-out shards.
    Export(ShardId),
    /// `worker.dead-letter` — reserved: the dead-letter lane. Producers may
    /// name it (routing tables do); dispatch rejects it (typed).
    DeadLetter,
}

impl JobTopic {
    /// The domain label, mirroring the first segment of the wire string.
    pub fn domain(&self) -> &'static str {
        debug_assert!(
            matches!(
                self,
                JobTopic::Schedule(_)
                    | JobTopic::Flow(_)
                    | JobTopic::Mail
                    | JobTopic::Export(_)
                    | JobTopic::DeadLetter
            ),
            "the domain table covers every variant"
        );
        match self {
            JobTopic::Schedule(_) => "schedule",
            JobTopic::Flow(_) => "flow",
            JobTopic::Mail => "mail",
            JobTopic::Export(_) => "export",
            JobTopic::DeadLetter => "worker",
        }
    }

    /// Parse the canonical wire string back into the typed topic.
    ///
    /// # Errors
    /// [`TopicError`] — the string must be the canonical shape.
    pub fn parse(topic: &str) -> Result<Self, TopicError> {
        let (domain, rest) = topic.split_once('.').ok_or_else(|| TopicError::BadRest {
            topic: topic.to_string(),
            domain: "(none)".into(),
            shape: "<domain>.<rest>",
        })?;
        match domain {
            "schedule" => Ok(JobTopic::Schedule(TopicName::parse(rest)?)),
            "flow" => Ok(JobTopic::Flow(TopicName::parse(rest)?)),
            "mail" => {
                if rest != "send" {
                    return Err(TopicError::BadRest {
                        topic: topic.to_string(),
                        domain: "mail".into(),
                        shape: "mail.send (exact)",
                    });
                }
                Ok(JobTopic::Mail)
            }
            "export" => {
                let index = parse_shard(rest)?;
                Ok(JobTopic::Export(ShardId::new(index)))
            }
            "worker" => {
                if rest != "dead-letter" {
                    return Err(TopicError::BadRest {
                        topic: topic.to_string(),
                        domain: "worker".into(),
                        shape: "worker.dead-letter (exact, reserved)",
                    });
                }
                Ok(JobTopic::DeadLetter)
            }
            other => Err(TopicError::UnknownDomain {
                domain: other.to_string(),
            }),
        }
    }

    /// True when this topic is a producer lane (not the reserved dead-letter).
    pub fn is_producible(&self) -> bool {
        let producible = !matches!(self, JobTopic::DeadLetter);
        debug_assert!(
            JobTopic::DeadLetter.to_string() == "worker.dead-letter",
            "the reserved lane is the one that cannot be produced"
        );
        producible
    }
}

impl fmt::Display for JobTopic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug_assert!(
            matches!(
                self.domain(),
                "schedule" | "flow" | "mail" | "export" | "worker"
            ),
            "the wire prefix is one of the fixed domains"
        );
        match self {
            JobTopic::Schedule(name) => write!(f, "schedule.{name}"),
            JobTopic::Flow(name) => write!(f, "flow.{name}"),
            JobTopic::Mail => f.write_str("mail.send"),
            JobTopic::Export(shard) => write!(f, "export.{shard}"),
            JobTopic::DeadLetter => f.write_str("worker.dead-letter"),
        }
    }
}

/// Export shard parse: decimal only (1..=5 digits, fits `u16`).
fn parse_shard(rest: &str) -> Result<u16, TopicError> {
    let digits = rest.as_bytes();
    let in_shape = !digits.is_empty() && digits.len() <= 5 && digits.iter().all(u8::is_ascii_digit);
    if !in_shape {
        return Err(TopicError::BadShard {
            rest: rest.to_string(),
            max: u16::MAX,
        });
    }
    let value = rest.parse::<u16>().map_err(|_| TopicError::BadShard {
        rest: rest.to_string(),
        max: u16::MAX,
    })?;
    debug_assert!(
        rest.parse::<u16>().is_ok(),
        "digit shape implies u16 parse (re-checked on the same shape)"
    );
    Ok(value)
}

/// Convenience for adapters (tests, the directus-rs port) minting schedule
/// lanes: `schedule.<name>` from a validated segment.
///
/// # Errors
/// [`TopicError`] — the topic grammar.
pub fn schedule_topic(name: &str) -> Result<JobTopic, TopicError> {
    let name = TopicName::parse(name)?;
    debug_assert!(!name.as_str().is_empty(), "a parsed segment is non-empty");
    Ok(JobTopic::Schedule(name))
}
