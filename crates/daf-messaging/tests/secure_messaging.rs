//! Secure messaging round-trip and tamper rejection.

use daf_messaging::{MessagingError, SecureMessaging};
use thesix::crypto::{Keyring, MlKemSuite};

#[test]
fn secure_round_trip_seals_and_verifies() {
    let keyring = Keyring::generate("messaging-test").unwrap();
    let messaging = SecureMessaging::new(keyring.clone());
    let payload = b"the quick brown fox";
    let ek = keyring.kem_encapsulation_key_bytes().to_vec();

    let message = messaging.send(payload, &ek, MlKemSuite::MlKem1024).unwrap();
    assert_eq!(message.signer_key_id, "messaging-test");
    assert!(!message.signature.is_empty());

    let opened = messaging.receive(&message, MlKemSuite::MlKem1024).unwrap();
    assert_eq!(opened, payload);
}

#[test]
fn tampered_signature_is_rejected_before_open() {
    let keyring = Keyring::generate("messaging-tamper").unwrap();
    let messaging = SecureMessaging::new(keyring.clone());
    let ek = keyring.kem_encapsulation_key_bytes().to_vec();
    let mut message = messaging
        .send(b"payload", &ek, MlKemSuite::MlKem1024)
        .unwrap();
    message.signature[0] ^= 0xff;

    assert!(matches!(
        messaging.receive(&message, MlKemSuite::MlKem1024),
        Err(MessagingError::Pqc(_))
    ));
}

#[test]
fn empty_payload_still_round_trips() {
    let keyring = Keyring::generate("messaging-empty").unwrap();
    let messaging = SecureMessaging::new(keyring.clone());
    let ek = keyring.kem_encapsulation_key_bytes().to_vec();
    let message = messaging.send(b"", &ek, MlKemSuite::MlKem1024).unwrap();
    assert_eq!(
        messaging.receive(&message, MlKemSuite::MlKem1024).unwrap(),
        Vec::<u8>::new()
    );
}
