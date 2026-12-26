//! Unhappy-path proofs for daf-messaging boundaries the happy batteries did
//! not walk: secure-message receive against foreign/unsigned/tampered
//! frames, every `WorkerPoolConfig` bound, and arbitrary bytes at the
//! canonical envelope + topic codecs (bounded fuzz, default gate).

use daf_messaging::worker::config::{ConfigError, WorkerPoolConfig, WorkerTransport};
use daf_messaging::worker::envelope::JobEnvelope;
use daf_messaging::worker::topic::JobTopic;
use daf_messaging::{MessagingError, SecureMessaging};
use thesix::crypto::{Keyring, MlKemSuite};

fn valid_config() -> WorkerPoolConfig {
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
        transport: WorkerTransport::NamedPlaintextLocal,
    }
}

#[test]
fn every_worker_pool_config_bound_refuses_typed() {
    assert!(valid_config().validate().is_ok(), "fixture is valid");
    // (label, mutation, field the refusal must name)
    let cases: Vec<(&str, WorkerPoolConfig, &str)> = vec![
        (
            "zero concurrency",
            WorkerPoolConfig {
                max_concurrent_jobs: 0,
                ..valid_config()
            },
            "max_concurrent_jobs",
        ),
        (
            "over-cap concurrency",
            WorkerPoolConfig {
                max_concurrent_jobs: 4097,
                ..valid_config()
            },
            "max_concurrent_jobs",
        ),
        (
            "zero queue depth",
            WorkerPoolConfig {
                max_queue_depth: 0,
                ..valid_config()
            },
            "max_queue_depth",
        ),
        (
            "zero attempts",
            WorkerPoolConfig {
                max_attempts: 0,
                ..valid_config()
            },
            "max_attempts",
        ),
        (
            "zero breaker threshold",
            WorkerPoolConfig {
                breaker_failure_threshold: 0,
                ..valid_config()
            },
            "breaker_failure_threshold",
        ),
        (
            "zero backoff base",
            WorkerPoolConfig {
                backoff_base_millis: 0,
                ..valid_config()
            },
            "backoff_max_millis",
        ),
        (
            "backoff max below base",
            WorkerPoolConfig {
                backoff_base_millis: 500,
                backoff_max_millis: 400,
                ..valid_config()
            },
            "backoff_max_millis",
        ),
        (
            "backoff over cap",
            WorkerPoolConfig {
                backoff_base_millis: 900_001,
                backoff_max_millis: 900_001,
                ..valid_config()
            },
            "backoff_base_millis",
        ),
        (
            "zero probe window",
            WorkerPoolConfig {
                breaker_probe_millis: 0,
                ..valid_config()
            },
            "breaker_probe_millis",
        ),
        (
            "probe window over cap",
            WorkerPoolConfig {
                breaker_probe_millis: 900_001,
                ..valid_config()
            },
            "breaker_probe_millis",
        ),
        (
            "zero job timeout",
            WorkerPoolConfig {
                job_timeout_millis: 0,
                ..valid_config()
            },
            "job_timeout_millis",
        ),
        (
            "job timeout over cap",
            WorkerPoolConfig {
                job_timeout_millis: 3_600_001,
                ..valid_config()
            },
            "job_timeout_millis",
        ),
        (
            "zero tick",
            WorkerPoolConfig {
                tick_millis: 0,
                ..valid_config()
            },
            "tick_millis",
        ),
        (
            "tick over cap",
            WorkerPoolConfig {
                tick_millis: 10_001,
                ..valid_config()
            },
            "tick_millis",
        ),
        (
            "zero dead-letter retention",
            WorkerPoolConfig {
                max_retained_dead_letters: 0,
                ..valid_config()
            },
            "max_retained_dead_letters",
        ),
        (
            "dead-letter retention over cap",
            WorkerPoolConfig {
                max_retained_dead_letters: 10_001,
                ..valid_config()
            },
            "max_retained_dead_letters",
        ),
        (
            "zero event retention",
            WorkerPoolConfig {
                max_retained_events: 0,
                ..valid_config()
            },
            "max_retained_events",
        ),
        (
            "event retention over cap",
            WorkerPoolConfig {
                max_retained_events: 4_097,
                ..valid_config()
            },
            "max_retained_events",
        ),
    ];
    for (label, config, field) in cases {
        match config.validate() {
            Err(ConfigError::Policy { field: named, .. }) => {
                assert_eq!(named, field, "{label} names its field")
            }
            Ok(()) => panic!("{label}: invalid config validated Ok"),
        }
    }
}

#[test]
fn secure_receive_refuses_foreign_unsigned_and_tampered_frames() {
    let sender_keyring = Keyring::generate("unhappy-sender").unwrap();
    let sender = SecureMessaging::new(sender_keyring.clone());
    let ek = sender_keyring.kem_encapsulation_key_bytes().to_vec();
    let message = sender.send(b"payload", &ek, MlKemSuite::MlKem1024).unwrap();

    // Foreign node: neither the signer nor the recipient key is known there.
    let foreign = SecureMessaging::new(Keyring::generate("unhappy-foreign").unwrap());
    assert!(
        matches!(
            foreign.receive(&message, MlKemSuite::MlKem1024),
            Err(MessagingError::Pqc(_))
        ),
        "foreign keyring cannot receive"
    );

    // Unsigned frame.
    let mut unsigned = message.clone();
    unsigned.signature.clear();
    assert!(
        sender.receive(&unsigned, MlKemSuite::MlKem1024).is_err(),
        "empty signature"
    );

    // Unknown signer identity.
    let mut unknown_signer = message.clone();
    unknown_signer.signer_key_id = "no-such-node".to_string();
    assert!(
        sender
            .receive(&unknown_signer, MlKemSuite::MlKem1024)
            .is_err(),
        "unknown signer"
    );

    // Tampered sealed fields: the ML-DSA canonical bytes bind kem_ct,
    // aead_ct, key_id and version — each flip must refuse before open.
    let mut kem_tampered = message.clone();
    kem_tampered.sealed.kem_ciphertext[0] ^= 0xff;
    assert!(
        sender
            .receive(&kem_tampered, MlKemSuite::MlKem1024)
            .is_err(),
        "kem_ct tamper"
    );

    let mut aead_tampered = message.clone();
    aead_tampered.sealed.aead_ciphertext[0] ^= 0xff;
    assert!(
        sender
            .receive(&aead_tampered, MlKemSuite::MlKem1024)
            .is_err(),
        "aead_ct tamper"
    );

    let mut version_tampered = message.clone();
    version_tampered.sealed.version = version_tampered.sealed.version.wrapping_add(1);
    assert!(
        sender
            .receive(&version_tampered, MlKemSuite::MlKem1024)
            .is_err(),
        "version tamper"
    );

    let mut key_tampered = message;
    key_tampered.sealed.key_id = "unhappy-foreign".to_string();
    assert!(
        sender
            .receive(&key_tampered, MlKemSuite::MlKem1024)
            .is_err(),
        "key_id tamper"
    );
}

#[test]
fn secure_send_refuses_an_empty_recipient_key() {
    let messaging = SecureMessaging::new(Keyring::generate("unhappy-empty-ek").unwrap());
    assert!(
        messaging
            .send(b"payload", &[], MlKemSuite::MlKem1024)
            .is_err(),
        "empty ML-KEM encapsulation key is a typed refusal, not a panic"
    );
    assert!(
        messaging
            .send(b"payload", &[0u8; 16], MlKemSuite::MlKem1024)
            .is_err(),
        "truncated ML-KEM encapsulation key"
    );
}

// ── bounded fuzz / proptest ─────────────────────────────────────────────────

mod prop {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn arbitrary_bytes_never_panic_the_canonical_envelope_codec(
            bytes in proptest::collection::vec(any::<u8>(), 0..2048),
        ) {
            // Typed refusal or a decodable envelope; never a panic. A
            // decodable envelope must re-encode to the same bytes (the
            // codec is canonical, so decode∘encode is identity).
            if let Ok(envelope) = JobEnvelope::from_canonical_bytes(&bytes) {
                prop_assert_eq!(envelope.to_canonical_bytes(), bytes);
            }
        }

        #[test]
        fn arbitrary_topic_strings_never_panic_and_round_trip_when_valid(
            text in ".{0,80}",
        ) {
            if let Ok(topic) = JobTopic::parse(&text) {
                // Canonical form round-trips (e.g. export.007 -> export.7).
                prop_assert_eq!(JobTopic::parse(&topic.to_string()).unwrap(), topic);
            }
        }

        #[test]
        fn config_validation_ok_implies_every_bound_holds(
            max_concurrent_jobs in any::<u16>(),
            max_queue_depth in any::<u16>(),
            max_attempts in any::<u8>(),
            backoff_base_millis in any::<u32>(),
            backoff_max_millis in any::<u32>(),
            breaker_failure_threshold in any::<u8>(),
            breaker_probe_millis in any::<u32>(),
            job_timeout_millis in any::<u32>(),
            tick_millis in any::<u32>(),
            max_retained_dead_letters in any::<u16>(),
            max_retained_events in any::<u16>(),
        ) {
            let config = WorkerPoolConfig {
                max_concurrent_jobs,
                max_queue_depth,
                max_attempts,
                backoff_base_millis,
                backoff_max_millis,
                breaker_failure_threshold,
                breaker_probe_millis,
                job_timeout_millis,
                tick_millis,
                max_retained_dead_letters,
                max_retained_events,
                transport: WorkerTransport::NamedPlaintextLocal,
            };
            if config.validate().is_ok() {
                prop_assert!((1..=4096).contains(&max_concurrent_jobs));
                prop_assert!(max_queue_depth >= 1);
                prop_assert!(max_attempts >= 1);
                prop_assert!(breaker_failure_threshold >= 1);
                prop_assert!(backoff_base_millis >= 1);
                prop_assert!(backoff_max_millis >= backoff_base_millis);
                prop_assert!(backoff_max_millis <= 900_000);
                prop_assert!((1..=900_000).contains(&breaker_probe_millis));
                prop_assert!((1..=3_600_000).contains(&job_timeout_millis));
                prop_assert!((1..=10_000).contains(&tick_millis));
                prop_assert!((1..=10_000).contains(&max_retained_dead_letters));
                prop_assert!((1..=4_096).contains(&max_retained_events));
            }
        }
    }
}

#[test]
fn oversized_job_body_is_refused_before_sealing() {
    use daf_messaging::worker::envelope::{JobEnvelopeError, SEALED_BODY_MAX};
    use daf_messaging::worker::job::{JobId, JobMeta, ProducerId};

    let node = Keyring::generate("unhappy-oversized").unwrap();
    let meta = JobMeta::new(
        JobTopic::Mail,
        ProducerId::parse("sched").unwrap(),
        JobId::parse("oversized").unwrap(),
        1_700_000_000,
    )
    .unwrap();
    let body = vec![0u8; SEALED_BODY_MAX + 1];
    assert!(
        matches!(
            JobEnvelope::seal(&node, meta, &body),
            Err(JobEnvelopeError::SealedRecord(_))
        ),
        "over-cap body refused typed before sealing"
    );
}
