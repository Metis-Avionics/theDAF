//! Self-provisioned dev certificate material — the recorded future recipe:
//! a dev cert-generating step that boots the edge exactly as an operator
//! would, from fresh keys, per throwaway boot. Two recipes:
//!
//!   * **edge slot**: classical ECDSA P-256 self-signed with an IP SAN —
//!     browser stacks cannot validate ML-DSA certificates, so the edge's own
//!     model pins the public cert slot classical (the hybrid PQ property is
//!     carried by the key exchange, not the leaf; verified at
//!     [`BootMaterial::fabric`]-handshake level by the crate battery).
//!   * **fabric identities**: ML-DSA-65 server + client identities issued by
//!     a fresh daf-crypto internal CA — the client-cert recipe the façade
//!     records; the fabric door requires client certs by construction.
//!
//! Material is owned in-memory and (for the scanner lanes) written to the
//! boot persist dir by [`crate::boot`]; private keys never leave PKCS8 DER
//! scope in `Debug` output.

use std::fmt;

use daf_crypto::{IdentityMaterial, IdentityRole, InternalCa};
use rustls_pki_types::{CertificateDer, PrivateKeyDer};

/// The common name of the dev fabric CA self-provisioned per boot.
pub const DEV_FABRIC_CA_CN: &str = "daf-httptest dev fabric CA";
/// The fabric door's server identity subject (SANs include the loopback IP).
pub const DEV_FABRIC_SERVER_CN: &str = "fabric-node-daf-httptest";
/// The fabric door's client identity subject — the scanner recipe's client.
pub const DEV_FABRIC_CLIENT_CN: &str = "fabric-scanner-daf-httptest";
/// Validity windows (seconds): long enough to outlive a scan, short enough
/// that every boot is provably its own throwaway material.
pub const DEV_CA_VALIDITY_SECS: u64 = 86_400;
/// Leaf validity: one hour — narrower than the CA, per the leaf-never-outlives
/// its-issuer rule the CA enforces.
pub const DEV_LEAF_VALIDITY_SECS: u64 = 3_600;

/// The edge slot's material: classical ECDSA cert chain + PKCS8 private key.
/// `Clone` is a byte-copy via the key codec's `clone_key` (the zeroing-safe
/// path), never a naive fieldwise derive.
pub struct EdgeMaterial {
    cert_chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
    cert_pem: String,
    key_pem: String,
}

impl Clone for EdgeMaterial {
    fn clone(&self) -> Self {
        Self {
            cert_chain: self.cert_chain.clone(),
            key: self.key.clone_key(),
            cert_pem: self.cert_pem.clone(),
            key_pem: self.key_pem.clone(),
        }
    }
}

impl EdgeMaterial {
    /// Generate a fresh classical P-256 self-signed edge cert for the
    /// loopback SAN. The slot is ECDSA-only by daf-http's contract; a slot
    /// check happens again inside the edge profile (the typed refusal path is
    /// exercised even though the generator can only produce ECDSA keys).
    ///
    /// # Errors
    /// [`crate::HttptestError`] when key generation or self-signing fails.
    pub fn generate_loopback() -> Result<Self, crate::HttptestError> {
        let key = rcgen::KeyPair::generate()
            .map_err(|_| crate::HttptestError::Tls("edge ECDSA keygen failed".to_string()))?;
        let params = rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()])
            .map_err(|_| crate::HttptestError::Tls("edge cert params".to_string()))?;
        let cert = params
            .self_signed(&key)
            .map_err(|_| crate::HttptestError::Tls("edge self-sign failed".to_string()))?;
        let key_pem = key.serialize_pem();
        debug_assert!(key_pem.starts_with("-----BEGIN"), "pem key shape");
        Ok(Self {
            cert_chain: vec![cert.der().clone()],
            key: PrivateKeyDer::Pkcs8(key.serialize_der().into()),
            cert_pem: cert.pem(),
            key_pem,
        })
    }

    /// The DER chain for [`daf_http::tls::EdgeTlsProfile::from_parts`].
    #[must_use]
    pub fn cert_chain(&self) -> Vec<CertificateDer<'static>> {
        debug_assert!(!self.cert_chain.is_empty(), "the edge slot keeps a chain");
        self.cert_chain.clone()
    }

    /// The PKCS8 private key for the edge profile.
    #[must_use]
    pub fn key(&self) -> PrivateKeyDer<'static> {
        debug_assert!(self.key_pem.starts_with("-----BEGIN"), "PEM shape");
        self.key.clone_key()
    }

    /// The edge cert PEM (persisted for the scanner lanes' trust config).
    #[must_use]
    pub fn cert_pem(&self) -> String {
        debug_assert!(self.cert_pem.starts_with("-----BEGIN"), "PEM shape");
        self.cert_pem.clone()
    }

    /// The edge PKCS8 key PEM (persisted; dev-only throwaway material).
    #[must_use]
    pub fn key_pem(&self) -> String {
        debug_assert!(self.key_pem.starts_with("-----BEGIN"), "PEM shape");
        self.key_pem.clone()
    }

    /// The SHA-256 fingerprint (lowercase hex) of the leaf DER — the value
    /// asserted by the boot state and by the CI setup job.
    ///
    /// # Errors
    /// [`crate::HttptestError`] is never returned here; the hash is total.
    #[must_use]
    pub fn leaf_fingerprint_hex(&self) -> String {
        use sha2::{Digest, Sha256};
        debug_assert!(!self.cert_chain.is_empty(), "the leaf rides the chain");
        let mut hasher = Sha256::new();
        hasher.update(self.cert_chain[0].as_ref());
        let digest = hasher.finalize();
        let fingerprint = hex_fingerprint(&digest);
        debug_assert!(fingerprint.len() == 64, "the fingerprint width is stable");
        fingerprint
    }
}

impl fmt::Debug for EdgeMaterial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EdgeMaterial")
            .field("leaf_len", &self.cert_chain[0].as_ref().len())
            .finish()
    }
}

/// The fabric recipe: a fresh internal CA plus its issued server and client
/// ML-DSA-65 identities — exactly the shape daf-crypto's own tests record.
/// The CA is a single-owned authority per boot (not `Clone` upstream; the
/// issued identities themselves are).
pub struct FabricMaterial {
    ca: InternalCa,
    server: IdentityMaterial,
    client: IdentityMaterial,
}

impl FabricMaterial {
    /// Provision the full dev fabric: root CA, server identity (SANs carry
    /// the subject + the loopback IP so the real-socket path validates), and
    /// a client identity.
    ///
    /// # Errors
    /// [`crate::HttptestError`] when the CA refuses a shape (typed, loud).
    pub fn generate() -> Result<Self, crate::HttptestError> {
        let ca = InternalCa::generate_with_common_name(DEV_FABRIC_CA_CN, DEV_CA_VALIDITY_SECS)?;
        let server_sans = vec![DEV_FABRIC_SERVER_CN.to_string(), "127.0.0.1".to_string()];
        let server = ca
            .issue(
                IdentityRole::Server,
                DEV_FABRIC_SERVER_CN,
                &server_sans,
                DEV_LEAF_VALIDITY_SECS,
            )
            .map_err(crate::HttptestError::from)?
            .material;
        let client_sans = vec![DEV_FABRIC_CLIENT_CN.to_string()];
        let client = ca
            .issue(
                IdentityRole::Client,
                DEV_FABRIC_CLIENT_CN,
                &client_sans,
                DEV_LEAF_VALIDITY_SECS,
            )
            .map_err(crate::HttptestError::from)?
            .material;
        debug_assert!(!server.leaf.der().is_empty(), "server leaf present");
        Ok(Self { ca, server, client })
    }

    /// The CA root (trust anchor of the fabric door).
    #[must_use]
    pub const fn ca(&self) -> &InternalCa {
        &self.ca
    }

    /// The server identity the fabric door presents.
    #[must_use]
    pub const fn server(&self) -> &IdentityMaterial {
        &self.server
    }

    /// The client identity a connector carries (the recipe's client cert).
    #[must_use]
    pub const fn client(&self) -> &IdentityMaterial {
        &self.client
    }
}

impl fmt::Debug for FabricMaterial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FabricMaterial")
            .field("client_subject", &DEV_FABRIC_CLIENT_CN)
            .finish()
    }
}

/// The complete per-boot material set (moved into the boot; not cloned —
/// the CA is a single-owned authority per the recipe).
pub struct BootMaterial {
    edge: EdgeMaterial,
    fabric: FabricMaterial,
}

impl BootMaterial {
    /// Provision everything for one throwaway boot.
    ///
    /// # Errors
    /// [`crate::HttptestError`].
    pub fn generate() -> Result<Self, crate::HttptestError> {
        let edge = EdgeMaterial::generate_loopback()?;
        let fabric = FabricMaterial::generate()?;
        debug_assert!(!edge.leaf_fingerprint_hex().is_empty(), "edge fingerprint");
        Ok(Self { edge, fabric })
    }

    /// The edge slot material.
    #[must_use]
    pub const fn edge(&self) -> &EdgeMaterial {
        &self.edge
    }

    /// The fabric recipe material.
    #[must_use]
    pub const fn fabric(&self) -> &FabricMaterial {
        &self.fabric
    }
}

fn hex_fingerprint(digest: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    debug_assert!(digest.len() == 32, "the callers hash SHA-256 digests");
    let mut out = String::new();
    for byte in digest {
        out.push(char::from(HEX[usize::from(*byte >> 4)]));
        out.push(char::from(HEX[usize::from(*byte & 0x0F)]));
    }
    // The hex encoding doubles the byte count; a shorter string means the
    // digest input was not a SHA-256 output (an invariant the callers own).
    debug_assert!(out.len() == 64, "hex fingerprint width");
    out
}
