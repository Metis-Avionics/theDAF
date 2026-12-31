//! Fail-open sweep regressions (2026-12-19): HSTS zero, empty-ALPN
//! placeholder, empty ALPN protocol refusal.

#![allow(deprecated)] // router surface is the 0.2 UserId adapter

use daf_crypto::{IdentityRole, InternalCa};
use daf_http::tls::{ALPN_PLACEHOLDER, EdgeTlsProfile, Hsts, InternalMtlsProfile, with_hsts};
use rustls_pki_types::PrivateKeyDer;

fn edge_key() -> (
    Vec<rustls_pki_types::CertificateDer<'static>>,
    PrivateKeyDer<'static>,
) {
    let key = rcgen::KeyPair::generate().expect("ec keygen");
    let params = rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()]).expect("params");
    let cert = params.self_signed(&key).expect("self-sign");
    (
        vec![cert.der().clone()],
        PrivateKeyDer::Pkcs8(key.serialize_der().into()),
    )
}

#[test]
fn edge_hsts_zero_refused() {
    let (chain, key) = edge_key();
    let zero = Hsts {
        max_age_secs: 0,
        include_subdomains: true,
    };
    assert!(EdgeTlsProfile::from_parts(chain, key, &[], zero).is_err());
}

#[test]
#[should_panic(expected = "HSTS max-age must be non-zero")]
fn with_hsts_zero_panics() {
    let zero = Hsts {
        max_age_secs: 0,
        include_subdomains: false,
    };
    let _ = with_hsts(axum::Router::new(), zero);
}

#[test]
fn empty_alpn_means_placeholder_not_no_alpn() {
    let (chain, key) = edge_key();
    let profile =
        EdgeTlsProfile::from_parts(chain, key, &[], Hsts::default()).expect("edge profile");
    let cfg = profile.server_config().expect("server config");
    assert_eq!(
        cfg.alpn_protocols,
        ALPN_PLACEHOLDER
            .iter()
            .map(|p| p.to_vec())
            .collect::<Vec<_>>()
    );
}

#[test]
fn empty_alpn_protocol_string_refused() {
    let (chain, key) = edge_key();
    assert!(EdgeTlsProfile::from_parts(chain, key, &[b""], Hsts::default()).is_err());

    let ca = InternalCa::generate(86_400).unwrap();
    let identity = ca
        .issue(IdentityRole::Server, "node", &["node".to_string()], 3600)
        .unwrap()
        .material;
    assert!(InternalMtlsProfile::from_identity(&identity, &[b""]).is_err());
    // Empty list still yields the placeholder profile.
    InternalMtlsProfile::from_identity(&identity, &[]).expect("placeholder alpn profile");
}

// ── Round two: router opt-in misuse + transport identity naming ──

#[test]
#[should_panic(expected = "refuses a facade that admits unauthenticated")]
fn router_refuses_unauthenticated_facade() {
    use std::sync::Arc;

    use daf_application::DataAccess;
    use daf_core::{DataAccessError, JsonValue, Repository, UserId, native_cache};
    use daf_http::DataAccessRouter;
    use daf_repository::MemoryRepository;

    let repo: Arc<dyn Repository<JsonValue>> = Arc::new(MemoryRepository::new());
    let daf = Arc::new(
        DataAccess::new(repo, native_cache(), None, None)
            .allow_unsigned_cache()
            .allow_unauthenticated(),
    );
    // Anonymous network CRUD by construction: refused at mount time.
    let _ = DataAccessRouter::new(daf, || async {
        Ok::<Option<UserId>, DataAccessError>(None)
    });
}

#[test]
fn transport_identity_is_named_and_validates() {
    let ca = InternalCa::generate(86_400).unwrap();
    let identity = ca
        .issue(
            IdentityRole::Server,
            "node-1",
            &["node-1".to_string()],
            3600,
        )
        .unwrap()
        .material;
    let profile = InternalMtlsProfile::from_identity(&identity, &[]).unwrap();
    let transport = profile.transport_identity("node-1");
    assert_eq!(transport.common_name, "node-1");
    transport
        .validate()
        .expect("minted transport identity must pass its own validation");
}

#[test]
#[should_panic(expected = "must be named")]
fn transport_identity_empty_name_panics() {
    let ca = InternalCa::generate(86_400).unwrap();
    let identity = ca
        .issue(
            IdentityRole::Server,
            "node-1",
            &["node-1".to_string()],
            3600,
        )
        .unwrap()
        .material;
    let profile = InternalMtlsProfile::from_identity(&identity, &[]).unwrap();
    let _ = profile.transport_identity("");
}
