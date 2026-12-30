//! The worker-substrate TRIPWIRES — the MCP-lane doctrine mirrored
//! internally: no code path builds a plaintext lane when a FabricProfile is
//! configured, the fabric binds every dispatched envelope's identity, the
//! named local lane never claims mTLS, and unsealed dispatch does not
//! compile (the compile_fail doctest on `WorkerPool::dispatch`).
//!
//! Contract rows: `workers.transport_tripwire`, `workers.soak` (the storm
//! lives in `worker_runner.rs`) — see theDAF.toml [workers].

use daf_crypto::Keyring;
use daf_messaging::transport::{FabricProfile, TransportIdentity, TransportKind};
use daf_messaging::worker::config::{WorkerPoolConfig, WorkerTransport};
use daf_messaging::worker::failure::JobFailure;
use daf_messaging::worker::hook::NoopGenerations;
use daf_messaging::worker::job::{JobId, JobMeta, ProducerId};
use daf_messaging::worker::pool::{DispatchOutcome, WorkerDispatchError, WorkerPool};
use daf_messaging::worker::registry::{SealedJob, Worker, WorkerCx, WorkerRegistry};
use daf_messaging::worker::topic::JobTopic;
use std::sync::Arc;

fn keys(node: &str) -> Keyring {
    Keyring::generate(node).unwrap()
}

fn mail_meta(job: &str) -> JobMeta {
    JobMeta::new(
        JobTopic::Mail,
        ProducerId::parse("sched").unwrap(),
        JobId::parse(job).unwrap(),
        1_700_000_000,
    )
    .unwrap()
}

fn config(transport: WorkerTransport) -> WorkerPoolConfig {
    WorkerPoolConfig {
        max_concurrent_jobs: 2,
        max_queue_depth: 4,
        max_attempts: 2,
        backoff_base_millis: 50,
        backoff_max_millis: 400,
        breaker_failure_threshold: 2,
        breaker_probe_millis: 30,
        job_timeout_millis: 1_000,
        tick_millis: 1,
        max_retained_dead_letters: 3,
        max_retained_events: 32,
        transport,
    }
}

struct MailWorker;

#[async_trait::async_trait]
impl Worker for MailWorker {
    fn name(&self) -> &str {
        "mail-worker"
    }
    fn topics(&self) -> Vec<JobTopic> {
        vec![JobTopic::Mail]
    }
    async fn handle(&self, _job: &SealedJob, _cx: &WorkerCx) -> Result<(), JobFailure> {
        Ok(())
    }
}

fn transport_identity() -> TransportIdentity {
    TransportIdentity {
        common_name: "fabric-pool-1".to_string(),
        leaf_der: vec![0x30, 0xA0, 0x01],
        chain_der: vec![vec![0x30, 0x09, 0x60]],
    }
}

fn fabric_profile(keys_id: &str, version: u32) -> FabricProfile {
    FabricProfile {
        transport: transport_identity(),
        envelope: daf_messaging::transport::EnvelopeIdentity {
            key_id: keys_id.to_string(),
            version,
        },
    }
}

#[test]
fn a_configured_fabric_profile_binds_the_mtls_lane_and_never_a_plaintext_one() {
    let pool_keys = keys("fabric-pool");
    let mut registry = WorkerRegistry::new();
    registry.register(Arc::new(MailWorker)).unwrap();
    let profile = fabric_profile(pool_keys.key_id(), pool_keys.version());
    let pool = WorkerPool::new(
        config(WorkerTransport::Fabric(profile)),
        registry,
        Arc::new(pool_keys.clone()),
        Arc::new(NoopGenerations),
    )
    .unwrap();
    // the tripwire report: a fabric-configured pool IS the mtls lane
    assert_eq!(pool.transport_kind(), TransportKind::Mtls);
    // envelopes sealed to the SAME key identity ride it
    let envelope = daf_messaging::worker::JobEnvelope::seal(
        &pool_keys,
        mail_meta("in-fabric"),
        b"fabric body",
    )
    .unwrap();
    assert!(matches!(
        pool.dispatch(envelope),
        Ok(DispatchOutcome::Accepted { .. })
    ));
    // and NO code path reports plaintext under the fabric configuration
    assert_ne!(pool.transport_kind(), TransportKind::Plaintext);
}

#[test]
fn a_foreign_keyring_cannot_ride_a_configured_fabric() {
    let pool_keys = keys("fabric-pool");
    let foreign = keys("foreign-node");
    let mut registry = WorkerRegistry::new();
    registry.register(Arc::new(MailWorker)).unwrap();
    let profile = fabric_profile(pool_keys.key_id(), pool_keys.version());
    let pool = WorkerPool::new(
        config(WorkerTransport::Fabric(profile)),
        registry,
        Arc::new(pool_keys),
        Arc::new(NoopGenerations),
    )
    .unwrap();
    // the foreign node seals with ITS OWN key id (an unaligned envelope)
    let envelope =
        daf_messaging::worker::JobEnvelope::seal(&foreign, mail_meta("intruder"), b"body").unwrap();
    assert_ne!(envelope.sealed.key_id, "fabric-pool");
    let err = pool.dispatch(envelope).unwrap_err();
    assert!(
        matches!(err, WorkerDispatchError::EnvelopeIdentityMismatch { .. }),
        "the fabric rejects the unaligned envelope identity: {err:?}"
    );
    assert_eq!(pool.metrics().dispatches, 0, "nothing crossed the fabric");
}

#[test]
fn the_named_plaintext_lane_reports_itself_honestly() {
    let mut registry = WorkerRegistry::new();
    registry.register(Arc::new(MailWorker)).unwrap();
    let pool = WorkerPool::new(
        config(WorkerTransport::NamedPlaintextLocal),
        registry,
        Arc::new(keys("local-pool")),
        Arc::new(NoopGenerations),
    )
    .unwrap();
    // as loud as daf-http's PlaintextConnector: the local lane names itself
    assert_eq!(pool.transport_kind(), TransportKind::Plaintext);
    assert_ne!(pool.transport_kind(), TransportKind::Mtls);
    // and no mTLS status is claimed by any accessor
    let reported = format!("lane={}", pool.transport_kind());
    assert!(
        reported.contains("plaintext") && !reported.contains("mtls"),
        "{reported}"
    );
}
