//! The worker substrate: daf-messaging as the job queue where the Directus
//! Node app ran background workers.
//!
//! **Substrate rule (the platform ruling):** daf-messaging is the job
//! substrate wherever Node workers would ALSO have been used. The Node app's
//! worker domains map to typed [`topic::JobTopic`] lanes — the map later
//! directus-rs waves consume:
//!
//! | Node app (Directus `api/src`)         | lane                    | daf-messaging surface          |
//! |---------------------------------------|-------------------------|--------------------------------|
//! | `schedules/` cron jobs (metrics, oauth-cleanup, project, retention, telemetry, tus) | `schedule.<name>` | one worker per cron surface |
//! | `flows.ts` async flow operations      | `flow.<operation>`      | per-operation worker           |
//! | `mailer` outbound queue               | `mail.send`             | the mailer worker              |
//! | export / bulk (fan-out, fan-in)       | `export.<shard>`        | shard workers; fan-in = completion acks + the generation hook |
//!
//! **The Inbox/Outbox program domain, verbatim:** the queue is at-least-once
//! delivery with idempotent consumption keyed `(producer, job_id)` — the
//! dedupe key is [`job::DedupeKey`], derived from the envelope meta so the
//! spec cannot drift from the code. The Import-Export fan-in/out domain is
//! the `export.<shard>` lanes: fan-out is dispatch, fan-in is the per-shard
//! acks (each a `complete` that can bump theSix generations through
//! [`hook::GenerationHook`]).
//!
//! **Sealed at rest:** a job body in the queue is a daf-crypto
//! `SealedEntry` (ML-KEM→AEAD) with the routing metadata chained into the
//! seal; open happens only at consume, with the node keyring, typed
//! rejections on any tamper. The compile-visible tripwire (a `compile_fail`
//! doc test on [`pool::WorkerPool::dispatch`]) proves unsealed dispatch
//! does not type-check; the fabric lane (`config::WorkerTransport::Fabric`)
//! binds every dispatched envelope's identity to the configured
//! `FabricProfile` — no code path descends to a plaintext lane when the
//! fabric is configured (the local lane is always a NAMED decision, as loud
//! as daf-http's `PlaintextConnector`).
//!
//! **Durability:** the pool state machine is in-memory. The optional
//! [`store`] seam (audit #74) persists the whole delivery state — queue,
//! dedupe set, in-flight reservations, dead letters, counters — to a
//! [`store::PoolStore`] after every mutation when a pool is built with
//! [`pool::WorkerPool::with_store`], and restores it at construction:
//! with a store attached, that state survives a restart, in-flight jobs
//! are requeued, and a crash between a handler's run and its persisted
//! ack redelivers the job (at-least-once; idempotency stays keyed
//! `(producer, job_id)`). The events ring and breaker ladders are not
//! persisted. Without a store, nothing survives a restart — see
//! [`store`] for the full statement.
//!
//! **Module layout:** [`topic`] lanes, [`job`] identities/deadlines, [`envelope`]
//! seal + codec, [`failure`] the failure taxonomy (classified through the
//! daf-resilience `RetryClass` authority), [`hook`] the optional
//! generation glue, [`registry`] the object-safe worker trait,
//! [`breaker`] the rung ladder (a loud worker-named view over
//! `daf_resilience::CircuitBreaker` — the transition machine is ONE
//! authority, `theDAF.toml [resilience]`), [`pool`] the state machine +
//! handle (its backoff delegates to `daf_resilience::RetryPolicy`), and
//! [`runner`] the bounded tokio execution with graceful drain.
//!
//! Loom note (testing discipline): `pool::PoolCore` (private) is the
//! scheduling-sensitive state machine (claims, permits, breaker rungs), so
//! the loom model in `worker/loom_model.rs` (feature `loom` —
//! `cargo test -p daf-messaging --features loom loom_model`) drives its
//! transitions under every interleaving — see theDAF.toml
//! `[workers].loom_pool_model`.

pub mod breaker;
pub mod canon;
pub mod config;
pub mod envelope;
pub mod events;
pub mod failure;
pub mod hook;
pub mod job;
// The loom model's items are consumed by its in-module #[test]s (feature
// `loom`); without a test build, silence the then-unused surface.
#[cfg(all(feature = "loom", test))]
pub mod loom_model;
#[cfg(all(feature = "loom", not(test)))]
#[allow(dead_code)]
pub mod loom_model;
pub mod pool;
pub mod registry;
pub mod runner;
pub mod store;
pub mod topic;

pub use config::{
    ConfigError, MAX_BACKOFF_MILLIS_CAP, MAX_BREAKER_THRESHOLD, MAX_CONCURRENCY_CAP,
    MAX_JOB_TIMEOUT_MILLIS_CAP, MAX_PROBE_MILLIS_CAP, MAX_QUEUE_DEPTH_CAP,
    MAX_RETAINED_DEAD_LETTERS, MAX_RETAINED_EVENTS, MAX_TICK_MILLIS_CAP, WorkerPoolConfig,
    WorkerTransport,
};
pub use envelope::{JobBody, JobEnvelope, JobEnvelopeError, SEALED_BODY_MAX};
pub use events::{DeadLetterEntry, DeadLetterWhy, WorkerEvent};
pub use failure::{FAILURE_REASON_MAX, JobFailure};
pub use hook::{GenerationHook, JobCompletion, NoopGenerations};
pub use job::{
    DedupeKey, IDENT_MAX, IdentField, JobDeadline, JobFieldError, JobId, JobMeta, JobMetaError,
    META_CANON_MAX, ProducerId,
};
pub use pool::{
    Claim, CompleteOutcome, DispatchOutcome, DrainReport, PoolMetrics, ReservedJob,
    ResolvedOutcome, WorkerDispatchError, WorkerPool, WorkerPoolError,
};
pub use registry::{Registration, RegistryError, SealedJob, Worker, WorkerCx, WorkerRegistry};
pub use runner::{PoolRunner, ShutdownLatch};
pub use store::{FilePoolStore, MemoryPoolStore, PoolStore, PoolStoreError, RestoreReport};
pub use topic::{JobTopic, NODE_SCHEDULE_SURFACES, ShardId, TOPIC_NAME_MAX, TopicError, TopicName};
