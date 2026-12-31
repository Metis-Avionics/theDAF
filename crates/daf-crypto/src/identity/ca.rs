//! The self-managed internal CA: ML-DSA-65 root, leaf issuance with expiry
//! windows, rotation hooks, and chain verification. Sync, typed, no panic.

use std::fmt;
use std::ops::Deref;

use time::OffsetDateTime;

use super::{
    IdentityError, IdentityMaterial, IdentityRole, MlDsa65Certificate, MlDsa65KeyPair, der,
};

/// The self-managed ML-DSA-65 CA: one root self-signed with its own key (an
/// unconstrained CA basic constraint), issuing leaf identities for the fabric.
///
/// No secret material appears in `Debug`; the root key is only reachable via
/// the serialized codecs of [`IdentityMaterial`].
pub struct InternalCa {
    root: MlDsa65Certificate,
    root_key: MlDsa65KeyPair,
    root_not_before_unix: u64,
    root_not_after_unix: u64,
    pub(crate) issuer: rcgen::CertifiedIssuer<'static, rcgen::KeyPair>,
}

/// Common name the fabric uses for the root by default.
const DEFAULT_CA_CN: &str = "Metis Internal Fabric CA";

/// Where issuance metadata (who/what/when beyond the DER) lives: the CA is the
/// record keeper; the wire bundle carries material only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub role: IdentityRole,
    pub common_name: String,
    pub san_names: Vec<String>,
}

/// An issuance result: the record (metadata) plus the material (certs + key).
#[derive(Debug)]
pub struct IssuedIdentity {
    /// The CA's metadata record for this issuance.
    pub record: Record,
    /// The issued certificate material.
    pub material: IdentityMaterial,
}

impl Deref for IssuedIdentity {
    type Target = IdentityMaterial;

    fn deref(&self) -> &Self::Target {
        debug_assert!(
            !self.material.chain.is_empty(),
            "an issued identity always carries its CA root in the chain"
        );
        &self.material
    }
}

impl InternalCa {
    /// Generate the root: fresh ML-DSA-65 key, self-signed CA certificate with
    /// a `valid_secs` lifetime starting now.
    pub fn generate(valid_secs: u64) -> Result<Self, IdentityError> {
        let ca = Self::generate_with_common_name(DEFAULT_CA_CN, valid_secs)?;
        debug_assert!(
            ca.root_not_before_unix <= ca.root_not_after_unix,
            "the root's validity window is ordered"
        );
        Ok(ca)
    }

    /// Generate a named root. Fabric-scoped CA names keep the issuer/subject
    /// match (and its typed [`IdentityError::IssuerSubjectMismatch`]) decisive
    /// between differently-named fabrics.
    pub fn generate_with_common_name(
        common_name: impl Into<String>,
        valid_secs: u64,
    ) -> Result<Self, IdentityError> {
        let cn: String = common_name.into();
        if cn.is_empty() {
            return Err(IdentityError::Issuance("empty common name"));
        }
        if valid_secs == 0 {
            return Err(IdentityError::Issuance("zero validity window"));
        }
        let now = u64::try_from(OffsetDateTime::now_utc().unix_timestamp())
            .map_err(|_| IdentityError::Issuance("system clock before epoch"))?;
        let not_after = now
            .checked_add(valid_secs)
            .ok_or(IdentityError::Issuance("validity window overflow"))?;
        let params = root_params(&cn, now, not_after)?;
        let key = MlDsa65KeyPair::generate()?;
        // The root key reloads from its own serialization so the CA owns codec
        // round-tripped bytes rather than pre-serialization state.
        let root_key_pkcs8 = key.serialize_pkcs8_der();
        let certified = rcgen::CertifiedIssuer::self_signed(params, key.loaded()?)
            .map_err(|_| IdentityError::Issuance("root self-sign failed"))?;
        let root = MlDsa65Certificate::from_der(certified.der().to_vec())?;
        let (not_before, not_after) = root.validity()?;
        let root_key = MlDsa65KeyPair::from_pkcs8_der(&root_key_pkcs8)?;
        Ok(Self {
            root,
            root_key,
            root_not_before_unix: not_before,
            root_not_after_unix: not_after,
            issuer: certified,
        })
    }

    /// Issue a leaf identity for `role` with the requested validity window.
    ///
    /// Loud refusals: empty subject, zero validity, or a leaf window that
    /// would outlive the root (a leaf never outlives its issuer; rotate the CA
    /// first, per the contract).
    pub fn issue(
        &self,
        role: IdentityRole,
        common_name: impl Into<String>,
        san_names: &[String],
        valid_secs: u64,
    ) -> Result<IssuedIdentity, IdentityError> {
        let cn = common_name.into();
        if cn.is_empty() {
            return Err(IdentityError::Issuance("empty common name"));
        }
        if valid_secs == 0 {
            return Err(IdentityError::Issuance("zero validity window"));
        }
        let not_before = u64::try_from(OffsetDateTime::now_utc().unix_timestamp())
            .map_err(|_| IdentityError::Issuance("system clock before epoch"))?;
        let not_after = not_before
            .checked_add(valid_secs)
            .ok_or(IdentityError::Issuance("validity window overflow"))?;
        if not_after > self.root_not_after_unix {
            return Err(IdentityError::Issuance(
                "leaf window exceeds the CA's own validity — rotate the CA first",
            ));
        }
        let params = leaf_params(&cn, san_names, not_before, not_after, role)?;
        // rcgen stamps its own serial (SHA-256 of the public key); a fresh key
        // is a fresh serial, so reissues are distinguishable on the wire.
        let key = MlDsa65KeyPair::generate()?;
        let leaf = params
            .signed_by(&key.loaded()?, &self.issuer)
            .map_err(|_| IdentityError::Issuance("leaf signing failed"))?;
        self.material(role, cn, san_names.to_vec(), leaf, key)
    }

    /// Rotation hook: re-issue `prior` with the same record (role, subject,
    /// SANs), a fresh key, and a fresh window starting now. The prior material
    /// stays valid until its own expiry — the standard overlap rotation.
    pub fn reissue(
        &self,
        prior: &IssuedIdentity,
        valid_secs: u64,
    ) -> Result<IssuedIdentity, IdentityError> {
        let issued = self.issue(
            prior.record.role,
            prior.record.common_name.clone(),
            &prior.record.san_names,
            valid_secs,
        )?;
        assert_eq!(
            issued.record.common_name, prior.record.common_name,
            "a reissue preserves the record's subject"
        );
        assert_eq!(
            issued.record.role, prior.record.role,
            "a reissue preserves the record's role"
        );
        Ok(issued)
    }

    /// Assemble the [`IdentityMaterial`] for an issued leaf.
    fn material(
        &self,
        role: IdentityRole,
        common_name: String,
        san_names: Vec<String>,
        leaf: rcgen::Certificate,
        key: MlDsa65KeyPair,
    ) -> Result<IssuedIdentity, IdentityError> {
        let leaf_cert = MlDsa65Certificate::from_der(leaf.der().to_vec())?;
        let (not_before, not_after) = leaf_cert.validity()?;
        debug_assert!(
            not_before <= not_after,
            "an issued leaf's validity window is ordered"
        );
        debug_assert!(
            !self.root.der().is_empty(),
            "the issuing CA's root certificate carries its DER"
        );
        Ok(IssuedIdentity {
            record: Record {
                role,
                common_name,
                san_names,
            },
            material: IdentityMaterial {
                chain: vec![self.root.clone()],
                key,
                not_before_unix: not_before,
                expires_at_unix: not_after,
                leaf: leaf_cert,
            },
        })
    }

    /// The root certificate (the fabric trust anchor).
    pub fn root_certificate(&self) -> &MlDsa65Certificate {
        debug_assert!(
            self.root.der().first() == Some(&0x30),
            "the root trust anchor is a DER SEQUENCE"
        );
        &self.root
    }

    /// The root's PEM (for out-of-process trust distribution).
    pub fn root_pem(&self) -> String {
        let pem = self.root.pem();
        debug_assert!(
            pem.starts_with("-----BEGIN CERTIFICATE-----"),
            "the root PEM opens with its RFC 7468 marker"
        );
        pem
    }

    /// The root key's PKCS8 DER — a secret action: distributing the root key
    /// to peer CA hosts is an explicit operator decision, so there is no
    /// implicit accessor. The material never appears in `Debug`.
    pub fn root_key_pkcs8_der(&self) -> Vec<u8> {
        let der = self.root_key.serialize_pkcs8_der();
        debug_assert!(
            !der.is_empty() && der.first() == Some(&0x30),
            "the root key's PKCS8 is a non-empty DER SEQUENCE"
        );
        der
    }

    /// The root key's PKCS8 PEM.
    pub fn root_key_pkcs8_pem(&self) -> String {
        let pem = self.root_key.serialize_pkcs8_pem();
        debug_assert!(
            pem.starts_with("-----BEGIN PRIVATE KEY-----"),
            "the root key's PEM opens with its RFC 7468 marker"
        );
        pem
    }

    /// `(not_before, not_after)` of the root.
    pub fn root_validity(&self) -> (u64, u64) {
        debug_assert!(
            self.root_not_before_unix <= self.root_not_after_unix,
            "the root's validity window stays ordered"
        );
        (self.root_not_before_unix, self.root_not_after_unix)
    }
}

/// Params for the self-signed root.
fn root_params(
    cn: &str,
    not_before: u64,
    not_after: u64,
) -> Result<rcgen::CertificateParams, IdentityError> {
    debug_assert!(!cn.is_empty(), "the root's common name is non-empty");
    debug_assert!(
        not_before <= not_after,
        "the root's params window is ordered"
    );
    let mut params = rcgen::CertificateParams::default();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, cn);
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    params.key_usages = vec![
        rcgen::KeyUsagePurpose::DigitalSignature,
        rcgen::KeyUsagePurpose::KeyCertSign,
        rcgen::KeyUsagePurpose::CrlSign,
    ];
    params.not_before = unix_to_time(not_before)?;
    params.not_after = unix_to_time(not_after)?;
    Ok(params)
}

/// Params for a leaf: subject, SANs, key usage, EKU by role, window.
fn leaf_params(
    cn: &str,
    san_names: &[String],
    not_before: u64,
    not_after: u64,
    role: IdentityRole,
) -> Result<rcgen::CertificateParams, IdentityError> {
    // `CertificateParams::new` maps SAN strings: IP when parseable, otherwise
    // DNS (IA5String-validated); an invalid SAN is a typed refusal.
    let mut params = rcgen::CertificateParams::new(san_names.to_vec())
        .map_err(|_| IdentityError::Issuance("invalid DNS SAN name"))?;
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, cn);
    params.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![role.eku()];
    params.not_before = unix_to_time(not_before)?;
    params.not_after = unix_to_time(not_after)?;
    Ok(params)
}

fn unix_to_time(unix: u64) -> Result<OffsetDateTime, IdentityError> {
    let secs = i64::try_from(unix)
        .map_err(|_| IdentityError::Issuance("validity stamp out of range for i64 unix seconds"))?;
    OffsetDateTime::from_unix_timestamp(secs)
        .map_err(|_| IdentityError::Issuance("validity stamp out of range"))
}

/// Verify a leaf against its CA at `at_unix` — the full daf-crypto chain
/// check, in order of loudness:
///
/// 1. both parse as ML-DSA-65 certificates (shape + suite pin),
/// 2. the leaf's issuer name equals the CA's subject name,
/// 3. both validity windows cover `at_unix`,
/// 4. the CA's raw public key verifies the leaf's signature over the **full
///    TBS element** (tag+length+body — the message contract the TLS suite
///    pins), using the certificate stack's ML-DSA-65 verifier.
pub fn verify_issued_by(
    ca: &MlDsa65Certificate,
    leaf: &MlDsa65Certificate,
    at_unix: u64,
) -> Result<(), IdentityError> {
    let ca_layout = der::split_cert(ca.der())?;
    let ca_tbs = der::tbs_rfc5280(&ca_layout.tbs)?;
    let leaf_layout = der::split_cert(leaf.der())?;
    let leaf_tbs = der::tbs_rfc5280(&leaf_layout.tbs)?;

    if leaf_layout.sig_alg_oid != der::ML_DSA_65_OID {
        return Err(IdentityError::WrongSuite(leaf_layout.sig_alg_oid.to_vec()));
    }
    if ca_layout.sig_alg_oid != der::ML_DSA_65_OID {
        return Err(IdentityError::WrongSuite(ca_layout.sig_alg_oid.to_vec()));
    }
    if leaf_tbs.issuer_encoded != ca_tbs.subject_encoded {
        return Err(IdentityError::IssuerSubjectMismatch);
    }
    // The issuer must actually be a CA: basicConstraints cA=TRUE and
    // keyUsage keyCertSign. Without this, any leaf keypair could sign a
    // forged leaf and present itself as the issuing authority.
    if ca_tbs.is_ca != Some(true) || ca_tbs.key_cert_sign != Some(true) {
        return Err(IdentityError::ChainSignatureMismatch);
    }
    // A leaf claiming CA status is not a fabric leaf.
    if leaf_tbs.is_ca == Some(true) {
        return Err(IdentityError::ChainSignatureMismatch);
    }

    let (ca_start, ca_end) = ca_tbs.validity;
    let (leaf_start, leaf_end) = leaf_tbs.validity;
    check_window(ca_start, ca_end, at_unix)?;
    check_window(leaf_start, leaf_end, at_unix)?;

    let key_alg_err = |oid: &[u8]| IdentityError::WrongSuite(oid.to_vec());
    if leaf_tbs.spki_alg_oid != der::ML_DSA_65_OID {
        return Err(key_alg_err(leaf_tbs.spki_alg_oid));
    }
    if ca_tbs.spki_alg_oid != der::ML_DSA_65_OID {
        return Err(key_alg_err(ca_tbs.spki_alg_oid));
    }

    use aws_lc_rs::signature::{ML_DSA_65, UnparsedPublicKey};
    UnparsedPublicKey::new(&ML_DSA_65, ca_tbs.spki_raw.to_vec())
        .verify(leaf_layout.tbs.encoded, leaf_layout.signature)
        .map_err(|_| IdentityError::ChainSignatureMismatch)?;
    Ok(())
}

fn check_window(start: u64, end: u64, at: u64) -> Result<(), IdentityError> {
    if at < start {
        return Err(IdentityError::NotYetValid {
            not_before: start,
            at,
        });
    }
    if at >= end {
        return Err(IdentityError::ExpiredIdentity { not_after: end, at });
    }
    Ok(())
}

impl fmt::Debug for InternalCa {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InternalCa")
            .field("root_len", &self.root.der().len())
            .field(
                "root_validity",
                &(self.root_not_before_unix, self.root_not_after_unix),
            )
            .finish()
    }
}
