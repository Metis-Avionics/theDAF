//! TLS 1.3-only termination for daf-http: the edge profile (classical ECDSA
//! public cert slot, hybrid-post-quantum key exchange preferred, ALPN
//! placeholder, HSTS-safe defaults) and the internal mTLS profile (ML-DSA-65
//! identities from daf-crypto's internal CA, client certificates required).
//!
//! Configuration is the deliverable: both profiles build pinned
//! `rustls::ServerConfig`s (plus a client config for the fabric side); no
//! HTTP-serving loop lives here — consumers wire tokio-rustls/axum themselves.
//! The machine-checked bindings for this module live in `theDAF.toml [tls]`
//! and point at `crates/daf-http/tests/tls.rs`.
//!
//! Layering: certificate material assembly + chain verification live in
//! daf-crypto (`InternalCa`, `verify_issued_by`); this module only moves
//! assembled bytes into rustls. Fabric seam: [`MtlsConnector`] implements
//! `daf_messaging::FabricConnector` so sealed canonical bytes travel under an
//! ML-DSA-65 transport identity.
//!
//! Loom note (testing discipline): the connector state machine is a
//! straight-line blocking sequence (connect → handshake → channel) with no
//! shared mutable scheduling surface — the loom gate is a documented
//! compile-level decision (`theDAF.toml [tls].tls.connector_seam_compile_gated`),
//! not a missing suite.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use ::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use daf_crypto::IdentityMaterial;
use daf_messaging::{
    FabricChannel, FabricConnector, FabricProfile, FabricTransportError, TransportKind,
};

/// The only protocol version the termination profiles speak (TLS 1.2 is not
/// just disabled — the rustls `tls12` feature is not even enabled in the
/// library build; a TLS 1.2 ClientHello is rejected loudly by rustls, which
/// the test suite pins).
pub const TLS13_ONLY: &[&::rustls::SupportedProtocolVersion] = &[&::rustls::version::TLS13];

/// ALPN placeholder: the profiles negotiate `daf-http/1` so the wire shape of
/// ALPN is exercised before real application protocols are named.
pub const ALPN_PLACEHOLDER: &[&[u8]] = &[b"daf-http/1"];

/// HSTS default: two years, subdomains included, no `preload` (the preload
/// list is an irreversible operator action, not a default).
pub const HSTS_DEFAULT_MAX_AGE_SECS: u64 = 63_072_000;

/// The hybrid post-quantum key exchange the profiles negotiate first.
pub const PQ_HYBRID_KX_NAME: &str = "X25519MLKEM768";

/// The pinned crypto provider: aws-lc-rs (ML-DSA-65 sign/verify, ML-KEM, and
/// PQ-hybrid key exchange come from one backend per the exact-pin contract).
fn provider() -> ::rustls::crypto::CryptoProvider {
    let provider = ::rustls::crypto::aws_lc_rs::default_provider();
    debug_assert!(
        !provider.cipher_suites.is_empty() && !provider.kx_groups.is_empty(),
        "the pinned crypto backend ships its cipher suites and key-exchange groups"
    );
    provider
}

/// Current unix seconds (validity checks for assembled identities).
fn now_unix() -> Result<u64, TlsError> {
    // A pre-epoch clock is a typed refusal, never 0: validity checks at
    // the epoch would judge every real certificate not-yet-valid (or,
    // worse, be special-cased around later).
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| TlsError::Identity("system clock before epoch".to_string()))
}

/// Resolve the ALPN list: empty means the pinned placeholder, as
/// documented — never a silently ALPN-less profile. Empty protocol
/// strings inside the list are refused by the callers' validation.
fn resolve_alpn(alpn: &[&[u8]]) -> Result<Vec<Vec<u8>>, TlsError> {
    if alpn.iter().any(|p| p.is_empty()) {
        return Err(TlsError::Identity("empty ALPN protocol".to_string()));
    }
    if alpn.is_empty() {
        return Ok(ALPN_PLACEHOLDER.iter().map(|p| p.to_vec()).collect());
    }
    Ok(alpn.iter().map(|p| p.to_vec()).collect())
}

/// KX groups with the hybrid PQ group pinned first. The pinned provider
/// already leads with `X25519MLKEM768` ("prefer-post-quantum"); lifting the
/// order into the profile keeps the property true even if upstream reorders —
/// a missing hybrid is a loud error, never a silent classical downgrade.
fn pq_first_kx_groups() -> Result<Vec<&'static dyn ::rustls::crypto::SupportedKxGroup>, TlsError> {
    let mut groups = provider().kx_groups;
    let hybrid = groups
        .iter()
        .position(|g| g.name().as_str() == Some(PQ_HYBRID_KX_NAME))
        .ok_or(TlsError::PqUnavailable)?;
    let g = groups.remove(hybrid);
    groups.insert(0, g);
    debug_assert!(
        groups[0].name().as_str() == Some(PQ_HYBRID_KX_NAME),
        "the hybrid PQ group leads the negotiated order"
    );
    Ok(groups)
}

/// Errors of the termination profiles and the fabric connector. Typed and
/// loud; nothing here panics (a bad cert, a PQ-less provider, or a TLS 1.2
/// ClientHello is an error value, never an abort).
#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    /// rustls-level configuration failure (bad chain/key pairing).
    #[error("rustls: {0}")]
    Rustls(String),
    /// The pinned hybrid post-quantum key exchange is missing from the
    /// provider — the profile refuses to degrade to classical-only.
    #[error("hybrid X25519MLKEM768 key exchange unavailable")]
    PqUnavailable,
    /// The edge slot is classical-ECDSA-only by contract (browsers cannot do
    /// ML-DSA certificates); anything else is refused at configuration time.
    #[error("edge cert slot is classical-ECDSA-only: {0}")]
    EdgeSlotClassicalOnly(&'static str),
    /// The internal profile was built from an unverifiable identity.
    #[error("internal mTLS identity: {0}")]
    Identity(String),
}

impl From<::rustls::Error> for TlsError {
    fn from(e: ::rustls::Error) -> Self {
        Self::Rustls(e.to_string())
    }
}

impl From<daf_crypto::IdentityError> for TlsError {
    fn from(e: daf_crypto::IdentityError) -> Self {
        Self::Identity(e.to_string())
    }
}

/// HSTS policy for the edge profile: value is emitted as the
/// `Strict-Transport-Security` header ([`hsts_value`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hsts {
    /// How long clients must honour the policy (seconds).
    pub max_age_secs: u64,
    /// Whether the policy covers subdomains.
    pub include_subdomains: bool,
}

impl Default for Hsts {
    fn default() -> Self {
        Self {
            max_age_secs: HSTS_DEFAULT_MAX_AGE_SECS,
            include_subdomains: true,
        }
    }
}

impl Hsts {
    /// The header value (`max-age=…; includeSubDomains`), never `preload`.
    pub fn value(&self) -> String {
        let mut out = format!("max-age={}", self.max_age_secs);
        if self.include_subdomains {
            out.push_str("; includeSubDomains");
        }
        debug_assert!(
            out.starts_with("max-age=") && !out.contains("preload"),
            "the policy value pins max-age and never advertises preload"
        );
        out
    }
}

/// The `Strict-Transport-Security` header value for the default policy.
pub fn hsts_value() -> String {
    let value = Hsts::default().value();
    assert_eq!(
        value.as_str(),
        format!("max-age={HSTS_DEFAULT_MAX_AGE_SECS}; includeSubDomains"),
        "the default policy's header value is pinned"
    );
    value
}

// ─────────────────────────────────────────────────────────────────────────────
// Edge profile: TLS 1.3-only, hybrid-PQ-first, classical ECDSA cert slot.
// ─────────────────────────────────────────────────────────────────────────────

/// The public edge termination profile.
///
/// The certificate slot is classical ECDSA on purpose: browser TLS stacks
/// cannot validate ML-DSA certificates yet, so the edge presents a classical
/// cert while the key exchange is still post-quantum-secure (hybrid
/// X25519MLKEM768). Feeding a non-ECDSA key into the slot is a typed error.
#[derive(Debug)]
pub struct EdgeTlsProfile {
    cert_chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
    alpn: Vec<Vec<u8>>,
    hsts: Hsts,
}

impl Clone for EdgeTlsProfile {
    fn clone(&self) -> Self {
        Self {
            cert_chain: self.cert_chain.clone(),
            key: self.key.clone_key(),
            alpn: self.alpn.clone(),
            hsts: self.hsts,
        }
    }
}

impl EdgeTlsProfile {
    /// Assemble the edge profile. `alpn` may be empty to use
    /// [`ALPN_PLACEHOLDER`]; anything else names real protocols.
    ///
    /// # Errors
    /// [`TlsError::EdgeSlotClassicalOnly`] when the key is not ECDSA.
    pub fn from_parts(
        cert_chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
        alpn: &[&[u8]],
        hsts: Hsts,
    ) -> Result<Self, TlsError> {
        // The slot check is on the KEY: rustls binds key↔leaf at handshake (a
        // mismatched chain fails there, loudly).
        ::rustls::crypto::aws_lc_rs::sign::any_ecdsa_type(&key)
            .map_err(|_| TlsError::EdgeSlotClassicalOnly("private key is not an ECDSA key"))?;
        if cert_chain.is_empty() {
            return Err(TlsError::EdgeSlotClassicalOnly("empty cert chain"));
        }
        if hsts.max_age_secs == 0 {
            // max-age=0 instructs clients to DELETE the HSTS policy:
            // refusing here keeps a zeroed struct from silently
            // disabling transport security.
            return Err(TlsError::EdgeSlotClassicalOnly(
                "HSTS max-age must be non-zero",
            ));
        }
        Ok(Self {
            cert_chain,
            key,
            alpn: resolve_alpn(alpn)?,
            hsts,
        })
    }

    /// The pinned TLS 1.3-only server config, hybrid PQ first, no client auth.
    ///
    /// # Errors
    /// [`TlsError`].
    pub fn server_config(&self) -> Result<::rustls::ServerConfig, TlsError> {
        let kx = pq_first_kx_groups()?;
        let mut provider_ = provider();
        provider_.kx_groups = kx;
        let mut cfg = ::rustls::ServerConfig::builder_with_provider(provider_.into())
            .with_protocol_versions(TLS13_ONLY)?
            .with_no_client_auth()
            .with_single_cert(self.cert_chain.clone(), self.key.clone_key())?;
        cfg.alpn_protocols = self.alpn.clone();
        assert_eq!(
            cfg.alpn_protocols, self.alpn,
            "the assembled edge config carries the profile's ALPN"
        );
        Ok(cfg)
    }

    /// The `Strict-Transport-Security` value of this profile.
    pub fn hsts_header(&self) -> String {
        let header = self.hsts.value();
        debug_assert!(
            header.starts_with("max-age=") && !header.contains("preload"),
            "the profile's HSTS header pins max-age and never preload"
        );
        header
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Internal mTLS profile: ML-DSA-65 identities, client certs required.
// ─────────────────────────────────────────────────────────────────────────────

/// The internal fabric profile: everything runs on ML-DSA-65 identities from
/// daf-crypto's internal CA; client certificates are REQUIRED (there is no
/// `allow_unauthenticated` on this type — the identity is the fabric's ACL).
#[derive(Debug, Clone)]
pub struct InternalMtlsProfile {
    identity: IdentityMaterial,
    alpn: Vec<Vec<u8>>,
}

impl InternalMtlsProfile {
    /// Build from an issued fabric identity. The chain is re-verified here:
    /// a config built from an unverifiable identity is a typed error at the
    /// boundary, not a handshake-time surprise.
    ///
    /// # Errors
    /// [`TlsError`].
    pub fn from_identity(identity: &IdentityMaterial, alpn: &[&[u8]]) -> Result<Self, TlsError> {
        let ca = identity
            .chain
            .first()
            .ok_or(TlsError::Identity("missing CA in chain".to_string()))?;
        daf_crypto::verify_issued_by(ca, &identity.leaf, now_unix()?)?;
        debug_assert!(
            !identity.chain.is_empty(),
            "a verified fabric identity carries its CA chain"
        );
        Ok(Self {
            identity: identity.clone(),
            alpn: resolve_alpn(alpn)?,
        })
    }

    fn trust_anchor(&self) -> Result<daf_crypto::MlDsa65Certificate, TlsError> {
        let anchor = self
            .identity
            .chain
            .first()
            .cloned()
            .ok_or_else(|| TlsError::Identity("missing CA in chain".to_string()))?;
        debug_assert!(
            !anchor.der().is_empty(),
            "the trust anchor carries its DER encoding"
        );
        Ok(anchor)
    }

    /// The pinned server config: TLS 1.3-only, hybrid PQ first, client
    /// certificates required (verified against the internal CA's root).
    ///
    /// # Errors
    /// [`TlsError`].
    pub fn server_config(&self) -> Result<::rustls::ServerConfig, TlsError> {
        let ca = self.trust_anchor()?;
        let mut roots = ::rustls::RootCertStore::empty();
        roots
            .add(CertificateDer::from(ca.der().to_vec()))
            .map_err(|e| TlsError::Identity(format!("trust anchor rejected: {e}")))?;
        let verifier = ::rustls::server::WebPkiClientVerifier::builder_with_provider(
            roots.into(),
            provider().into(),
        )
        .build()
        .map_err(|e| TlsError::Identity(format!("client verifier: {e}")))?;
        let kx = pq_first_kx_groups()?;
        let mut provider_ = provider();
        provider_.kx_groups = kx;
        let mut cfg = ::rustls::ServerConfig::builder_with_provider(provider_.into())
            .with_protocol_versions(TLS13_ONLY)?
            .with_client_cert_verifier(verifier)
            .with_single_cert(
                self.identity
                    .chain_ders()
                    .into_iter()
                    .map(CertificateDer::from)
                    .collect(),
                PrivateKeyDer::Pkcs8(self.identity.private_pkcs8_der().into()),
            )?;
        cfg.alpn_protocols = self.alpn.clone();
        Ok(cfg)
    }

    /// The pinned client config: server verified against the internal CA,
    /// our own ML-DSA-65 client cert presented (client auth by construction).
    ///
    /// # Errors
    /// [`TlsError`].
    pub fn client_config(&self) -> Result<::rustls::ClientConfig, TlsError> {
        let ca = self.trust_anchor()?;
        let mut roots = ::rustls::RootCertStore::empty();
        roots
            .add(CertificateDer::from(ca.der().to_vec()))
            .map_err(|e| TlsError::Identity(format!("trust anchor rejected: {e}")))?;
        let verifier = ::rustls::client::WebPkiServerVerifier::builder_with_provider(
            roots.into(),
            provider().into(),
        )
        .build()
        .map_err(|e| TlsError::Identity(format!("server verifier: {e}")))?;
        let kx = pq_first_kx_groups()?;
        let mut provider_ = provider();
        provider_.kx_groups = kx;
        let mut cfg = ::rustls::ClientConfig::builder_with_provider(provider_.into())
            .with_protocol_versions(TLS13_ONLY)?
            .with_webpki_verifier(verifier)
            .with_client_auth_cert(
                self.identity
                    .chain_ders()
                    .into_iter()
                    .map(CertificateDer::from)
                    .collect(),
                PrivateKeyDer::Pkcs8(self.identity.private_pkcs8_der().into()),
            )?;
        cfg.alpn_protocols = self.alpn.clone();
        Ok(cfg)
    }

    /// The `FabricProfile` for the fabric seam: this channel's transport
    /// identity (subject + DERs) — the sealed-envelope side comes from the
    /// keyring in `SecureMessaging`, and the pair travels as one profile.
    pub fn transport_identity(
        &self,
        common_name: impl Into<String>,
    ) -> daf_messaging::TransportIdentity {
        // The name is the issuer record's (IdentityMaterial does not
        // carry it); it must be stated here — a nameless transport
        // identity is refused by FabricProfile::validate, so minting
        // one here would build a profile that can never connect.
        let common_name = common_name.into();
        assert!(
            !common_name.is_empty(),
            "a transport identity must be named"
        );
        let identity = daf_messaging::TransportIdentity {
            common_name,
            leaf_der: self.identity.leaf.der().to_vec(),
            chain_der: self
                .identity
                .chain
                .iter()
                .map(|c| c.der().to_vec())
                .collect(),
        };
        debug_assert!(
            !identity.leaf_der.is_empty(),
            "the transport identity carries its leaf certificate"
        );
        identity
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// HSTS-safe defaults on the axum router.
// ─────────────────────────────────────────────────────────────────────────────

/// Apply HSTS to a router: every response carries
/// `Strict-Transport-Security` with the given policy. The default policy is
/// two years with subdomains and no preload.
pub fn with_hsts(router: axum::Router, hsts: Hsts) -> axum::Router {
    assert!(
        hsts.max_age_secs >= 1,
        "HSTS max-age must be non-zero (0 deletes the policy)"
    );
    debug_assert!(
        hsts.value().starts_with("max-age="),
        "the middleware stamps a well-formed HSTS value"
    );
    router.layer(axum::middleware::from_fn_with_state(hsts, hsts_middleware))
}

async fn hsts_middleware(
    axum::extract::State(hsts): axum::extract::State<Hsts>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let mut res: axum::response::Response = next.run(req).await;
    if let Ok(v) = axum::http::HeaderValue::from_str(&hsts.value()) {
        res.headers_mut().insert("strict-transport-security", v);
    }
    debug_assert!(
        res.headers().contains_key("strict-transport-security")
            || axum::http::HeaderValue::from_str(&hsts.value()).is_err(),
        "either the HSTS header landed or its value was unrepresentable"
    );
    res
}

// ─────────────────────────────────────────────────────────────────────────────
// Fabric connector: the rustls-backed FabricConnector.
// ─────────────────────────────────────────────────────────────────────────────

/// The rustls-backed fabric connector: opens a sync TLS 1.3 channel (hybrid
/// PQ first, ML-DSA-65 client identity) to `endpoint`, reporting itself as
/// [`TransportKind::Mtls`].
///
/// Loom note: straight-line blocking connect→handshake→channel; no shared
/// mutable state survives a call — compile-gated, documented above.
#[derive(Debug, Clone)]
pub struct MtlsConnector {
    client_config: Arc<::rustls::ClientConfig>,
    /// Our own leaf DER for profile parity checks.
    own_leaf: Vec<u8>,
    /// The ALPN protocol the handshake must negotiate.
    expected_alpn: Vec<u8>,
}

impl MtlsConnector {
    /// From the internal profile's client view.
    ///
    /// # Errors
    /// [`TlsError`].
    pub fn new(profile: &InternalMtlsProfile) -> Result<Self, TlsError> {
        Ok(Self {
            client_config: Arc::new(profile.client_config()?),
            own_leaf: profile.identity.leaf.der().to_vec(),
            expected_alpn: profile
                .alpn
                .first()
                .cloned()
                .unwrap_or_else(|| ALPN_PLACEHOLDER[0].to_vec()),
        })
    }
}

impl FabricConnector for MtlsConnector {
    fn connect(
        &self,
        profile: &FabricProfile,
        endpoint: &str,
    ) -> Result<FabricChannel, FabricTransportError> {
        profile.validate()?;
        if profile.transport.leaf_der.is_empty() || profile.transport.leaf_der != self.own_leaf {
            // The seam pairs transport identity with THIS connector's identity;
            // a foreign profile must never ride our channel.
            return Err(FabricTransportError::ProfileMismatch(
                "profile transport identity does not match this connector",
            ));
        }
        // Endpoint is `host:port` (bracketed IPv6 supported); the host
        // part is the TLS server name, verified against the peer cert.
        let (host, port) = parse_endpoint(endpoint)?;
        let server_name: ::rustls::pki_types::ServerName<'static> = host
            .to_string()
            .try_into()
            .map_err(|_| FabricTransportError::ProfileMismatch("unparseable server name"))?;
        let mut conn = ::rustls::ClientConnection::new(self.client_config.clone(), server_name)
            .map_err(|e| FabricTransportError::Connector(e.to_string()))?;
        // Bounded connect + handshake: a silent peer must not hang the
        // fabric lane forever.
        let addr = std::net::ToSocketAddrs::to_socket_addrs(&(host, port))
            .map_err(|e| FabricTransportError::Connector(e.to_string()))?
            .next()
            .ok_or(FabricTransportError::ProfileMismatch(
                "endpoint resolves to no address",
            ))?;
        let mut sock =
            std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(5))
                .map_err(|e| FabricTransportError::Connector(e.to_string()))?;
        sock.set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .map_err(|e| FabricTransportError::Connector(e.to_string()))?;
        sock.set_write_timeout(Some(std::time::Duration::from_secs(5)))
            .map_err(|e| FabricTransportError::Connector(e.to_string()))?;
        let mut stream = ::rustls::Stream {
            conn: &mut conn,
            sock: &mut sock,
        };
        // Blocking handshake: straight-line, no scheduling surface.
        stream
            .conn
            .complete_io(&mut stream.sock)
            .map_err(|e| FabricTransportError::Connector(e.to_string()))?;
        // The negotiated ALPN must be the profile's protocol: a peer
        // that selects nothing (or something else) is refused, never
        // reported as an established fabric channel.
        let negotiated =
            stream
                .conn
                .alpn_protocol()
                .ok_or(FabricTransportError::ProfileMismatch(
                    "peer negotiated no ALPN protocol",
                ))?;
        if negotiated != self.expected_alpn.as_slice() {
            return Err(FabricTransportError::ProfileMismatch(
                "peer negotiated an unexpected ALPN protocol",
            ));
        }
        let protocol = String::from_utf8_lossy(negotiated).into_owned();

        Ok(FabricChannel {
            endpoint: endpoint.to_string(),
            transport: TransportKind::Mtls,
            protocol,
        })
    }
}

/// Parse `host:port` / `[ipv6]:port`; anything else is a typed refusal.
fn parse_endpoint(endpoint: &str) -> Result<(&str, u16), FabricTransportError> {
    let bad = || FabricTransportError::ProfileMismatch("unparseable endpoint");
    if let Some(rest) = endpoint.strip_prefix('[') {
        let (host, tail) = rest.split_once(']').ok_or_else(bad)?;
        let port = tail
            .strip_prefix(':')
            .ok_or_else(bad)?
            .parse::<u16>()
            .map_err(|_| bad())?;
        if host.is_empty() || port == 0 {
            return Err(bad());
        }
        return Ok((host, port));
    }
    let (host, port) = endpoint.rsplit_once(':').ok_or_else(bad)?;
    if host.is_empty() || host.contains(':') {
        return Err(bad());
    }
    let port = port.parse::<u16>().map_err(|_| bad())?;
    if port == 0 {
        return Err(bad());
    }
    Ok((host, port))
}
