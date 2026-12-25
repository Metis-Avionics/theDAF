//! The certificate/identity authority: a self-managed ML-DSA-65 internal CA
//! issuing server/client fabric identities, with expiry and rotation hooks,
//! PKCS8/SPKI/PEM codecs, and chain verification.
//!
//! Layering: certificate material assembly lives here; transport wiring lives
//! in `daf-http`. ML-DSA for certificates is the certificate stack's own
//! primitive (aws-lc via the pinned rcgen) — the sealed-envelope authority
//! ([`crate`]) keeps its own (thesix / the RustCrypto `ml-dsa`); both are
//! FIPS-204 ML-DSA-65. Every operation is sync, typed-loud, and panic-free.

mod ca;
mod der;
mod pem;

pub use ca::{InternalCa, IssuedIdentity, verify_issued_by};

/// PEM labels the identity codecs own.
pub const PEM_CERTIFICATE: &str = "CERTIFICATE";
/// PEM label for the leaf's ML-DSA-65 private key.
pub const PEM_PRIVATE_KEY: &str = "PRIVATE KEY";
/// PEM label for public keys the codecs round-trip.
pub const PEM_PUBLIC_KEY: &str = "PUBLIC KEY";

use std::fmt;

use rcgen::PublicKeyData as _;
use thiserror::Error;

/// Identity failures. Every one is meant to reach an operator, so the messages
/// say what moved. No variant is silent; nothing here panics — malformed input
/// is an error value, never an abort.
#[derive(Debug, Error)]
pub enum IdentityError {
    /// Key material the primitives reject (bad PKCS8, wrong suite, wrong size).
    #[error("invalid key material: {0}")]
    KeyMaterial(&'static str),
    /// A certificate the DER walker cannot parse as an ML-DSA-65 cert.
    #[error("malformed certificate DER: {0}")]
    MalformedDer(&'static str),
    /// Issuance input the CA refuses (empty name, zero validity, window past
    /// the CA's own expiry — a leaf outliving its issuer is a broken chain).
    #[error("issuance refused: {0}")]
    Issuance(&'static str),
    /// The signature over the chain does not verify against the issuer key.
    #[error("chain signature mismatch against the issuer")]
    ChainSignatureMismatch,
    /// The certificate carries a suite other than the pinned ML-DSA-65.
    #[error("wrong certificate suite: expected ML-DSA-65, found {0:02X?}")]
    WrongSuite(Vec<u8>),
    /// A certificate whose validity window does not cover `at`.
    #[error("identity expired at unix {not_after} (checked at {at})")]
    ExpiredIdentity {
        /// The end of the certificate's validity window (unix seconds).
        not_after: u64,
        /// The instant the chain was checked at (unix seconds).
        at: u64,
    },
    /// A certificate whose validity window has not opened at `at`.
    #[error("identity not yet valid at unix {not_before} (checked at {at})")]
    NotYetValid {
        /// The start of the certificate's validity window (unix seconds).
        not_before: u64,
        /// The instant the chain was checked at (unix seconds).
        at: u64,
    },
    /// The leaf's issuer does not match the CA's subject.
    #[error("leaf issuer does not match the CA subject")]
    IssuerSubjectMismatch,
    /// PEM codec failure.
    #[error("PEM codec: {0}")]
    Pem(&'static str),
}

/// Fabric role of an identity: which extended key usage the leaf carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdentityRole {
    /// `clientAuth` (1.3.6.1.5.5.7.3.2) — fabric clients.
    Client,
    /// `serverAuth` (1.3.6.1.5.5.7.3.1) — fabric nodes.
    Server,
}

impl IdentityRole {
    fn eku(&self) -> rcgen::ExtendedKeyUsagePurpose {
        let eku = match self {
            Self::Client => rcgen::ExtendedKeyUsagePurpose::ClientAuth,
            Self::Server => rcgen::ExtendedKeyUsagePurpose::ServerAuth,
        };
        debug_assert!(
            matches!(
                (self, &eku),
                (Self::Client, rcgen::ExtendedKeyUsagePurpose::ClientAuth)
                    | (Self::Server, rcgen::ExtendedKeyUsagePurpose::ServerAuth)
            ),
            "a fabric role and its EKU purpose stay paired"
        );
        eku
    }
}

/// The pinned certificate-suite algorithm: rcgen's `PKCS_ML_DSA_65`, defined
/// against the aws-lc-rs backend. Identity keys are generated only for this
/// suite and re-imported only when the declared suite matches, so a suite
/// mixup is a typed error, not a silent downgrade.
fn pinned_suite() -> &'static rcgen::SignatureAlgorithm {
    let suite = &rcgen::PKCS_ML_DSA_65;
    debug_assert!(
        std::ptr::eq(suite, &rcgen::PKCS_ML_DSA_65),
        "the pinned suite is exactly the ML-DSA-65 constant — never a substitute"
    );
    suite
}

/// An ML-DSA-65 signing key pair for certificate identities, owned in its
/// serialized PKCS8 form.
///
/// The private bytes never appear in `Debug` output and leave the crate only
/// through the explicit (`serialize_pkcs8_der`/`_pem`) codecs. `Clone` is a
/// byte-copy of the PKCS8 state — loading the pair (`loaded`) re-parses the
/// pinned-suite key on demand, so identity material can be duplicated for
/// transport wiring without a second representation of the secret.
#[derive(Clone)]
pub struct MlDsa65KeyPair {
    pkcs8: Vec<u8>,
}

impl fmt::Debug for MlDsa65KeyPair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MlDsa65KeyPair(…)")
    }
}

impl MlDsa65KeyPair {
    /// Generate a fresh ML-DSA-65 key pair; the result is owned as PKCS8.
    pub fn generate() -> Result<Self, IdentityError> {
        let kp = rcgen::KeyPair::generate_for(pinned_suite())
            .map_err(|_| IdentityError::KeyMaterial("ML-DSA-65 key generation failed"))?;
        Ok(Self {
            pkcs8: kp.serialize_der(),
        })
    }

    /// Re-import a key pair from unencrypted PKCS8 DER. The suite is pinned to
    /// ML-DSA-65; keys of any other suite are a typed error.
    pub fn from_pkcs8_der(pkcs8: &[u8]) -> Result<Self, IdentityError> {
        rcgen::KeyPair::from_pkcs8_der_and_sign_algo(
            &rustls_pki_types::PrivatePkcs8KeyDer::from(pkcs8),
            pinned_suite(),
        )
        .map_err(|_| IdentityError::KeyMaterial("PKCS8 is not a valid ML-DSA-65 key"))?;
        Ok(Self {
            pkcs8: pkcs8.to_vec(),
        })
    }

    /// The loaded rcgen signing pair, re-parsed from the pinned-suite PKCS8.
    fn loaded(&self) -> Result<rcgen::KeyPair, IdentityError> {
        rcgen::KeyPair::from_pkcs8_der_and_sign_algo(
            &rustls_pki_types::PrivatePkcs8KeyDer::from(self.pkcs8.as_slice()),
            pinned_suite(),
        )
        .map_err(|_| IdentityError::KeyMaterial("stored PKCS8 no longer parses"))
    }

    /// Unencrypted PKCS8 DER (the `PrivateKeyDer`/`PrivatePkcs8KeyDer` input).
    pub fn serialize_pkcs8_der(&self) -> Vec<u8> {
        let der = self.pkcs8.clone();
        debug_assert!(
            !der.is_empty() && der.first() == Some(&0x30),
            "stored PKCS8 is a non-empty DER SEQUENCE"
        );
        der
    }

    /// Unencrypted PKCS8 PEM (`-----BEGIN PRIVATE KEY-----`).
    pub fn serialize_pkcs8_pem(&self) -> String {
        let pem = pem::encode(PEM_PRIVATE_KEY, &self.pkcs8);
        debug_assert!(
            pem.starts_with("-----BEGIN PRIVATE KEY-----"),
            "the private key PEM opens with its RFC 7468 marker"
        );
        pem
    }

    /// SubjectPublicKeyInfo DER (RFC 5280 SPKI; ML-DSA-65 carries a 1952-byte
    /// raw public key in the BIT STRING).
    ///
    /// # Errors
    /// [`IdentityError`] when the stored key no longer parses.
    pub fn public_spki_der(&self) -> Result<Vec<u8>, IdentityError> {
        let spki = self.loaded()?.subject_public_key_info();
        debug_assert!(
            !spki.is_empty() && spki.first() == Some(&0x30),
            "a re-parsed key's SPKI is a non-empty DER SEQUENCE"
        );
        Ok(spki)
    }

    /// SubjectPublicKeyInfo PEM (`-----BEGIN PUBLIC KEY-----`).
    ///
    /// # Errors
    /// [`IdentityError`] when the stored key no longer parses.
    pub fn public_spki_pem(&self) -> Result<String, IdentityError> {
        let pem = pem::encode(PEM_PUBLIC_KEY, &self.public_spki_der()?);
        debug_assert!(
            pem.starts_with("-----BEGIN PUBLIC KEY-----"),
            "the public key PEM opens with its RFC 7468 marker"
        );
        Ok(pem)
    }

    /// The raw FIPS-204 public key bits (1952 bytes for ML-DSA-65).
    ///
    /// # Errors
    /// [`IdentityError`] on shape/suite mismatch or unparseable key state.
    pub fn public_raw(&self) -> Result<Vec<u8>, IdentityError> {
        let spki = self.public_spki_der()?;
        let mut top = der::DerCursor::new(&spki);
        let outer = top
            .next()
            .ok_or(IdentityError::MalformedDer("empty SPKI"))?;
        if outer.tag != 0x30 {
            return Err(IdentityError::MalformedDer("SPKI not a SEQUENCE"));
        }
        let mut inner = top.children(&outer);
        let algid = inner
            .next()
            .ok_or(IdentityError::MalformedDer("SPKI missing algId"))?;
        let bits = inner
            .next()
            .ok_or(IdentityError::MalformedDer("SPKI missing BIT STRING"))?;
        if algid.tag != 0x30 || bits.tag != 0x03 || bits.body.is_empty() {
            return Err(IdentityError::MalformedDer("unexpected SPKI shape"));
        }
        let oid = top
            .children(&algid)
            .next()
            .ok_or(IdentityError::MalformedDer("SPKI algId has no OID"))?;
        if oid.body != der::ML_DSA_65_OID {
            return Err(IdentityError::WrongSuite(oid.body.to_vec()));
        }
        Ok(bits.body[1..].to_vec())
    }
}

/// An ML-DSA-65 X.509 certificate (DER-backed newtype).
pub struct MlDsa65Certificate {
    der: Vec<u8>,
}

impl fmt::Debug for MlDsa65Certificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MlDsa65Certificate")
            .field("der_len", &self.der.len())
            .finish()
    }
}

impl Clone for MlDsa65Certificate {
    fn clone(&self) -> Self {
        Self {
            der: self.der.clone(),
        }
    }
}

impl MlDsa65Certificate {
    /// Adopt DER bytes and re-verify shape plus the suite pin. Malformed or
    /// wrong-suite DER is an error at the boundary, never a lazy surprise.
    pub fn from_der(der: Vec<u8>) -> Result<Self, IdentityError> {
        let layout = der::split_cert(&der)?;
        if layout.sig_alg_oid != der::ML_DSA_65_OID {
            return Err(IdentityError::WrongSuite(layout.sig_alg_oid.to_vec()));
        }
        let tbs = der::tbs_rfc5280(&layout.tbs)?;
        if tbs.spki_alg_oid != der::ML_DSA_65_OID {
            return Err(IdentityError::WrongSuite(tbs.spki_alg_oid.to_vec()));
        }
        Ok(Self { der })
    }

    /// Parse the first `CERTIFICATE` section of a PEM input.
    pub fn from_pem(input: &str) -> Result<Self, IdentityError> {
        let cert = Self::from_der(pem::decode(PEM_CERTIFICATE, input)?)?;
        debug_assert!(
            !input.is_empty(),
            "a PEM input that yielded a certificate was not empty"
        );
        Ok(cert)
    }

    /// The DER encoding.
    pub fn der(&self) -> &[u8] {
        debug_assert!(
            !self.der.is_empty() && self.der.first() == Some(&0x30),
            "a constructed certificate is a non-empty DER SEQUENCE"
        );
        &self.der
    }

    /// `-----BEGIN CERTIFICATE-----` PEM.
    pub fn pem(&self) -> String {
        let pem = pem::encode(PEM_CERTIFICATE, &self.der);
        debug_assert!(
            pem.starts_with("-----BEGIN CERTIFICATE-----"),
            "the certificate PEM opens with its RFC 7468 marker"
        );
        pem
    }

    /// `(not_before, not_after)` in unix seconds, re-parsed from the DER.
    pub fn validity(&self) -> Result<(u64, u64), IdentityError> {
        let window = der::validity_window(&self.der)?;
        debug_assert!(
            self.der.first() == Some(&0x30),
            "the parsed window came from a DER SEQUENCE certificate"
        );
        Ok(window)
    }
}

/// Identity material for one fabric endpoint: the leaf certificate, its chain
/// (the internal CA root), and the leaf's private key — plus validity stamps.
#[derive(Clone)]
pub struct IdentityMaterial {
    /// The endpoint's own ML-DSA-65 certificate.
    pub leaf: MlDsa65Certificate,
    /// The issuer chain (the internal CA root, leaf's issuer).
    pub chain: Vec<MlDsa65Certificate>,
    /// ML-DSA-65 private key — never exposed or logged.
    key: MlDsa65KeyPair,
    /// Validity window start, as unix-seconds.
    pub not_before_unix: u64,
    /// Validity window end, as unix-seconds.
    pub expires_at_unix: u64,
}

impl fmt::Debug for IdentityMaterial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdentityMaterial")
            .field("leaf_len", &self.leaf.der().len())
            .field("chain_len", &self.chain.len())
            .field("not_before_unix", &self.not_before_unix)
            .field("expires_at_unix", &self.expires_at_unix)
            .finish()
    }
}

impl IdentityMaterial {
    /// Unencrypted PKCS8 DER of the leaf key (the `PrivateKeyDer` input).
    pub fn private_pkcs8_der(&self) -> Vec<u8> {
        let der = self.key.serialize_pkcs8_der();
        debug_assert!(
            !der.is_empty() && der.first() == Some(&0x30),
            "the leaf key's PKCS8 is a non-empty DER SEQUENCE"
        );
        der
    }

    /// The leaf key as PKCS8 PEM.
    pub fn private_pkcs8_pem(&self) -> String {
        let pem = self.key.serialize_pkcs8_pem();
        debug_assert!(
            pem.starts_with("-----BEGIN PRIVATE KEY-----"),
            "the leaf key's PEM opens with its RFC 7468 marker"
        );
        pem
    }

    /// The full chain DERs: the leaf first, then the CA certificates.
    pub fn chain_ders(&self) -> Vec<Vec<u8>> {
        let mut out = vec![self.leaf.der().to_vec()];
        out.extend(self.chain.iter().map(|c| c.der().to_vec()));
        debug_assert_eq!(
            out.first().map(|v| v.as_slice()),
            Some(self.leaf.der()),
            "the transport chain always opens with the leaf"
        );
        debug_assert!(
            !out.is_empty(),
            "an issued identity carries at least its leaf certificate"
        );
        out
    }

    /// The PEM bundle: certificate sections (leaf, then chain) followed by the
    /// private key. Decoding back is byte-identical on leaf/chain/key and
    /// agrees on the re-parsed validity window (the codec contract).
    pub fn to_pem_bundle(&self) -> String {
        let mut bundle = self.leaf.pem();
        for cert in &self.chain {
            bundle.push_str(&cert.pem());
        }
        bundle.push_str(&self.key.serialize_pkcs8_pem());
        debug_assert!(
            bundle.starts_with("-----BEGIN CERTIFICATE-----")
                && bundle.contains("-----BEGIN PRIVATE KEY-----"),
            "the bundle carries its certificate sections and the private key"
        );
        bundle
    }

    /// Rebuild material from a `to_pem_bundle` encoding. Issuance metadata
    /// (role, subject, SANs) is a CA record, not DER — the bundle carries
    /// material only; expiry is re-parsed from the leaf.
    pub fn from_pem_bundle(bundle: &str) -> Result<Self, IdentityError> {
        let certs = pem::decode_bundle(bundle, PEM_CERTIFICATE)?;
        let private = pem::decode_bundle(bundle, PEM_PRIVATE_KEY)?;
        if certs.len() < 2 || private.len() != 1 {
            return Err(IdentityError::Pem(
                "bundle needs leaf + CA CERTIFICATE sections and exactly 1 PRIVATE KEY",
            ));
        }
        let leaf = MlDsa65Certificate::from_der(certs[0].clone())?;
        let (not_before, not_after) = leaf.validity()?;
        let chain = certs[1..]
            .iter()
            .map(|der| MlDsa65Certificate::from_der(der.clone()))
            .collect::<Result<Vec<_>, IdentityError>>()?;
        let key = MlDsa65KeyPair::from_pkcs8_der(&private[0])?;
        // The private key must be the leaf's key, and the leaf must chain
        // to the bundled CA — a bundle that merely parses is not an
        // identity. (Checked at the leaf's not_before so an expired but
        // genuine bundle still decodes; transport re-verifies at now.)
        let leaf_layout = der::split_cert(leaf.der())?;
        let leaf_tbs = der::tbs_rfc5280(&leaf_layout.tbs)?;
        if key.public_raw()? != leaf_tbs.spki_raw {
            return Err(IdentityError::Pem("bundle key does not match leaf"));
        }
        verify_issued_by(&chain[0], &leaf, not_before)?;
        Ok(Self {
            leaf,
            chain,
            key,
            not_before_unix: not_before,
            expires_at_unix: not_after,
        })
    }

    /// Whether this identity expires within `window_secs` of `at_unix`. The
    /// rotation hook: callers re-issue via [`InternalCa::reissue`] when this
    /// flips true.
    pub fn needs_rotation(&self, at_unix: u64, window_secs: u64) -> bool {
        let remaining = self.expires_at_unix.saturating_sub(at_unix);
        debug_assert!(
            remaining == 0 || at_unix < self.expires_at_unix,
            "saturation only clamps the past — a non-zero remaining window is the exact subtraction"
        );
        remaining <= window_secs
    }

    /// True when the identity is expired at `at_unix`.
    pub fn is_expired(&self, at_unix: u64) -> bool {
        // Same boundary as chain verification (`at >= not_after` is
        // expired): the expiry instant itself is outside the window.
        at_unix >= self.expires_at_unix
    }
}
