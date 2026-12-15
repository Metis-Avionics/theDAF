//! daf-http TLS behavioral spec: the handshake matrix (TLS 1.2 rejected
//! loudly, hybrid X25519MLKEM768 negotiated first, internal mTLS both
//! directions), the typed refusal paths, HSTS/ALPN constants, and the fabric
//! connector seam over a real socket. The bindings live in theDAF.toml [tls].

use std::io::{Read, Write};
use std::sync::Arc;

use axum::routing::get;
use daf_crypto::{IdentityMaterial, IdentityRole, InternalCa, MlDsa65KeyPair};
use daf_http::tls::{
    ALPN_PLACEHOLDER, EdgeTlsProfile, HSTS_DEFAULT_MAX_AGE_SECS, Hsts, InternalMtlsProfile,
    MtlsConnector, PQ_HYBRID_KX_NAME, TLS13_ONLY, hsts_value, with_hsts,
};
use daf_messaging::{
    FabricConnector, FabricProfile, PlaintextConnector, TransportIdentity, TransportKind,
};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, ServerName};

// ─────────────────────────────────────────────────────────────────────────────
// In-process crossover duplex (deterministic handshakes, no sockets).
// ─────────────────────────────────────────────────────────────────────────────

struct Half {
    rx: Arc<std::sync::Mutex<std::collections::VecDeque<u8>>>,
    tx: Arc<std::sync::Mutex<std::collections::VecDeque<u8>>>,
}

fn halves() -> (Half, Half) {
    let c2s = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
    let s2c = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
    (
        Half {
            rx: s2c.clone(),
            tx: c2s.clone(),
        },
        Half { rx: c2s, tx: s2c },
    )
}

impl Read for Half {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut rx = self.rx.lock().unwrap();
        if rx.is_empty() {
            return Err(std::io::Error::from(std::io::ErrorKind::WouldBlock));
        }
        let n = rx.len().min(buf.len());
        for slot in buf.iter_mut().take(n) {
            *slot = rx.pop_front().unwrap();
        }
        Ok(n)
    }
}

impl Write for Half {
    fn write(&mut self, src: &[u8]) -> std::io::Result<usize> {
        self.tx.lock().unwrap().extend(src.iter().cloned());
        Ok(src.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Drive a rustls pair to completion, or to the first loud failure.
fn drive(
    c: &mut rustls::ClientConnection,
    cp: &mut Half,
    s: &mut rustls::ServerConnection,
    sp: &mut Half,
    max_steps: usize,
) -> Result<usize, String> {
    for step in 0..max_steps {
        let _ = c.complete_io(&mut *cp);
        let _ = s.complete_io(&mut *sp);
        let c_err = c
            .process_new_packets()
            .err()
            .map(|e| format!("client-side: {e}"));
        let s_err = s
            .process_new_packets()
            .err()
            .map(|e| format!("server-side: {e}"));
        if let Some(e) = c_err.or(s_err) {
            return Err(e);
        }
        if !c.is_handshaking() && !s.is_handshaking() {
            return Ok(step + 1);
        }
    }
    Err("handshake did not complete within budget".into())
}

/// A fabric identity set: internal CA + server + client material.
fn fabric() -> (Arc<InternalCa>, IdentityMaterial, IdentityMaterial) {
    let ca = InternalCa::generate_with_common_name("test fabric CA", 86_400).expect("ca");
    // The server leaf carries its DNS name plus the loopback IP SAN so the
    // real-socket connector path validates (fabric DNS and the loopback are
    // the same name-space in these proofs).
    let server = ca
        .issue(
            IdentityRole::Server,
            "fabric-node-1",
            &["fabric-node-1".to_string(), "127.0.0.1".to_string()],
            3600,
        )
        .expect("server")
        .material;
    let client = ca
        .issue(
            IdentityRole::Client,
            "fabric-client-1",
            &["fabric-client-1".to_string()],
            3600,
        )
        .expect("client")
        .material;
    (Arc::new(ca), server, client)
}

fn server_profile(_ca: &InternalCa, server: &IdentityMaterial) -> InternalMtlsProfile {
    InternalMtlsProfile::from_identity(server, ALPN_PLACEHOLDER).expect("profile")
}

// ─────────────────────────────────────────────────────────────────────────────
// The handshake matrix.
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn internal_mtls_handshake_completes_and_negotiates_hybrid_first() {
    let (ca, server, client) = fabric();
    let profile = server_profile(&ca, &server);
    let srv_cfg = Arc::new(profile.server_config().expect("server config"));

    // The client view of the SAME fabric identity.
    let client_cfg = {
        let client_profile =
            InternalMtlsProfile::from_identity(&client, ALPN_PLACEHOLDER).expect("client profile");
        client_profile.client_config().expect("client config")
    };

    let (mut cpipe, mut spipe) = halves();
    let mut client =
        rustls::ClientConnection::new(Arc::new(client_cfg), "fabric-node-1".try_into().unwrap())
            .expect("client conn");
    let mut server = rustls::ServerConnection::new(srv_cfg).expect("server conn");

    let rounds = drive(&mut client, &mut cpipe, &mut server, &mut spipe, 32)
        .expect("internal mTLS handshake completes");

    // Protocol pinned: ALPN placeholder, TLS 1.3, hybrid PQ key exchange.
    assert_eq!(
        client.alpn_protocol().map(|p| p.to_vec()),
        Some(b"daf-http/1".to_vec())
    );
    assert!(client.protocol_version() == Some(rustls::ProtocolVersion::TLSv1_3));
    let kx = client.negotiated_key_exchange_group().map(|g| {
        g.name()
            .as_str()
            .map_or_else(String::new, |s| s.to_string())
    });
    assert_eq!(
        kx.as_deref(),
        Some(PQ_HYBRID_KX_NAME),
        "negotiated kx must be the hybrid"
    );
    eprintln!("handshake complete in {rounds} rounds (hybrid {PQ_HYBRID_KX_NAME})");
}

#[test]
fn default_provider_leads_with_the_hybrid() {
    // Evidence the pinned provider ordering: X25519MLKEM768 is the FIRST key
    // exchange group offered — the negotiation proof above pins the outcome,
    // this pins the upstream ordering this profile depends on.
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    let names: Vec<&str> = provider
        .kx_groups
        .iter()
        .filter_map(|g| g.name().as_str())
        .collect();
    assert_eq!(names.first().copied(), Some(PQ_HYBRID_KX_NAME));
    // And the groups the profile would configure keep the hybrid first even
    // if upstream reordered (the reorder-proof lives in the negotiation test;
    // here the plain provider must already agree).
    assert!(names.contains(&"X25519"));
    assert!(names.contains(&"secp256r1"));
}

#[test]
fn tls12_client_hello_is_rejected_loudly() {
    let (ca, server, _) = fabric();
    let profile = server_profile(&ca, &server);
    let srv_cfg = profile.server_config().expect("server config");

    // A TLS 1.2-ONLY client: exactly what a downgrade attempt looks like.
    let cfg12 = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_protocol_versions(&[&rustls::version::TLS12])
    .expect("tls12 client cfg (test-only)")
    .with_root_certificates(rustls::RootCertStore::empty())
    .with_no_client_auth();

    let (mut cpipe, mut spipe) = halves();
    let mut c12 =
        rustls::ClientConnection::new(Arc::new(cfg12), "fabric-node-1".try_into().unwrap())
            .expect("tls12 client conn");
    let mut s13 = rustls::ServerConnection::new(Arc::new(srv_cfg)).expect("tls13 server conn");

    let err = drive(&mut c12, &mut cpipe, &mut s13, &mut spipe, 16)
        .expect_err("TLS 1.2 must fail loudly against the TLS13-only profile");
    // The server speaks the loud refusal shape (rustls names the mismatch).
    assert!(
        err.contains("server-side:"),
        "the server is the loud party: {err}"
    );
    assert!(
        err.to_lowercase().contains("incompatib")
            || err.to_lowercase().contains("tls12")
            || err.to_lowercase().contains("protocol"),
        "the refusal must name the protocol mismatch: {err}"
    );
}

#[test]
fn client_without_a_certificate_fails_loudly() {
    let (ca, server, _) = fabric();
    let profile = server_profile(&ca, &server);
    let srv_cfg = profile.server_config().expect("server config");

    // A root-store-only client (no client auth): the profile requires certs.
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from(ca.root_certificate().der().to_vec()))
        .expect("root");
    let no_client = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_protocol_versions(TLS13_ONLY)
    .expect("tls13")
    .with_root_certificates(roots)
    .with_no_client_auth();

    let (mut cpipe, mut spipe) = halves();
    let mut client =
        rustls::ClientConnection::new(Arc::new(no_client), "fabric-node-1".try_into().unwrap())
            .expect("client conn");
    let mut server = rustls::ServerConnection::new(Arc::new(srv_cfg)).expect("server conn");

    let err = drive(&mut client, &mut cpipe, &mut server, &mut spipe, 32)
        .expect_err("client without a cert must fail loudly");
    assert!(
        err.contains("server-side:"),
        "the server is the loud party: {err}"
    );
}

#[test]
fn foreign_ca_client_fails_loudly() {
    let (ca, server, _) = fabric();
    let profile = server_profile(&ca, &server);
    let srv_cfg = Arc::new(profile.server_config().expect("server config"));

    // A client on the WRONG fabric: its CA is not the server's anchor.
    let other = InternalCa::generate_with_common_name("other fabric CA", 86_400).expect("other ca");
    let attacker = other
        .issue(
            IdentityRole::Client,
            "impostor",
            &["impostor.example".to_string()],
            3600,
        )
        .expect("attacker")
        .material;

    let client_cfg = InternalMtlsProfile::from_identity(&attacker, ALPN_PLACEHOLDER)
        .expect("attacker profile")
        .client_config()
        .expect("attacker config");

    let (mut cpipe, mut spipe) = halves();
    let mut client =
        rustls::ClientConnection::new(Arc::new(client_cfg), "fabric-node-1".try_into().unwrap())
            .expect("client conn");
    let mut server = rustls::ServerConnection::new(srv_cfg).expect("server conn");

    let err = drive(&mut client, &mut cpipe, &mut server, &mut spipe, 32)
        .expect_err("foreign-CA client must fail loudly");
    // The mismatch is rejected on whichever side validates first — both are
    // loud and neither direction ever completes.
    assert!(
        err.contains("server-side:") || err.contains("client-side:"),
        "one side must reject loudly: {err}"
    );
}

#[test]
fn edge_slot_refuses_non_ecdsa_keys() {
    // Feed the edge slot an ML-DSA-65 key: the classical-only contract is a
    // typed refusal, not a handshake-time surprise.
    let key = MlDsa65KeyPair::generate().expect("ml-dsa-65 key");
    let bad = PrivateKeyDer::Pkcs8(key.serialize_pkcs8_der().into());
    let e = EdgeTlsProfile::from_parts(
        vec![CertificateDer::from(vec![0u8; 16])],
        bad,
        &[],
        Hsts::default(),
    )
    .expect_err("ML-DSA keys do not ride the edge slot");
    assert!(
        matches!(e, daf_http::tls::TlsError::EdgeSlotClassicalOnly(_)),
        "got: {e}"
    );
}

#[test]
fn hsts_and_alpn_defaults_are_pinned() {
    // HSTS-safe defaults: two years, subdomains, no preload.
    assert_eq!(HSTS_DEFAULT_MAX_AGE_SECS, 63_072_000);
    assert_eq!(hsts_value(), "max-age=63072000; includeSubDomains");
    assert_eq!(
        Hsts::default().value(),
        "max-age=63072000; includeSubDomains"
    );
    assert_eq!(
        Hsts {
            max_age_secs: 60,
            include_subdomains: false
        }
        .value(),
        "max-age=60"
    );
    // ALPN placeholder is the named shape the profiles negotiate.
    assert_eq!(ALPN_PLACEHOLDER.len(), 1);
    assert_eq!(&ALPN_PLACEHOLDER[0], b"daf-http/1");
    // The profile configures exactly that ALPN.
    let (ca, server, _) = fabric();
    let profile = server_profile(&ca, &server);
    let cfg = profile.server_config().expect("server config");
    assert_eq!(cfg.alpn_protocols, vec![b"daf-http/1".to_vec()]);
}

// ─────────────────────────────────────────────────────────────────────────────
// Fabric connector seam over a real (threaded, localhost-only) socket.
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn fabric_connector_travels_over_mtls_and_reports_what_it_is() {
    let (ca, server, client) = fabric();
    let sp = InternalMtlsProfile::from_identity(&server, ALPN_PLACEHOLDER).expect("server profile");
    let cp = InternalMtlsProfile::from_identity(&client, ALPN_PLACEHOLDER).expect("client profile");

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let srv_cfg = Arc::new(sp.server_config().expect("server config"));

    // One-shot server thread: accept, handshake, answer one byte.
    let handle = std::thread::spawn(move || {
        let (mut tcp, _) = listener.accept().expect("accept");
        let mut conn = rustls::ServerConnection::new(srv_cfg).expect("server conn");
        let _ = conn.complete_io(&mut tcp);
        let mut stream = rustls::Stream {
            conn: &mut conn,
            sock: &mut tcp,
        };
        let mut buf = [0u8; 3];
        let _ = stream.read(&mut buf);
        let _ = stream.write_all(b"pong");
    });

    let connector = MtlsConnector::new(&cp).expect("connector");
    let profile_pair = FabricProfile {
        transport: TransportIdentity {
            common_name: "fabric-client-1".to_string(),
            leaf_der: client.leaf.der().to_vec(),
            chain_der: vec![ca.root_certificate().der().to_vec()],
        },
        envelope: daf_messaging::EnvelopeIdentity {
            key_id: "kid-mtls".to_string(),
            version: 3,
        },
    };
    let channel = connector
        .connect(&profile_pair, &format!("127.0.0.1:{}", addr.port()))
        .expect("mtls channel");
    assert_eq!(channel.transport, TransportKind::Mtls);
    assert_eq!(channel.protocol, "daf-http/1");
    handle.join().expect("server thread");
}

#[test]
fn connector_refuses_foreign_profiles() {
    let (_, _, client) = fabric();
    let cp = InternalMtlsProfile::from_identity(&client, ALPN_PLACEHOLDER).expect("client profile");
    let connector = MtlsConnector::new(&cp).expect("connector");

    // A different leaf (unparseable filler) is a profile mismatch, loud.
    let foreign = FabricProfile {
        transport: TransportIdentity {
            common_name: "not-ours".to_string(),
            leaf_der: vec![0x30, 0x00],
            chain_der: vec![vec![0x30, 0x00]],
        },
        envelope: daf_messaging::EnvelopeIdentity {
            key_id: "k".to_string(),
            version: 1,
        },
    };
    let e = connector
        .connect(&foreign, "127.0.0.1:1")
        .expect_err("foreign profile must not ride our channel");
    assert!(
        matches!(e, daf_messaging::FabricTransportError::ProfileMismatch(_)),
        "got: {e}"
    );

    // Malformed identities are loud before any socket opens.
    let empty = FabricProfile {
        transport: TransportIdentity {
            common_name: String::new(),
            leaf_der: Vec::new(),
            chain_der: Vec::new(),
        },
        envelope: daf_messaging::EnvelopeIdentity {
            key_id: "k".to_string(),
            version: 1,
        },
    };
    assert!(connector.connect(&empty, "127.0.0.1:1").is_err());
}

#[test]
fn plaintext_connector_reports_what_it_is_not() {
    let profile = FabricProfile {
        transport: TransportIdentity {
            common_name: "c".to_string(),
            leaf_der: vec![0x30],
            chain_der: vec![vec![0x30]],
        },
        envelope: daf_messaging::EnvelopeIdentity {
            key_id: "k".to_string(),
            version: 1,
        },
    };
    let channel = PlaintextConnector
        .connect(&profile, "fabric:7001")
        .expect("plaintext channel");
    assert_eq!(
        channel.transport,
        TransportKind::Plaintext,
        "never impersonates mTLS"
    );
    assert_eq!(channel.endpoint, "fabric:7001");
    assert!(channel.protocol.is_empty());
}

// ─────────────────────────────────────────────────────────────────────────────
// Real-socket edge termination: axum router + HSTS, on the wire.
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn edge_termination_serves_the_axum_router_with_hsts_on_the_wire() {
    // Classical ECDSA P-256 self-signed cert with an IP SAN (the edge slot).
    let key = rcgen::KeyPair::generate().expect("ec keygen (P-256 default)");
    // A self-signed END-ENTITY cert (the edge is not a CA — marking it one
    // would trip webpki's CaUsedAsEndEntity, loud but for the wrong reason).
    let params = rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()]).expect("params");
    let cert = params.self_signed(&key).expect("self-sign");

    let profile = EdgeTlsProfile::from_parts(
        vec![cert.der().clone()],
        PrivateKeyDer::Pkcs8(key.serialize_der().into()),
        ALPN_PLACEHOLDER,
        Hsts::default(),
    )
    .expect("edge profile");
    let srv_cfg = Arc::new(profile.server_config().expect("server config"));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");

    let app = with_hsts(
        axum::Router::new().route("/ok", get(|| async { "ok" })),
        Hsts::default(),
    );
    tokio::spawn(async move {
        let acceptor = tokio_rustls::TlsAcceptor::from(srv_cfg);
        loop {
            let (tcp, _) = match listener.accept().await {
                Ok(t) => t,
                Err(_) => return,
            };
            let acceptor = acceptor.clone();
            let app = app.clone();
            tokio::spawn(async move {
                if let Ok(stream) = acceptor.accept(tcp).await {
                    let io = hyper_util::rt::TokioIo::new(stream);
                    let svc = hyper_util::service::TowerToHyperService::new(app);
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(io, svc)
                        .await;
                }
            });
        }
    });

    // Client: trust the edge cert, TLS 1.3 only, IP SAN, no client auth.
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(cert.der().clone())
        .expect("edge root");
    let ccfg = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_protocol_versions(TLS13_ONLY)
    .expect("client versions")
    .with_root_certificates(roots)
    .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(ccfg));

    let tcp = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let server_name =
        ServerName::from(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
    let mut tls = connector
        .connect(server_name, tcp)
        .await
        .expect("tls connect");

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    tls.write_all(b"GET /ok HTTP/1.1\r\nhost: edge\r\nconnection: close\r\n\r\n")
        .await
        .expect("write request");
    let mut response = Vec::new();
    tls.read_to_end(&mut response).await.expect("read response");
    let head = String::from_utf8_lossy(&response);
    assert!(head.starts_with("HTTP/1.1 200"), "got: {head}");
    assert!(
        head.to_lowercase().contains("strict-transport-security"),
        "HSTS must be on the wire: {head}"
    );
    assert!(
        head.contains("max-age=63072000; includeSubDomains"),
        "the pinned HSTS value must ride the response: {head}"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Soak: flag-gated bounded handshake storm. Default OFF (CI does not pay it);
// `DAF_TLS_SOAK=1 cargo test -p daf-http` runs it.
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn soak_handshake_storm_bounded_and_flag_gated() {
    let Ok(flag) = std::env::var("DAF_TLS_SOAK") else {
        eprintln!("skipped: set DAF_TLS_SOAK=1 to run the handshake storm");
        return;
    };
    if flag.is_empty() || flag == "0" {
        eprintln!("skipped: DAF_TLS_SOAK unset/0");
        return;
    }
    // Bounded budget: 25 fresh-fabric handshakes through the duplex drive.
    for i in 0..25 {
        let (ca, server, client) = fabric();
        let sp = InternalMtlsProfile::from_identity(&server, ALPN_PLACEHOLDER).expect("sp");
        let cp = InternalMtlsProfile::from_identity(&client, ALPN_PLACEHOLDER).expect("cp");
        let srv_cfg = sp.server_config().expect("server config");
        let client_cfg = cp.client_config().expect("client config");
        let (mut cpipe, mut spipe) = halves();
        let mut cli = rustls::ClientConnection::new(
            Arc::new(client_cfg),
            "fabric-node-1".try_into().unwrap(),
        )
        .expect("conn");
        let mut srv = rustls::ServerConnection::new(Arc::new(srv_cfg)).expect("conn");
        drive(&mut cli, &mut cpipe, &mut srv, &mut spipe, 32)
            .unwrap_or_else(|e| panic!("storm handshake #{i} failed: {e}"));
        assert_eq!(
            cli.negotiated_key_exchange_group()
                .map(|g| g.name().as_str().unwrap_or("").to_string())
                .as_deref(),
            Some(PQ_HYBRID_KX_NAME)
        );
        let _ = ca;
    }
}
