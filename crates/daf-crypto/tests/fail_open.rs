//! Fail-open sweep regressions (2026-12-19): sealed-metadata attribution,
//! empty/oversized key identity, CA-shape verification, DER/PEM strictness.

use daf_crypto::{
    DafKeyring, IdentityMaterial, IdentityRole, InternalCa, KeyringGenerateError,
    MlDsa65Certificate, sealed_from_json, sealed_to_json, verify_issued_by, verify_sealed,
};

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[test]
fn empty_and_oversized_key_ids_refused() {
    assert!(matches!(
        DafKeyring::generate(""),
        Err(KeyringGenerateError::BadKeyId)
    ));
    assert!(matches!(
        DafKeyring::generate("k".repeat(513)),
        Err(KeyringGenerateError::BadKeyId)
    ));
}

#[test]
fn sealed_unminted_metadata_refused_everywhere() {
    let keyring = DafKeyring::generate("failopen-sealed").unwrap();
    let sealed = keyring.seal_self(b"payload").unwrap();
    let signature = keyring.sign_sealed(&sealed).unwrap();
    for mutate in [
        |s: &mut daf_crypto::SealedEntry| s.tenant = "tenant-b".to_string(),
        |s: &mut daf_crypto::SealedEntry| s.key = b"other".to_vec(),
        |s: &mut daf_crypto::SealedEntry| s.generation = 7,
        |s: &mut daf_crypto::SealedEntry| s.kem_suite = "ml-kem-9999".to_string(),
        |s: &mut daf_crypto::SealedEntry| s.aead_nonce = vec![0; 8],
    ] {
        let mut bad = sealed.clone();
        mutate(&mut bad);
        assert!(keyring.sign_sealed(&bad).is_err(), "sign unminted");
        assert!(
            keyring
                .verify_sealed(&bad, "failopen-sealed", &signature)
                .is_err(),
            "verify unminted"
        );
        assert!(keyring.open_self(&bad).is_err(), "open unminted");
        let bytes = sealed_to_json(&bad).unwrap();
        assert!(sealed_from_json(&bytes).is_err(), "json unminted");
    }
}

#[test]
fn sealed_signer_mismatch_refused() {
    let keyring = daf_crypto::Keyring::generate("failopen-signer").unwrap();
    let sealed = keyring.seal_self(b"payload").unwrap();
    let signature = daf_crypto::sign_sealed(&keyring, &sealed).unwrap();
    assert!(verify_sealed(&keyring, &sealed, "", &signature).is_err());
    assert!(verify_sealed(&keyring, &sealed, "someone-else", &signature).is_err());
    verify_sealed(&keyring, &sealed, "failopen-signer", &signature).unwrap();
}

#[test]
fn sealed_json_unknown_field_refused() {
    let keyring = DafKeyring::generate("failopen-json").unwrap();
    let sealed = keyring.seal_self(b"payload").unwrap();
    let mut value: serde_json::Value =
        serde_json::from_slice(&sealed_to_json(&sealed).unwrap()).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .insert("admin".to_string(), serde_json::json!(true));
    assert!(sealed_from_json(&serde_json::to_vec(&value).unwrap()).is_err());
}

#[test]
fn ca_zero_validity_refused_and_leaf_is_not_a_ca() {
    assert!(InternalCa::generate(0).is_err(), "zero validity CA");
    let ca = InternalCa::generate(86_400).unwrap();
    let leaf = ca
        .issue(IdentityRole::Server, "node", &["node".to_string()], 3600)
        .unwrap()
        .material;
    let other = ca
        .issue(IdentityRole::Server, "other", &["other".to_string()], 3600)
        .unwrap()
        .material;
    // A leaf presented as issuer must be refused (no cA/keyCertSign).
    assert!(
        verify_issued_by(&leaf.leaf, &other.leaf, now_unix()).is_err(),
        "leaf-as-CA"
    );
    verify_issued_by(ca.root_certificate(), &leaf.leaf, now_unix()).unwrap();
}

#[test]
fn der_trailing_bytes_refused() {
    let ca = InternalCa::generate(86_400).unwrap();
    let mut der = ca.root_certificate().der().to_vec();
    der.push(0x00);
    assert!(MlDsa65Certificate::from_der(der).is_err());
}

#[test]
fn pem_leading_garbage_and_unknown_bundle_section_refused() {
    let ca = InternalCa::generate(86_400).unwrap();
    let identity = ca
        .issue(IdentityRole::Server, "node", &["node".to_string()], 3600)
        .unwrap()
        .material;
    let garbage = format!("garbage\n{}", identity.leaf.pem());
    assert!(MlDsa65Certificate::from_pem(&garbage).is_err());
    let bundle = format!(
        "{}-----BEGIN WIDGET-----\nAAAA\n-----END WIDGET-----\n",
        identity.to_pem_bundle()
    );
    assert!(IdentityMaterial::from_pem_bundle(&bundle).is_err());
}

#[test]
fn pem_bundle_chainless_and_mismatched_key_refused() {
    let ca = InternalCa::generate(86_400).unwrap();
    let identity = ca
        .issue(IdentityRole::Server, "node", &["node".to_string()], 3600)
        .unwrap()
        .material;
    let other = ca
        .issue(IdentityRole::Server, "other", &["other".to_string()], 3600)
        .unwrap()
        .material;
    // Leaf + key only (no CA chain section).
    let chainless = format!(
        "{}{}",
        identity.leaf.pem(),
        identity
            .to_pem_bundle()
            .split("-----BEGIN PRIVATE KEY-----")
            .nth(1)
            .map(|tail| format!("-----BEGIN PRIVATE KEY-----{tail}"))
            .unwrap()
    );
    assert!(
        IdentityMaterial::from_pem_bundle(&chainless).is_err(),
        "chainless bundle"
    );
    // Full bundle but the private key belongs to another leaf.
    let bundle = identity.to_pem_bundle();
    let (certs, _) = bundle.split_once("-----BEGIN PRIVATE KEY-----").unwrap();
    let other_bundle = other.to_pem_bundle();
    let (_, other_key) = other_bundle
        .split_once("-----BEGIN PRIVATE KEY-----")
        .unwrap();
    let mismatched = format!("{certs}-----BEGIN PRIVATE KEY-----{other_key}");
    assert!(
        IdentityMaterial::from_pem_bundle(&mismatched).is_err(),
        "mismatched key bundle"
    );
    IdentityMaterial::from_pem_bundle(&bundle).unwrap();
}

#[test]
fn expiry_boundary_exact_instant_is_expired() {
    let ca = InternalCa::generate(86_400).unwrap();
    let identity = ca
        .issue(IdentityRole::Server, "node", &["node".to_string()], 3600)
        .unwrap()
        .material;
    assert!(!identity.is_expired(identity.expires_at_unix - 1));
    assert!(identity.is_expired(identity.expires_at_unix));
}

#[test]
fn sealed_kem_ciphertext_length_must_match_suite() {
    // Round two: the suite label is outside the canonical signing
    // bytes, so length/suite disagreement is unminted shape.
    let keyring = DafKeyring::generate("failopen2-suite").unwrap();
    let sealed = keyring.seal_self(b"payload").unwrap();
    assert_eq!(sealed.kem_suite, "ml-kem-1024");
    for mutate in [
        |s: &mut daf_crypto::SealedEntry| s.kem_suite = "ml-kem-768".to_string(),
        |s: &mut daf_crypto::SealedEntry| {
            s.kem_ciphertext.truncate(1088);
        },
        |s: &mut daf_crypto::SealedEntry| s.kem_ciphertext.push(0),
        |s: &mut daf_crypto::SealedEntry| s.aead_ciphertext = vec![0; 8],
        |s: &mut daf_crypto::SealedEntry| s.key_id = "k".repeat(513),
    ] {
        let mut bad = sealed.clone();
        mutate(&mut bad);
        assert!(keyring.open_self(&bad).is_err(), "open unminted shape");
        let bytes = sealed_to_json(&bad).unwrap();
        assert!(sealed_from_json(&bytes).is_err(), "json unminted shape");
    }
}
