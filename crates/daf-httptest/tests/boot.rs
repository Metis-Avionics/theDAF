//! daf-httptest boot battery: the edge door over a real TLS loopback socket
//! (health shape, the façade's recorded routes, the probe grammar's typed
//! refusals, two-run byte determinism), the mTLS fabric door's client-cert
//! matrix (refused without, admitted with, hybrid PQ first, TLS 1.2
//! rejected), and the harness constants' shape.

use std::sync::Arc;
use std::time::Duration;

use daf_core::PostInfo;
use daf_http::tls::{ALPN_PLACEHOLDER, PQ_HYBRID_KX_NAME};
use daf_http::tls::{EdgeTlsProfile, Hsts, InternalMtlsProfile};
use rustls::version;
use rustls_pki_types::{CertificateDer, ServerName};

use daf_httptest::probe;
use daf_httptest::provision::BootMaterial;
use daf_httptest::surface;

// ─────────────────────────────────────────────────────────────────────────────
// Shared boot helpers (each test provisions its own throwaway material).
// ─────────────────────────────────────────────────────────────────────────────

async fn facade_with_fixture() -> (Arc<daf_application::DataAccess>, String) {
    let data_access = Arc::new(daf_httptest::boot::build_facade());
    let mut data = std::collections::HashMap::new();
    data.insert("kind".to_string(), serde_json::json!("scan-fixture"));
    let info = PostInfo {
        resource_type: "scan-fixture".to_string(),
        data,
    };
    let result = data_access
        .post(info, None)
        .await
        .unwrap_or_else(|e| panic!("fixture seed refused: {e}"));
    assert!(result.success, "fixture seeded");
    let id = result.resource_id.expect("fixture id present").0;
    assert!(!id.is_empty(), "fixture id non-empty");
    (data_access, id)
}

struct TestEdge {
    addr: std::net::SocketAddr,
    cert: CertificateDer<'static>,
}

impl TestEdge {
    fn url(&self) -> String {
        format!("https://127.0.0.1:{}", self.addr.port())
    }
}

async fn boot_test_edge() -> (TestEdge, String) {
    let material = BootMaterial::generate().unwrap_or_else(|e| panic!("provision: {e}"));
    let profile = EdgeTlsProfile::from_parts(
        material.edge().cert_chain(),
        material.edge().key(),
        ALPN_PLACEHOLDER,
        Hsts::default(),
    )
    .unwrap_or_else(|e| panic!("edge profile: {e}"));
    let config = profile
        .server_config()
        .unwrap_or_else(|e| panic!("config: {e}"));
    let (data_access, fixture_id) = facade_with_fixture().await;
    let router = surface::edge_router(data_access);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap_or_else(|e| panic!("bind: {e}"));
    let addr = listener
        .local_addr()
        .unwrap_or_else(|e| panic!("addr: {e}"));
    let cert = material.edge().cert_chain()[0].clone();
    tokio::spawn(async move {
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(config));
        let _ = surface::serve_door_until(listener, router, acceptor, deadline).await;
    });
    (TestEdge { addr, cert }, fixture_id)
}

fn edge_client_config(cert: &CertificateDer<'static>) -> Arc<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.clone()).expect("edge root accepted");
    let config = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_protocol_versions(&[&version::TLS13])
    .expect("client versions")
    .with_root_certificates(roots)
    .with_no_client_auth();
    Arc::new(config)
}

async fn edge_request(edge: &TestEdge, request: &str) -> String {
    let connector = tokio_rustls::TlsConnector::from(edge_client_config(&edge.cert));
    let tcp = tokio::net::TcpStream::connect(edge.addr)
        .await
        .unwrap_or_else(|e| panic!("connect: {e}"));
    let server_name = ServerName::from(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
    let mut tls = connector
        .connect(server_name, tcp)
        .await
        .unwrap_or_else(|e| panic!("tls connect: {e}"));
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    tls.write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut buffer = Vec::new();
    tls.read_to_end(&mut buffer).await.expect("read response");
    String::from_utf8_lossy(&buffer).into_owned()
}

// ─────────────────────────────────────────────────────────────────────────────
// The edge door's wire behavior.
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn healthz_answers_deterministically_with_hsts_on_the_wire() {
    let (edge, _) = boot_test_edge().await;
    let request = "GET /healthz HTTP/1.1\r\nhost: loopback\r\nconnection: close\r\n\r\n";
    let first = edge_request(&edge, request).await;
    let second = edge_request(&edge, request).await;
    assert!(
        first.starts_with("HTTP/1.1 200"),
        "healthz 200, got: {first}"
    );
    assert_eq!(
        first, second,
        "two runs render the same bytes (determinism)"
    );
    let lowered = first.to_lowercase();
    assert!(
        lowered.contains("strict-transport-security"),
        "HSTS rides every response: {first}"
    );
    assert!(
        first.contains(surface::EDGE_HEALTHZ_BODY),
        "the pinned body is served"
    );
}

#[tokio::test]
async fn facade_routes_answer_over_the_edge_door() {
    // The in-process façade post+query path (the harness's fixture seed).
    let (data_access, fixture_id) = facade_with_fixture().await;
    let probe_result = {
        let info = daf_core::QueryInfo {
            resource_id: daf_core::ResourceId::new(fixture_id.clone()),
            filters: None,
            algorithm: None,
        };
        data_access
            .query(info, None)
            .await
            .unwrap_or_else(|e| panic!("in-process query: {e}"))
    };
    assert!(
        probe_result.success,
        "the harness fixture answers in-process: {probe_result:?}"
    );

    // Over the wire, the façade's LITERAL route (POST /data) serves.
    let (edge, _) = boot_test_edge().await;
    let post_body = r#"{"resource_type":"scan-fixture","data":{"kind":"probe"}}"#;
    let post_request = format!(
        "POST /data HTTP/1.1\r\nhost: loopback\r\ncontent-type: application/json\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{post_body}",
        post_body.len()
    );
    let post_response = edge_request(&edge, &post_request).await;
    assert!(
        post_response.starts_with("HTTP/1.1 200"),
        "POST /data 200 by the façade's own mapping, got: {post_response}"
    );
}

/// ESCALATION-F4 (recorded live behavior, pinned by this test — read the
/// crate README before editing): daf-http's router registers its
/// path-parameterized routes with MATCHIT-0.8 brace syntax
/// (`/query/{resource_id}`), but the pinned axum 0.7 line carries matchit
/// 0.7.3 whose wildcard parser honors ONLY `:`/`*` (matchit-0.7.3
/// src/tree.rs:653-654). The brace routes therefore register as LITERALS,
/// and every recorded GET/PUT/DELETE façade route falls to axum's 404
/// fallback (empty body) at serve time. The FIX is a daf-http SOURCE change
/// (`:param` on the 0.7 pin, or the axum 0.8 bump) — outside this lane's
/// collision guard (daf-http sources are the POT-RATCHET lane's). This
/// harness pins the live behavior so the fix cannot land silently, and the
/// scan-target state marks the two shape routes with their recorded defect.
#[tokio::test]
async fn escalation_f4_the_recorded_param_shapes_fall_to_the_fallback() {
    let (edge, fixture_id) = boot_test_edge().await;
    let query_response = edge_request(
        &edge,
        &format!("GET /query/{fixture_id} HTTP/1.1\r\nhost: loopback\r\nconnection: close\r\n\r\n"),
    )
    .await;
    assert!(
        query_response.starts_with("HTTP/1.1 404"),
        "the recorded brace-param GET falls to the fallback: {query_response}"
    );
    assert!(
        !query_response.contains(
            "Not Found
\n"
        ),
        "the body is the EMPTY fallback (never the façade's own 404 shape): {query_response}"
    );
    let put_response = edge_request(
        &edge,
        &format!("PUT /data/{fixture_id} HTTP/1.1\r\nhost: loopback\r\nconnection: close\r\ncontent-length: 2\r\n\r\n{{}}"),
    )
    .await;
    assert!(
        put_response.starts_with("HTTP/1.1 404"),
        "the recorded brace-param PUT falls to the fallback: {put_response}"
    );
    // The in-process façade still works (the defect is the ROUTE MATCHING,
    // never the façade's own logic).
    let (data_access, live_fixture) = facade_with_fixture().await;
    let info = daf_core::QueryInfo {
        resource_id: daf_core::ResourceId::new(live_fixture),
        filters: None,
        algorithm: None,
    };
    let result = data_access
        .query(info, None)
        .await
        .unwrap_or_else(|e| panic!("in-process query: {e}"));
    assert!(result.success, "the façade's logic is intact in-process");
    let _ = fixture_id;
}

#[tokio::test]
async fn probe_route_serves_the_grammar_and_types_the_refusals() {
    let (edge, _) = boot_test_edge().await;
    let request_for = |name: &str| {
        format!(
            "GET /scan-probe?name={name} HTTP/1.1\r\nhost: loopback\r\nconnection: close\r\n\r\n"
        )
    };
    let in_grammar = request_for("scanner-name-1");
    let first = edge_request(&edge, &in_grammar).await;
    assert!(
        first.starts_with("HTTP/1.1 200"),
        "in-grammar probe 200: {first}"
    );
    let expected_body = probe::render_probe("scanner-name-1")
        .expect("render probe")
        .body();
    let expected_band = probe::fnv1a32_mod_101(b"scanner-name-1");
    assert!(
        first.contains(&expected_body),
        "deterministic body with band {expected_band}"
    );
    let second = edge_request(&edge, &in_grammar).await;
    assert_eq!(first, second, "two runs render the same bytes");
    let long_request = format!(
        "GET /scan-probe?name={} HTTP/1.1\r\nhost: loopback\r\nconnection: close\r\n\r\n",
        "a".repeat(33)
    );
    let long = edge_request(&edge, &long_request).await;
    assert!(
        long.starts_with("HTTP/1.1 400") && long.contains("\"reason\":\"grammar\""),
        "the 32-byte cap is a typed refusal: {long}"
    );
    let injection_request = request_for("payload%27--");
    let injection = edge_request(&edge, &injection_request).await;
    assert!(
        injection.starts_with("HTTP/1.1 400"),
        "decoded injection payloads refuse on the grammar: {injection}"
    );
    let absent = edge_request(
        &edge,
        "GET /scan-probe HTTP/1.1\r\nhost: loopback\r\nconnection: close\r\n\r\n",
    )
    .await;
    assert!(
        absent.starts_with("HTTP/1.1 400") && absent.contains("\"reason\":\"absent\""),
        "a missing parameter is its own typed refusal: {absent}"
    );
}

#[tokio::test]
async fn the_edge_negotiates_the_hybrid_first() {
    let material = BootMaterial::generate().unwrap_or_else(|e| panic!("provision: {e}"));
    let (edge, _) = {
        let profile = EdgeTlsProfile::from_parts(
            material.edge().cert_chain(),
            material.edge().key(),
            ALPN_PLACEHOLDER,
            Hsts::default(),
        )
        .unwrap_or_else(|e| panic!("edge profile: {e}"));
        let config = profile
            .server_config()
            .unwrap_or_else(|e| panic!("config: {e}"));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let cert = material.edge().cert_chain()[0].clone();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(config.clone()));
                tokio::spawn(async move {
                    let _ = acceptor.accept(tcp).await;
                });
            }
        });
        (TestEdge { addr, cert }, ())
    };
    let connector = tokio_rustls::TlsConnector::from(edge_client_config(&edge.cert));
    let tcp = tokio::net::TcpStream::connect(edge.addr)
        .await
        .expect("connect");
    let server_name = ServerName::from(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
    let tls = connector
        .connect(server_name, tcp)
        .await
        .expect("tls 1.3 connect");
    let group = tls
        .get_ref()
        .1
        .negotiated_key_exchange_group()
        .map(|g| g.name().as_str().map(str::to_string).unwrap_or_default())
        .unwrap_or_default();
    assert_eq!(
        group, PQ_HYBRID_KX_NAME,
        "the hybrid PQ group is negotiated first"
    );
    let _ = edge.url();
}

#[tokio::test]
async fn tls12_capable_clients_are_refused_loudly() {
    let material = BootMaterial::generate().unwrap_or_else(|e| panic!("provision: {e}"));
    let profile = EdgeTlsProfile::from_parts(
        material.edge().cert_chain(),
        material.edge().key(),
        ALPN_PLACEHOLDER,
        Hsts::default(),
    )
    .unwrap_or_else(|e| panic!("edge profile: {e}"));
    let config = Arc::new(
        profile
            .server_config()
            .unwrap_or_else(|e| panic!("config: {e}")),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let acceptor = tokio_rustls::TlsAcceptor::from(Arc::clone(&config));
            tokio::spawn(async move {
                // A refused handshake ends the connection typed.
                let _ = acceptor.accept(tcp).await;
            });
        }
    });
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(material.edge().cert_chain()[0].clone())
        .expect("edge root");
    // A TLS 1.2-ONLY CLIENT (offering nothing newer): the pinned server has
    // no TLS 1.2 to offer, so the handshake is refused with no shared
    // version. (A 13-capable client would negotiate 13 — that is the
    // correct, non-downgrading shape.)
    let tls12_client = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_protocol_versions(&[&version::TLS12])
    .expect("client versions")
    .with_root_certificates(roots)
    .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(tls12_client));
    let tcp = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let server_name = ServerName::from(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
    let refused = connector.connect(server_name, tcp).await;
    assert!(
        refused.is_err(),
        "a TLS 1.2-capable ClientHello must be refused (no shared version): {refused:?}"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// The fabric door's client-cert matrix.
// ─────────────────────────────────────────────────────────────────────────────

async fn boot_fabric_door(
    material: &BootMaterial,
    rejections: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> std::net::SocketAddr {
    let server_profile =
        InternalMtlsProfile::from_identity(material.fabric().server(), ALPN_PLACEHOLDER)
            .expect("server profile");
    let config = Arc::new(server_profile.server_config().expect("mTLS server config"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let acceptor = tokio_rustls::TlsAcceptor::from(Arc::clone(&config));
            let router = surface::fabric_router();
            let rejections = rejections.clone();
            tokio::spawn(async move {
                if let Ok(stream) = acceptor.accept(tcp).await {
                    let io = hyper_util::rt::TokioIo::new(stream);
                    let svc = hyper_util::service::TowerToHyperService::new(router);
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(io, svc)
                        .await;
                } else {
                    // A refused TLS accept IS the recipe's loud rejection.
                    if let Some(flag) = rejections {
                        flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            });
        }
    });
    addr
}

#[tokio::test]
async fn the_fabric_mtls_door_proves_client_certs_by_construction() {
    let material = BootMaterial::generate().unwrap_or_else(|e| panic!("provision: {e}"));
    let rejected = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let addr = boot_fabric_door(&material, Some(Arc::clone(&rejected))).await;
    let loopback_name = ServerName::from(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));

    // A client WITHOUT a certificate is refused: the server-side abort lands
    // as the acceptor's typed error; on the client side the request read
    // fails or stays empty (the alert arrives after the client's flight).
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from(
            material.fabric().server().chain[0].der().to_vec(),
        ))
        .expect("fabric root");
    let anonymous = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_protocol_versions(&[&version::TLS13])
    .expect("client versions")
    .with_root_certificates(roots)
    .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(anonymous));
    let tcp = tokio::net::TcpStream::connect(addr).await.expect("tcp");
    let anonymous_stream = connector.connect(loopback_name.clone(), tcp).await;
    // A typed handshake refusal on connect is the same refusal as the
    // read-time one; either way, no serving channel survives.
    if let Ok(mut stream) = anonymous_stream {
        use tokio::io::AsyncReadExt;
        let mut sink = Vec::new();
        let read_outcome = stream.read_to_end(&mut sink).await;
        let refused_at_use = read_outcome.is_err() || sink.is_empty();
        assert!(
            refused_at_use,
            "no client cert → no serving channel: read {sink:?}"
        );
    }
    for _ in 0..50 {
        if rejected.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        rejected.load(std::sync::atomic::Ordering::SeqCst),
        "the server must record the refused TLS accept (client-certs-required by construction)"
    );

    // The recipe's client cert rides the channel.
    let client_profile =
        InternalMtlsProfile::from_identity(material.fabric().client(), ALPN_PLACEHOLDER)
            .expect("client profile");
    let certified = tokio_rustls::TlsConnector::from(Arc::new(
        client_profile.client_config().expect("client config"),
    ));
    let tcp = tokio::net::TcpStream::connect(addr).await.expect("tcp");
    let mut tls = certified
        .connect(loopback_name, tcp)
        .await
        .expect("certified channel");
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    tls.write_all(b"GET /healthz HTTP/1.1\r\nhost: fabric\r\nconnection: close\r\n\r\n")
        .await
        .expect("write");
    let mut response = Vec::new();
    tls.read_to_end(&mut response).await.expect("read");
    let rendered = String::from_utf8_lossy(&response);
    assert!(
        rendered.starts_with("HTTP/1.1 200"),
        "fabric healthz 200: {rendered}"
    );
    assert!(
        rendered.contains(surface::FABRIC_HEALTHZ_BODY),
        "the mTLS body is served: {rendered}"
    );
    let _ = daf_httptest::EDGE_ADDRESS_OF_RECORD;
    let _ = daf_httptest::FABRIC_ADDRESS_OF_RECORD;
}

#[tokio::test]
async fn fabric_status_declares_itself_not_a_scan_target() {
    let material = BootMaterial::generate().unwrap_or_else(|e| panic!("provision: {e}"));
    let addr = boot_fabric_door(&material, None).await;
    let client_profile =
        InternalMtlsProfile::from_identity(material.fabric().client(), ALPN_PLACEHOLDER)
            .expect("client profile");
    let certified =
        tokio_rustls::TlsConnector::from(Arc::new(client_profile.client_config().expect("cfg")));
    let tcp = tokio::net::TcpStream::connect(addr).await.expect("tcp");
    let server_name = ServerName::from(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
    let mut tls = certified.connect(server_name, tcp).await.expect("connect");
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    tls.write_all(b"GET /fabric-status HTTP/1.1\r\nhost: fabric\r\nconnection: close\r\n\r\n")
        .await
        .expect("write");
    let mut response = Vec::new();
    tls.read_to_end(&mut response).await.expect("read");
    let rendered = String::from_utf8_lossy(&response);
    assert!(
        rendered.contains("\"scan_target\": false"),
        "the fabric door declares itself not a scan target: {rendered}"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Constants shape.
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn the_harness_constants_carry_their_recorded_shapes() {
    assert_eq!(daf_httptest::EDGE_ADDRESS_OF_RECORD, "127.0.0.1:8059");
    assert_eq!(daf_httptest::FABRIC_ADDRESS_OF_RECORD, "127.0.0.1:8069");
    assert_eq!(daf_httptest::EDGE_URL_OF_RECORD, "https://127.0.0.1:8059");
    assert!(surface::EDGE_HEALTHZ_BODY.contains("\"door\": \"edge-tls13\""));
    assert!(surface::FABRIC_STATUS_BODY.contains("\"scan_target\": false"));
    assert_eq!(probe::SCAN_PROBE_PATH, "/scan-probe");
    assert_eq!(probe::SCAN_PROBE_PARAM, "name");
}
