//! The identity/CA behavioral spec: issuance, chain verification (happy and
//! negative), expiry/rotation hooks, codec round-trips. Loud, typed, no panic.

use daf_crypto::{
    IdentityError, IdentityMaterial, IdentityRole, InternalCa, MlDsa65Certificate, MlDsa65KeyPair,
    verify_issued_by,
};

/// Current unix seconds (windows are hour-scale, tests are wall-clock tolerant).
fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

fn server(ca: &InternalCa, cn: &str, sans: &[String]) -> IdentityMaterial {
    ca.issue(IdentityRole::Server, cn, sans, 3600)
        .expect("issue")
        .material
}

#[test]
fn internal_ca_issues_and_verifies_server_and_client() {
    let ca = InternalCa::generate(86_400).expect("ca");
    let server_identity = server(&ca, "fabric-node-1", &["fabric-node-1".to_string()]);
    let client_identity = ca
        .issue(
            IdentityRole::Client,
            "fabric-client-1",
            &["fabric-client-1".to_string()],
            3600,
        )
        .expect("client")
        .material;

    let at = now_unix();
    verify_issued_by(ca.root_certificate(), &server_identity.leaf, at)
        .expect("server chain verifies");
    verify_issued_by(ca.root_certificate(), &client_identity.leaf, at)
        .expect("client chain verifies");

    // Suite pin: both roles are ML-DSA-65 and distinct from the root.
    assert_ne!(server_identity.leaf.der(), ca.root_certificate().der());
    assert_ne!(client_identity.leaf.der(), ca.root_certificate().der());
}

#[test]
fn expired_and_not_yet_valid_identities_are_rejected_typed() {
    let ca = InternalCa::generate(86_400).expect("ca");
    let identity = server(&ca, "expiring-node", &[]);
    let (leaf_start, leaf_end) = identity.leaf.validity().expect("validity");
    assert_eq!(leaf_end, leaf_start + 3600);

    // Leaf expired, root still valid: the earlier window is the leaf's.
    let e = verify_issued_by(ca.root_certificate(), &identity.leaf, leaf_end + 1)
        .expect_err("expired leaf must be loud");
    assert!(matches!(
        e,
        IdentityError::ExpiredIdentity {
            not_after: _,
            at: _
        }
    ));

    // Before the leaf window opened.
    let e = verify_issued_by(ca.root_certificate(), &identity.leaf, leaf_start - 1)
        .expect_err("not-yet-valid must be loud");
    assert!(matches!(e, IdentityError::NotYetValid { .. }));
}

#[test]
fn tampered_leaf_bytes_are_rejected_loud() {
    let ca = InternalCa::generate(86_400).expect("ca");
    let identity = server(&ca, "tamper-target", &["tamper-target.example".to_string()]);

    // Flip a byte deep in the TBS (SPKI/body region): either the DER shape
    // survives and the signature check fails loudly, or the shape check does.
    let mut der = identity.leaf.der().to_vec();
    let probe = der.len() / 3;
    der[probe] ^= 0x40;
    match MlDsa65Certificate::from_der(der) {
        Ok(tampered) => {
            let e = verify_issued_by(ca.root_certificate(), &tampered, now_unix())
                .expect_err("tampered TBS must be rejected");
            assert!(matches!(
                e,
                IdentityError::ChainSignatureMismatch | IdentityError::IssuerSubjectMismatch
            ));
        }
        Err(IdentityError::MalformedDer(_)) => {}
        Err(other) => panic!("unexpected wrong-suite/keymaterial error: {other}"),
    }
}

#[test]
fn tampered_signature_bit_is_rejected_loud() {
    let ca = InternalCa::generate(86_400).expect("ca");
    let identity = server(&ca, "sig-tamper-target", &[]);
    let mut der = identity.leaf.der().to_vec();
    // Flip the final signature byte: shape survives, signature cannot.
    let last = der.len() - 2;
    der[last] ^= 0x01;
    let tampered = MlDsa65Certificate::from_der(der).expect("still valid DER shape");
    let e = verify_issued_by(ca.root_certificate(), &tampered, now_unix())
        .expect_err("tampered signature must be rejected");
    assert!(matches!(e, IdentityError::ChainSignatureMismatch));
}

#[test]
fn foreign_ca_chain_is_rejected_loud() {
    // Differently-named fabrics: the subject/issuer mismatch is decisive.
    let ca = InternalCa::generate_with_common_name("fabric A internal CA", 86_400).expect("ca");
    let other =
        InternalCa::generate_with_common_name("fabric B internal CA", 86_400).expect("other");
    let identity = server(&ca, "fabric-node-2", &[]);
    let e = verify_issued_by(other.root_certificate(), &identity.leaf, now_unix())
        .expect_err("foreign root must be rejected");
    assert!(matches!(e, IdentityError::IssuerSubjectMismatch));

    // A same-named impostor CA (fresh key, default CN) passes the name check
    // and must fail the signature check — that path stays loud too.
    let impostor =
        InternalCa::generate_with_common_name("fabric A internal CA", 86_400).expect("impostor");
    let identity2 = ca
        .issue(IdentityRole::Server, "fabric-node-3", &[], 3600)
        .expect("issue");
    verify_issued_by(ca.root_certificate(), &identity2.material.leaf, now_unix())
        .expect("own CA verifies its own leaf");
    let e = verify_issued_by(
        impostor.root_certificate(),
        &identity2.material.leaf,
        now_unix(),
    )
    .expect_err("same-DN impostor must be rejected");
    assert!(matches!(e, IdentityError::ChainSignatureMismatch));
}

#[test]
fn wrong_suite_certificate_is_rejected_loud() {
    // A classical (ECDSA P-256) certificate: the wrong suite for the fabric.
    let key = rcgen::KeyPair::generate().expect("ec keygen");
    let mut params = rcgen::CertificateParams::default();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "classical");
    let cert = params.self_signed(&key).expect("classical self-sign");
    let e = MlDsa65Certificate::from_der(cert.der().to_vec())
        .expect_err("the suite pin must reject classical certs at the boundary");
    assert!(matches!(e, IdentityError::WrongSuite(_)));
}

#[test]
fn malformed_der_never_panics_and_is_typed() {
    for garbage in [
        Vec::new(),
        vec![0u8; 64],
        vec![0x30, 0x82, 0xFF, 0xFF], // truncated long-form length
        vec![0x02, 0x01, 0x00],       // an INTEGER is not a certificate
    ] {
        let result = MlDsa65Certificate::from_der(garbage);
        assert!(matches!(result, Err(IdentityError::MalformedDer(_))));
    }
}

#[test]
fn bad_key_material_is_typed_no_panic() {
    for garbage in [
        Vec::new(),
        vec![0u8; 64],
        vec![0x30, 0x82, 0x02, 0x00], // dangling length field
    ] {
        assert!(matches!(
            MlDsa65KeyPair::from_pkcs8_der(&garbage),
            Err(IdentityError::KeyMaterial(_))
        ));
    }
}

#[test]
fn pem_codec_round_trips_leaf_chain_and_key() {
    let ca = InternalCa::generate(86_400).expect("ca");
    let identity = server(&ca, "codec-node", &["codec-node.example".to_string()]);
    let bundle = identity.to_pem_bundle();
    // Bundle shape: leaf + root certificates, then exactly one private key.
    assert_eq!(bundle.matches("-----BEGIN CERTIFICATE-----").count(), 2);
    assert_eq!(bundle.matches("-----BEGIN PRIVATE KEY-----").count(), 1);

    let decoded = IdentityMaterial::from_pem_bundle(&bundle).expect("bundle round trip");
    assert_eq!(decoded.leaf.der(), identity.leaf.der());
    assert_eq!(decoded.chain_ders(), identity.chain_ders());
    assert_eq!(decoded.private_pkcs8_der(), identity.private_pkcs8_der());
    assert_eq!(decoded.not_before_unix, identity.not_before_unix);
    assert_eq!(decoded.expires_at_unix, identity.expires_at_unix);

    // A single-document decode is strict: the bundle is not one.
    assert!(MlDsa65Certificate::from_pem(&bundle).is_err());
    // ...but the leaf section alone decodes to the same DER.
    let leaf_re = MlDsa65Certificate::from_pem(&identity.leaf.pem()).expect("leaf pem");
    assert_eq!(leaf_re.der(), identity.leaf.der());
}

#[test]
fn rotation_hook_reissues_fresh_material_with_same_record() {
    let ca = InternalCa::generate(86_400).expect("ca");
    let first = ca
        .issue(
            IdentityRole::Server,
            "rotating-node",
            &["rotating-node.example".to_string()],
            3600,
        )
        .expect("first");
    let now = now_unix();
    assert!(
        !first.material.needs_rotation(now, 2999),
        "fresh identity does not need rotation on a window under its remaining time"
    );
    assert!(
        first.material.needs_rotation(now, 3600),
        "a threshold at/over remaining time flips the hook"
    );

    let second = ca.reissue(&first, 7200).expect("reissue");
    assert_eq!(second.record.role, first.record.role);
    assert_eq!(second.record.common_name, first.record.common_name);
    assert_eq!(second.record.san_names, first.record.san_names);
    assert_ne!(
        second.material.leaf.der(),
        first.material.leaf.der(),
        "rotation produces a fresh leaf (fresh key, fresh serial)"
    );
    assert!(
        second.material.expires_at_unix >= first.material.expires_at_unix,
        "the rotated identity does not expire sooner"
    );
    verify_issued_by(ca.root_certificate(), &second.material.leaf, now_unix())
        .expect("rotated identity verifies");
    // The prior generation is still valid until its own expiry (overlap).
    verify_issued_by(ca.root_certificate(), &first.material.leaf, now_unix())
        .expect("prior generation verifies during the overlap window");
}

#[test]
fn issuance_refusals_are_typed() {
    let ca = InternalCa::generate(3600).expect("ca");
    assert!(matches!(
        ca.issue(IdentityRole::Server, "", &[], 3600),
        Err(IdentityError::Issuance("empty common name"))
    ));
    assert!(matches!(
        ca.issue(IdentityRole::Server, "x", &[], 0),
        Err(IdentityError::Issuance("zero validity window"))
    ));
    // A leaf that would outlive its root.
    assert!(matches!(
        ca.issue(IdentityRole::Server, "x", &[], 3601),
        Err(IdentityError::Issuance(
            "leaf window exceeds the CA's own validity — rotate the CA first"
        ))
    ));
    assert!(matches!(
        InternalCa::generate_with_common_name("", 3600),
        Err(IdentityError::Issuance("empty common name"))
    ));
}

// ── proptest: the identity codec round-trip battery ─────────────────────────
//
// Program testing discipline: proptest at trust boundaries. The boundary here
// is the PEM/PKCS8 bundle codec and the unix-second validity stamps: for
// arbitrary VALID identities, encode→decode must be byte-stable and the
// verified chain must keep verifying.
mod prop {
    use daf_crypto::{IdentityMaterial as IM, IdentityRole, InternalCa, verify_issued_by};
    use proptest::prelude::*;

    fn now_unix() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or_default()
    }

    /// ASCII printable CN, 1..=32 chars (a real DN shape).
    fn arb_cn() -> impl Strategy<Value = String> {
        ("[A-Za-z0-9 ._-]{1,32}", 0usize..8usize).prop_map(|(s, d)| {
            // Make names unique per draw to distinguish twin-DN paths.
            format!("node-{d}-{s}")
        })
    }

    fn arb_sans() -> impl Strategy<Value = Vec<String>> {
        prop::collection::vec("[a-z][a-z0-9-]{0,20}(\\.[a-z0-9-]{0,20})?", 0..4)
            .prop_map(|v| v.into_iter().map(|s| format!("{s}.example")).collect())
    }

    fn arb_role() -> impl Strategy<Value = IdentityRole> {
        proptest::bool::ANY.prop_map(|client| {
            if client {
                IdentityRole::Client
            } else {
                IdentityRole::Server
            }
        })
    }

    fn arb_validity() -> impl Strategy<Value = u64> {
        3600u64..=86_400u64 // one hour ..== one day
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(16))]

        #[test]
        fn identity_bundle_round_trip_is_byte_stable(
            cn in arb_cn(),
            sans in arb_sans(),
            role in arb_role(),
            valid in arb_validity(),
        ) {
            let ca = InternalCa::generate(86_400).expect("ca");
            let issued = ca.issue(role, cn, &sans, valid).expect("issue");
            let material: IM = issued.material;

            let bundle = material.to_pem_bundle();
            let decoded = IM::from_pem_bundle(&bundle).expect("bundle decodes");

            prop_assert_eq!(decoded.leaf.der(), material.leaf.der());
            prop_assert_eq!(decoded.chain_ders(), material.chain_ders());
            prop_assert_eq!(decoded.private_pkcs8_der(), material.private_pkcs8_der());
            // The re-parsed validity agrees with the issuance record exactly.
            prop_assert_eq!(decoded.not_before_unix, material.not_before_unix);
            prop_assert_eq!(decoded.expires_at_unix, material.expires_at_unix);
            // A freshly round-tripped identity verifies.
            verify_issued_by(
                decoded.chain.first().expect("root in chain"),
                &decoded.leaf,
                now_unix(),
            ).expect("verifies");
        }

        #[test]
        fn identity_rotation_keeps_the_record_fresh_material(
            cn in arb_cn(),
            sans in arb_sans(),
            role in arb_role(),
        ) {
            let ca = InternalCa::generate(86_400).expect("ca");
            let first = ca.issue(role, cn, &sans, 7200).expect("verifies");
            let second = ca.reissue(&first, 7200).expect("verifies");
            prop_assert_eq!(second.record, first.record);
            prop_assert_ne!(second.material.leaf.der(), first.material.leaf.der());
            prop_assert!(
                second.material.expires_at_unix >= first.material.expires_at_unix
                    - 2, // same-second issuance tolerance
                "rotation never shortens the window beyond second-granularity"
            );
            verify_issued_by(
                ca.root_certificate(),
                &second.material.leaf,
                now_unix(),
            ).expect("verifies");
        }
    }
}
