//! `daf-crypto` behavioral spec: the canonical-bytes contract, the keyring
//! handle envelope, and the JSON codec. Byte-identical is the point — the
//! moved logic must produce the moved bytes.

use daf_crypto::{
    DafKeyring, Keyring, KeyringGenerateError, MlKemSuite, PqcError, SealedEntry,
    sealed_canonical_bytes, sealed_from_json, sealed_to_json, sign_entry, sign_sealed,
    verify_entry, verify_sealed,
};

fn handcrafted_entry() -> SealedEntry {
    SealedEntry {
        kem_suite: "MlKem1024".to_string(),
        key_id: "kid".to_string(),
        version: 7,
        kem_ciphertext: vec![0x01, 0x02],
        aead_nonce: vec![0x00; 12],
        aead_ciphertext: vec![0x03],
        tenant: "daf".to_string(),
        key: vec![],
        generation: 0,
    }
}

#[test]
fn sealed_canonical_bytes_are_the_documented_concatenation() {
    let sealed = handcrafted_entry();
    assert_eq!(
        sealed_canonical_bytes(&sealed),
        [
            &[0x01u8, 0x02][..],
            &[0x03][..],
            b"kid".as_slice(),
            &7u32.to_be_bytes()[..],
        ]
        .concat()
    );
    // No length prefixes, no separators — the `key_id` runs in raw.
    assert_eq!(sealed_canonical_bytes(&sealed).len(), 2 + 1 + 3 + 4);
}

#[test]
fn canonical_bytes_sign_exactly_kem_ct_aead_ct_key_id_version() {
    let mut first = handcrafted_entry();
    let mut second = first.clone();
    // Fields outside the concatenation must not move the canonical bytes.
    first.tenant = "other".to_string();
    second.generation = 99;
    first.aead_nonce = vec![0xff; 12];
    assert_eq!(
        sealed_canonical_bytes(&first),
        sealed_canonical_bytes(&second)
    );
    // A change to any signed segment must move them.
    second.version = 8;
    assert_ne!(
        sealed_canonical_bytes(&first),
        sealed_canonical_bytes(&second)
    );
}

#[test]
fn keyring_round_trips_sign_verify_and_the_sealed_envelope() {
    let keyring = DafKeyring::generate("crypto-test").unwrap();
    assert_eq!(keyring.key_id(), "crypto-test");
    assert!(keyring.version() >= 1);
    // The C-boundary identity slot is NUL-terminated and owned by the handle.
    assert_eq!(keyring.key_id_c().to_bytes(), b"crypto-test");

    let msg = b"hello envelope";
    let signature = keyring.sign(msg).unwrap();
    keyring.verify(msg, &signature).unwrap();

    // Tampering is rejected.
    let mut tampered = signature.clone();
    tampered[0] ^= 0xff;
    assert!(matches!(
        keyring.verify(msg, &tampered),
        Err(PqcError::Verify)
    ));
    assert!(matches!(
        keyring.verify(b"other message", &signature),
        Err(PqcError::Verify)
    ));

    // Sign/verify over the canonical sealed bytes.
    let sealed = keyring.seal_self(msg).unwrap();
    let sealed_signature = keyring.sign_sealed(&sealed).unwrap();
    keyring
        .verify_sealed(&sealed, "crypto-test", &sealed_signature)
        .unwrap();
    let mut sealed_tampered = sealed_signature.clone();
    sealed_tampered[0] ^= 0xff;
    assert!(matches!(
        keyring.verify_sealed(&sealed, "crypto-test", &sealed_tampered),
        Err(PqcError::Verify)
    ));
    // Signer label != sealed label: attribution mismatch, refused.
    assert!(matches!(
        keyring.verify_sealed(&sealed, "other-key", &sealed_signature),
        Err(PqcError::Verify)
    ));

    // seal_self / open_self round trip; opening refuses a tampered envelope.
    assert_eq!(keyring.open_self(&sealed).unwrap(), msg.to_vec());
    let mut broken = sealed.clone();
    broken.aead_ciphertext[0] ^= 0xff;
    assert!(matches!(keyring.open_self(&broken), Err(PqcError::Aead)));
}

#[test]
fn envelope_free_functions_match_the_handle_methods() {
    // The free functions run over the pinned `thesix` keyring; the handle
    // methods wrap the same canonicalization. Both must behave identically.
    let keyring = Keyring::generate("free-fn-test").unwrap();
    let sealed = keyring.seal_self(b"free").unwrap();

    let signature = sign_sealed(&keyring, &sealed).unwrap();
    verify_sealed(&keyring, &sealed, "free-fn-test", &signature).unwrap();
    // Tampering fails closed with the canonical bytes mismatch.
    let mut broken = sealed.clone();
    broken.aead_ciphertext[0] ^= 0xff;
    assert!(matches!(
        verify_sealed(&keyring, &broken, "free-fn-test", &signature),
        Err(PqcError::Verify)
    ));
    assert!(matches!(
        verify_sealed(&keyring, &sealed, "unknown", &signature),
        Err(PqcError::Verify)
    ));
}

#[test]
fn seal_to_recipient_ek_opens_only_with_the_recipient_keyring() {
    let sender = DafKeyring::generate("crypto-sender").unwrap();
    let recipient = DafKeyring::generate("crypto-recipient").unwrap();
    let ek = recipient.kem_encapsulation_key_bytes().to_vec();

    let sealed = sender
        .seal_to(b"for recipient only", &ek, MlKemSuite::MlKem1024)
        .unwrap();
    // The entry labels the sender by convention.
    assert_eq!(sealed.key_id, "crypto-sender");
    assert_eq!(sealed.version, sender.version());
    // The recipient opens it; the sender cannot.
    assert_eq!(
        recipient.open_self(&sealed).unwrap(),
        b"for recipient only".to_vec()
    );
    assert!(matches!(
        sender.open_self(&sealed),
        Err(PqcError::Aead | PqcError::InvalidKey)
    ));
}

#[test]
fn generate_refuses_an_interior_nul_key_id() {
    assert!(matches!(
        DafKeyring::generate("crypto\0test"),
        Err(KeyringGenerateError::InteriorNul)
    ));
}

#[test]
fn sealed_record_json_codec_round_trips() {
    let keyring = DafKeyring::generate("codec-test").unwrap();
    let sealed = keyring.seal_self(b"codec").unwrap();
    let bytes = sealed_to_json(&sealed).unwrap();
    let decoded: SealedEntry = sealed_from_json(&bytes).unwrap();
    assert_eq!(decoded, sealed);
    // Not-JSON input fails closed, never panics.
    assert!(sealed_from_json(b"{\"nope\": 1}").is_err());
}

#[test]
fn sign_entry_then_verify_entry_round_trips_and_fails_closed() {
    let keyring = Keyring::generate("entry-test").unwrap();
    let entry = sign_entry(
        &keyring,
        b"payload".to_vec(),
        b"key".to_vec(),
        3,
        "tenant".to_string(),
    )
    .unwrap();
    assert_eq!(entry.generation, 3);
    assert_eq!(entry.tenant, "tenant");
    verify_entry(&keyring, &entry).unwrap();
    // A tampered payload is rejected before any use — fail closed.
    let mut tampered = entry.clone();
    tampered.payload[0] ^= 0xff;
    assert!(verify_entry(&keyring, &tampered).is_err());
}

// ── unhappy path: every sealed/signed field tamper fails closed ─────────────

#[test]
fn ml_kem_ciphertext_and_nonce_tamper_fail_closed() {
    let keyring = DafKeyring::generate("kem-tamper").unwrap();
    let sealed = keyring.seal_self(b"kem payload").unwrap();

    let mut kem_tampered = sealed.clone();
    kem_tampered.kem_ciphertext[0] ^= 0xff;
    assert!(
        keyring.open_self(&kem_tampered).is_err(),
        "ML-KEM ciphertext tamper must not open"
    );

    let mut nonce_tampered = sealed.clone();
    nonce_tampered.aead_nonce[0] ^= 0xff;
    assert!(
        matches!(keyring.open_self(&nonce_tampered), Err(PqcError::Aead)),
        "AEAD nonce tamper"
    );

    let mut truncated_kem = sealed.clone();
    truncated_kem.kem_ciphertext.truncate(16);
    assert!(
        keyring.open_self(&truncated_kem).is_err(),
        "truncated ML-KEM ciphertext"
    );

    let mut empty_aead = sealed;
    empty_aead.aead_ciphertext.clear();
    assert!(
        keyring.open_self(&empty_aead).is_err(),
        "empty AEAD ciphertext"
    );
}

#[test]
fn signed_entry_every_field_tamper_fails_closed() {
    let keyring = Keyring::generate("entry-tamper").unwrap();
    let foreign = Keyring::generate("entry-foreign").unwrap();
    let entry = sign_entry(
        &keyring,
        b"payload".to_vec(),
        b"key".to_vec(),
        3,
        "tenant".to_string(),
    )
    .unwrap();
    verify_entry(&keyring, &entry).unwrap();

    let mut by_tenant = entry.clone();
    by_tenant.tenant = "other-tenant".to_string();
    assert!(verify_entry(&keyring, &by_tenant).is_err(), "tenant tamper");

    let mut by_generation = entry.clone();
    by_generation.generation = 99;
    assert!(
        verify_entry(&keyring, &by_generation).is_err(),
        "generation tamper (a replayed stale entry cannot be re-stamped)"
    );

    let mut by_key = entry.clone();
    by_key.key = b"other-key".to_vec();
    assert!(verify_entry(&keyring, &by_key).is_err(), "key tamper");

    let mut by_signature = entry.clone();
    by_signature.signature[0] ^= 0xff;
    assert!(
        verify_entry(&keyring, &by_signature).is_err(),
        "signature tamper"
    );

    let mut truncated_signature = entry.clone();
    truncated_signature.signature.truncate(8);
    assert!(
        verify_entry(&keyring, &truncated_signature).is_err(),
        "truncated signature"
    );

    let mut empty_signature = entry.clone();
    empty_signature.signature.clear();
    assert!(
        verify_entry(&keyring, &empty_signature).is_err(),
        "empty signature (unsigned entry)"
    );

    assert!(
        verify_entry(&foreign, &entry).is_err(),
        "foreign keyring cannot verify another node's entry"
    );
}

#[test]
fn ml_dsa_empty_and_truncated_signatures_are_rejected() {
    let keyring = DafKeyring::generate("sig-shapes").unwrap();
    let signature = keyring.sign(b"message").unwrap();
    assert!(keyring.verify(b"message", &[]).is_err(), "empty signature");
    assert!(
        keyring.verify(b"message", &signature[..8]).is_err(),
        "truncated signature"
    );
    let mut extended = signature.clone();
    extended.push(0);
    assert!(
        keyring.verify(b"message", &extended).is_err(),
        "extended signature"
    );
    assert!(
        keyring.verify(b"", &signature).is_err(),
        "signature does not transfer to another message"
    );
}

// ── bounded fuzz: arbitrary bytes at the codecs never panic ─────────────────

mod prop_unhappy {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn arbitrary_bytes_never_panic_the_sealed_json_codec(
            bytes in proptest::collection::vec(any::<u8>(), 0..1024),
        ) {
            // Either a typed decode refusal, or (astronomically unlikely for
            // random bytes) a record that still cannot open under a fresh
            // keyring. A panic is the only failure mode that matters here.
            if let Ok(record) = sealed_from_json(&bytes) {
                let keyring = DafKeyring::generate("fuzz-open").unwrap();
                prop_assert!(keyring.open_self(&record).is_err());
            }
        }

        #[test]
        fn arbitrary_bytes_never_panic_the_identity_codecs(
            bytes in proptest::collection::vec(any::<u8>(), 0..1024),
            text in ".{0,256}",
        ) {
            // DER, PKCS8 and PEM-bundle decoders: typed refusal, never panic.
            let _ = daf_crypto::MlDsa65Certificate::from_der(bytes.clone());
            let _ = daf_crypto::MlDsa65KeyPair::from_pkcs8_der(&bytes);
            let _ = daf_crypto::IdentityMaterial::from_pem_bundle(&text);
            let _ = daf_crypto::MlDsa65Certificate::from_pem(&text);
        }
    }
}
