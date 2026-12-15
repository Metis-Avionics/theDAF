//! Sealed-envelope proofs: at-rest sealing, the meta-chain, the canonical
//! codec, and the typed negative cases (unknown identity, tamper, malformed).
//! Proptest drives the codec boundary per the program's testing discipline.
//!
//! Contract rows: `workers.body_at_rest_sealed`, `workers.prophecy` — see
//! theDAF.toml [workers].

use daf_crypto::Keyring;
use daf_messaging::worker::envelope::{JobEnvelope, JobEnvelopeError, SEALED_BODY_MAX};
use daf_messaging::worker::job::{JobDeadline, JobFieldError, JobId, JobMeta, ProducerId};
use daf_messaging::worker::topic::{JobTopic, ShardId, TopicName};

fn keys(id: &str) -> Keyring {
    Keyring::generate(id).unwrap()
}

fn meta(producer: &str, job: &str, at: u64) -> JobMeta {
    JobMeta::new(
        JobTopic::Mail,
        ProducerId::parse(producer).unwrap(),
        JobId::parse(job).unwrap(),
        at,
    )
    .unwrap()
}

#[test]
fn the_job_body_is_sealed_at_rest_and_opens_only_with_the_node_keys() {
    let node = keys("worker-node");
    let envelope = JobEnvelope::seal(
        &node,
        meta("sched", "job-1", 1_700_000_000),
        b"retention pass",
    )
    .unwrap();
    // at rest: the envelope carries ciphertext, and the body is nowhere in plaintext
    let canonical = envelope.to_canonical_bytes();
    assert!(
        !canonical
            .windows(b"retention pass".len())
            .any(|w| w == b"retention pass"),
        "no plaintext body may ride the canonical envelope bytes"
    );
    assert_eq!(envelope.sealed.key_id, "worker-node");
    let body = envelope.open(&node).unwrap();
    assert_eq!(body.payload, b"retention pass");
    assert_eq!(body.meta.job_id.as_str(), "job-1");
    assert_eq!(body.meta.producer.as_str(), "sched");
}

#[test]
fn unknown_identity_is_a_typed_reject() {
    let producer_node = keys("origin-node");
    let consumer_node = keys("worker-node");
    assert_ne!(producer_node.key_id(), consumer_node.key_id());
    let envelope = JobEnvelope::seal(
        &producer_node,
        meta("sched", "foreign", 1_700_000_000),
        b"body",
    )
    .unwrap();
    // ML-KEM (FIPS-203) uses implicit rejection: decapsulating a ciphertext
    // sealed to a foreign encapsulation key yields a random shared secret,
    // so the AEAD open fails — the node keys never see the payload, and the
    // failure is a typed reject either way (InvalidKey where decapsulation
    // errors, SealTampered where the implicit-rejection secret mismatches
    // the AEAD tag).
    let err = envelope.open(&consumer_node).unwrap_err();
    assert!(
        matches!(
            err,
            JobEnvelopeError::UnknownIdentity | JobEnvelopeError::SealTampered
        ),
        "the foreign keyring is a loud typed reject: {err}"
    );
    assert_ne!(
        err,
        JobEnvelopeError::MetaChainMismatch,
        "the chain is unrelated to foreign keys"
    );
}

#[test]
fn tampered_body_is_a_typed_reject() {
    let node = keys("seal-tamper");
    let mut envelope =
        JobEnvelope::seal(&node, meta("sched", "tamper", 1_700_000_000), b"body").unwrap();
    envelope.sealed.aead_ciphertext[0] ^= 0x01;
    let err = envelope.open(&node).unwrap_err();
    assert!(
        matches!(err, JobEnvelopeError::SealTampered),
        "AEAD tamper is a typed reject: {err}"
    );
}

#[test]
fn tampered_routing_meta_breaks_the_meta_chain_not_the_parse() {
    let node = keys("meta-chain");
    let mut envelope =
        JobEnvelope::seal(&node, meta("sched", "chained", 1_700_000_000), b"body").unwrap();
    // created_at drifts 1_700_000_000 -> +1: parses fine as meta but
    // disagrees with the sealed chain
    envelope.meta.created_unix_seconds += 1;
    let err = envelope.open(&node).unwrap_err();
    assert!(
        matches!(err, JobEnvelopeError::MetaChainMismatch),
        "routing metadata is bound into the seal: {err}"
    );
}

#[test]
fn the_chain_is_attempts_free_so_retries_do_not_break_the_seal() {
    let node = keys("chain-attempts");
    let mut envelope =
        JobEnvelope::seal(&node, meta("sched", "retried", 1_700_000_000), b"body").unwrap();
    // the attempt counter legitimately counts consumed attempts
    envelope.meta.attempts = 2;
    let body = envelope.open(&node).unwrap();
    assert_eq!(
        body.payload, b"body",
        "attempt drift is not a tamper signal"
    );
    assert_eq!(body.meta.attempts, 2);
}

#[test]
fn deadline_field_is_validated_now() {
    assert!(matches!(
        JobDeadline::from_unix_seconds(0),
        Err(JobFieldError::DeadlineZero)
    ));
    let deadline = JobDeadline::from_unix_seconds(1_700_001_000).unwrap();
    assert_eq!(deadline.unix_seconds(), 1_700_001_000);
    // shape-only monotonic check; horizon policy arrives with the consumer
    assert!(!deadline.is_past(1_700_000_999));
    assert!(deadline.is_past(1_700_001_000));
    let with_deadline = meta("sched", "timed", 1)
        .with_deadline(1_700_001_000)
        .unwrap();
    assert_eq!(
        with_deadline.deadline.map(JobDeadline::unix_seconds),
        Some(1_700_001_000)
    );
    assert!(meta("sched", "bad", 1).with_deadline(0).is_err());
}

#[test]
fn canonical_envelope_bytes_round_trip() {
    let node = keys("codec");
    let m = meta("flows", "op-9", 1_700_000_001);
    let envelope = JobEnvelope::seal(&node, m, &[1u8, 2, 3]).unwrap();
    let bytes = envelope.to_canonical_bytes();
    let decoded = JobEnvelope::from_canonical_bytes(&bytes).unwrap();
    assert_eq!(decoded.meta, envelope.meta);
    assert_eq!(decoded.sealed, envelope.sealed);
    assert_eq!(decoded.open(&node).unwrap().payload, vec![1u8, 2, 3]);
}

#[test]
fn canonical_envelope_rejects_truncation_and_margins() {
    let node = keys("codec-neg");
    let bytes = JobEnvelope::seal(&node, meta("flows", "neg-1", 7), b"payload")
        .unwrap()
        .to_canonical_bytes();
    // truncated forms are typed rejects
    for cut in [0usize, 1, 4, 5, 9, 40] {
        assert!(
            JobEnvelope::from_canonical_bytes(&bytes[..cut.min(bytes.len())]).is_err(),
            "cut at {cut} rejected"
        );
    }
    // trailing bytes are a loud reject (exact consumption)
    let mut padded = bytes.clone();
    padded.push(0);
    assert!(JobEnvelope::from_canonical_bytes(&padded).is_err());
    // a poisoned magic is a loud reject
    let mut magic_flipped = bytes;
    magic_flipped[1] ^= 0xff;
    assert!(JobEnvelope::from_canonical_bytes(&magic_flipped).is_err());
    const _: () = assert!(SEALED_BODY_MAX > 0, "the codec bound names itself");
}

// ── proptest battery: the codec boundary (program testing discipline) ──────

use proptest::prelude::*;

fn kebab_names() -> impl Strategy<Value = String> {
    "[a-z0-9]{1,12}".prop_filter("kebab-clean names", |n| TopicName::parse(n).is_ok())
}

fn topic_strategy() -> impl Strategy<Value = JobTopic> {
    prop_oneof![
        kebab_names().prop_map(|n| JobTopic::Schedule(TopicName::parse(&n).unwrap())),
        kebab_names().prop_map(|n| JobTopic::Flow(TopicName::parse(&n).unwrap())),
        Just(JobTopic::Mail),
        (0u16..16_384).prop_map(|i| JobTopic::Export(ShardId::new(i))),
    ]
}

fn identity_strategy() -> impl Strategy<Value = String> {
    "[A-Za-z][A-Za-z0-9_.-]{0,20}"
}

fn meta_strategy() -> impl Strategy<Value = JobMeta> {
    (
        topic_strategy(),
        identity_strategy(),
        identity_strategy(),
        1_700_000_000u64..1_900_000_000u64,
        0u8..3u8,
    )
        .prop_map(|(topic, producer, job, at, attempts)| {
            let mut m = JobMeta::new(
                topic,
                ProducerId::parse(&producer).unwrap(),
                JobId::parse(&job).unwrap(),
                at,
            )
            .unwrap();
            m = JobMeta { attempts, ..m };
            if attempts % 2 == 0 {
                m = m.with_deadline(at + 3_600).unwrap();
            }
            m
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn arbitrary_payloads_seal_open_round_trip(
        m in meta_strategy(),
        body in proptest::collection::vec(any::<u8>(), 0..512),
    ) {
        let keys = Keyring::generate("proptest-node").unwrap();
        let envelope = JobEnvelope::seal(&keys, m, &body).unwrap();
        let bytes = envelope.to_canonical_bytes();
        let decoded = JobEnvelope::from_canonical_bytes(&bytes).unwrap();
        prop_assert_eq!(&decoded.meta, &envelope.meta);
        prop_assert_eq!(&decoded.sealed, &envelope.sealed);
        let opened = decoded.open(&keys).unwrap();
        prop_assert_eq!(opened.payload, body);
        prop_assert!(!bytes.is_empty(), "the codec emits canonical bytes");
    }

    #[test]
    fn tampering_any_byte_of_the_codec_rejects_loud(
        m in meta_strategy(),
        body in proptest::collection::vec(any::<u8>(), 1..128),
        tamper_index in 0usize..4096,
        tamper_bit in 0u8..8,
    ) {
        let keys = Keyring::generate("proptest-tamper").unwrap();
        let bytes = JobEnvelope::seal(&keys, m.clone(), &body).unwrap().to_canonical_bytes();
        let mut tampered = bytes;
        let i = tamper_index % tampered.len();
        tampered[i] ^= 1u8 << tamper_bit;
        // loud typed rejection in BOTH arms: decode rejects, or decode
        // succeeds and the sealed open/meta-chain rejects. Never a wrong
        // payload, never a silent accept.
        match JobEnvelope::from_canonical_bytes(&tampered) {
            Err(_) => { /* decode-level reject */ }
            Ok(decoded) => {
                prop_assert!(keys.open(&decoded.sealed).is_err() || decoded.open(&keys).is_err(),
                    "a changed byte must not reopen to the same job");
                let _ = &m;
            }
        }
    }
}
