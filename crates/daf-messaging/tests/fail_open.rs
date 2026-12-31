//! Fail-open sweep regressions (2026-12-19): frame-label attribution and
//! fabric-profile identity validation.

use daf_messaging::{FabricProfile, SecureMessaging, TransportIdentity};
use thesix::crypto::{Keyring, MlKemSuite};

fn frame() -> (SecureMessaging, daf_messaging::SecureMessage) {
    let keyring = Keyring::generate("failopen-msg").unwrap();
    let messaging = SecureMessaging::new(keyring.clone());
    let ek = keyring.kem_encapsulation_key_bytes().to_vec();
    let msg = messaging
        .send(b"payload", &ek, MlKemSuite::MlKem1024)
        .unwrap();
    (messaging, msg)
}

#[test]
fn receive_refuses_signer_version_and_suite_mismatch() {
    let (messaging, msg) = frame();
    messaging
        .receive(&msg, MlKemSuite::MlKem1024)
        .expect("honest frame opens");

    let mut signer = msg.clone();
    signer.signer_key_id = "someone-else".to_string();
    assert!(messaging.receive(&signer, MlKemSuite::MlKem1024).is_err());

    let mut version = msg.clone();
    version.version += 1;
    assert!(messaging.receive(&version, MlKemSuite::MlKem1024).is_err());

    assert!(
        messaging.receive(&msg, MlKemSuite::MlKem768).is_err(),
        "suite mismatch"
    );

    let mut tenant = msg;
    tenant.sealed.tenant = "tenant-b".to_string();
    assert!(
        messaging.receive(&tenant, MlKemSuite::MlKem1024).is_err(),
        "unminted metadata"
    );
}

#[test]
fn fabric_profile_refuses_nameless_transport_and_empty_envelope() {
    let keyring = Keyring::generate("failopen-fabric").unwrap();
    let messaging = SecureMessaging::new(keyring);
    let nameless = TransportIdentity {
        common_name: String::new(),
        leaf_der: vec![0x30],
        chain_der: vec![vec![0x30]],
    };
    assert!(messaging.fabric_profile(nameless).is_err());

    let profile = FabricProfile {
        transport: TransportIdentity {
            common_name: "node".to_string(),
            leaf_der: vec![0x30],
            chain_der: vec![vec![]],
        },
        envelope: daf_messaging::EnvelopeIdentity {
            key_id: String::new(),
            version: 1,
        },
    };
    assert!(profile.validate().is_err(), "empty chain entry / envelope");
}
