//! The fabric TLS connector seam.
//!
//! Sealed canonical bytes (`kem_ct ‖ aead_ct ‖ key_id ‖ version`) now travel
//! over mTLS ML-DSA-65 transport identities. This module owns the two sides of
//! the seam in one profile type — [`FabricProfile`] ([`TransportIdentity`] +
//! [`EnvelopeIdentity`]) — and the [`FabricConnector`] trait the transport
//! layer implements. The rustls-backed connector lives in daf-http (transport
//! wiring); this module also carries the explicitly-named non-TLS
//! [`PlaintextConnector`] so existing tests and staged rollouts keep their
//! behavior byte-identical. No async runtime, no panics: typed errors only.
//!
//! Loom note (testing discipline): there is no scheduling-sensitive state
//! machine here — a connector is a single blocking call resolving a profile
//! into a channel, with no shared mutable surface — so the loom gate is a
//! documented compile-level decision rather than a suite (see theDAF.toml
//! `[tls]`, clause `tls.connector_seam_compile_gated`).

use std::fmt;

/// Transport-side identity: an ML-DSA-65 leaf + its chain, as issued by
/// daf-crypto's internal CA and handed over DER-first (no crypto types here —
/// the seam stays transport-shaped; codecs live in daf-crypto).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportIdentity {
    /// The endpoint's identity name, as the CA recorded it.
    pub common_name: String,
    /// The endpoint's DER-encoded ML-DSA-65 leaf certificate.
    pub leaf_der: Vec<u8>,
    /// The issuer chain (CA root first), also DER bytes.
    pub chain_der: Vec<Vec<u8>>,
}

impl TransportIdentity {
    /// Loud shape check: a fabric endpoint cannot connect nameless or
    /// chainless.
    pub fn validate(&self) -> Result<(), FabricTransportError> {
        if self.common_name.is_empty()
            || self.leaf_der.is_empty()
            || self.chain_der.is_empty()
            || self.chain_der.iter().any(|der| der.is_empty())
        {
            return Err(FabricTransportError::MalformedIdentity);
        }
        Ok(())
    }
}

/// Envelope-side identity: exactly the fields carried by the canonical bytes
/// (`key_id` string, big-endian u32 `version`) — the sealed envelope's owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvelopeIdentity {
    /// The PQC keyring identity that owns (signs/seals) the envelope.
    pub key_id: String,
    /// The keyring entry's version.
    pub version: u32,
}

/// The fabric profile: transport identity + sealed envelope. One type proves
/// the pairing — the endpoint that owns the ML-DSA keyring key also owns the
/// ML-DSA-65 mTLS identity, and a mismatch between the two sides is a typed
/// connector error, not a silent rebind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FabricProfile {
    /// The mTLS half of the pairing.
    pub transport: TransportIdentity,
    /// The sealed-envelope half of the pairing.
    pub envelope: EnvelopeIdentity,
}

impl FabricProfile {
    /// Both halves must be named: an empty envelope `key_id` pairs with
    /// nothing and must never validate as a fabric profile.
    pub fn validate(&self) -> Result<(), FabricTransportError> {
        self.transport.validate()?;
        if self.envelope.key_id.is_empty() {
            return Err(FabricTransportError::MalformedIdentity);
        }
        Ok(())
    }
}

/// What a channel actually got — loud even on success: a [`PlaintextConnector`]
/// channel reports `Plaintext`, so nothing can accidentally believe it is on
/// mTLS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    /// mTLS with ML-DSA-65 identities (internal profile).
    Mtls,
    /// The explicit non-TLS reference transport (tests, staged rollout).
    Plaintext,
}

impl fmt::Display for TransportKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug_assert!(
            matches!(self, TransportKind::Mtls | TransportKind::Plaintext),
            "both transports render their honest label"
        );
        match self {
            Self::Mtls => f.write_str("mtls"),
            Self::Plaintext => f.write_str("plaintext"),
        }
    }
}

/// An established channel: where, over what, with which negotiated protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FabricChannel {
    /// The address the channel was established to.
    pub endpoint: String,
    /// Whether the channel is mTLS or the explicit plaintext reference.
    pub transport: TransportKind,
    /// The negotiated ALPN protocol (empty for the plaintext connector).
    pub protocol: String,
}

/// Connector failures. Every variant is meant to reach an operator.
#[derive(Debug, thiserror::Error)]
pub enum FabricTransportError {
    /// The connector refuses the profile (identity/endpoint pairing).
    #[error("profile mismatch: {0}")]
    ProfileMismatch(&'static str),
    /// The transport identity is incomplete or malformed.
    #[error("malformed transport identity")]
    MalformedIdentity,
    /// The connector failed to establish the channel.
    #[error("connector: {0}")]
    Connector(String),
}

/// The TLS connector seam: resolve a [`FabricProfile`] against `endpoint`
/// into an established [`FabricChannel`].
///
/// Implementations are transport wiring (daf-http owns the rustls/mTLS one);
/// the envelope itself is unchanged — send/receive keep signing and opening
/// the daf-crypto canonical bytes.
pub trait FabricConnector: Send + Sync {
    /// Establishes a channel to `endpoint` under `profile`; `Err` on any
    /// refusal so failures never degrade silently into plaintext.
    fn connect(
        &self,
        profile: &FabricProfile,
        endpoint: &str,
    ) -> Result<FabricChannel, FabricTransportError>;
}

/// The explicitly-named non-TLS reference connector. It validates the profile
/// shape (loud), then hands back a channel that reports `Plaintext` — nothing
/// may impersonate mTLS here.
#[derive(Debug, Clone, Copy, Default)]
pub struct PlaintextConnector;

impl FabricConnector for PlaintextConnector {
    fn connect(
        &self,
        profile: &FabricProfile,
        endpoint: &str,
    ) -> Result<FabricChannel, FabricTransportError> {
        profile.validate()?;
        if endpoint.is_empty() {
            return Err(FabricTransportError::ProfileMismatch("empty endpoint"));
        }
        if profile.transport.leaf_der.is_empty() {
            return Err(FabricTransportError::MalformedIdentity);
        }
        // The plaintext connector deliberately ignores the identity bytes: it
        // exists so the seam is testable without TLS and so a staged rollout
        // can name what it is not doing.
        let _ = &profile.transport.leaf_der;
        Ok(FabricChannel {
            endpoint: endpoint.to_string(),
            transport: TransportKind::Plaintext,
            protocol: String::new(),
        })
    }
}
