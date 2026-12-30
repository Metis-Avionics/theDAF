//! Licence attestation evidence: the policy engine's side of the
//! bargain.
//!
//! pot-6 in the estate's policy spec is ATTESTATION-ONLY — there is
//! no sound mechanical check for "this deployment is properly
//! licensed", so the policy engine consumes signed attestation
//! evidence instead. [`attest`] produces that evidence: a record
//! that a named deployment presented a token which verified against
//! the licensor's key and evaluated to a running-permitted state at
//! a named instant.
//!
//! The record binds to the claims by hash (never by re-typed
//! claims) and, where the deployment holds its own ML-DSA key, is
//! signed by it — the same ML-DSA-signed-evidence shape the estate
//! uses elsewhere. An attestation is only ever produced for an
//! *allowing* decision: a refused deployment gets no attestation,
//! which is precisely the practical force the licence terms
//! describe — no valid presentation, no evidence.

use daf_crypto::{SigningKeypair, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::enforce::Enforcement;
use crate::token::Claims;
use crate::{ATTESTATION_FORMAT, LicenceError};

/// Domain separator for deployment signatures over attestations.
const ATTEST_DOMAIN: &[u8] = b"daf-licence-attestation/v1\n";

/// Why an attestation could not be produced.
#[derive(Debug)]
pub enum AttestationError {
    /// The enforcement decision refused running; refused deployments
    /// get no attestation.
    LicenceRefused(String),
    /// Producing the record failed (claims hashing or signing).
    Licence(LicenceError),
}

impl std::fmt::Display for AttestationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LicenceRefused(reason) => {
                write!(f, "no attestation for a refused licence: {reason}")
            }
            Self::Licence(e) => write!(f, "attestation failed: {e}"),
        }
    }
}

impl std::error::Error for AttestationError {}

impl From<LicenceError> for AttestationError {
    fn from(e: LicenceError) -> Self {
        Self::Licence(e)
    }
}

/// Evidence that a deployment presented a valid licence. Consumed by
/// the policy engine as pot-6 attestation input; verifiable offline
/// against the licensor fingerprint and (when present) the
/// deployment's signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenceAttestation {
    /// Format identifier; [`ATTESTATION_FORMAT`].
    pub format: String,
    /// The licence that was presented.
    pub licence_id: String,
    /// The licensee named in the verified claims.
    pub licensee: String,
    /// The enforcement state at evaluation (`VALID` or `GRACE` —
    /// never a refusing state; see [`attest`]).
    pub state: String,
    /// The instant the presentation was evaluated (Unix seconds).
    pub evaluated_at_unix: i64,
    /// SHA-256 fingerprint of the licensor key the token verified
    /// against.
    pub licensor_key_fingerprint: String,
    /// SHA-256 (hex) of the canonical claims that were verified.
    pub claims_sha256: String,
    /// The deployment's ML-DSA signature over this record (hex),
    /// when the deployment holds a signing key.
    pub deployment_signature: Option<String>,
    /// Fingerprint of the deployment's verifying key, when signed.
    pub deployment_key_fingerprint: Option<String>,
}

impl LicenceAttestation {
    /// Canonical bytes a deployment signs: domain-separated JSON of
    /// the record without the signature fields.
    ///
    /// # Errors
    /// Returns [`LicenceError::Serialization`] on failure.
    pub fn signing_bytes(&self) -> Result<Vec<u8>, LicenceError> {
        #[derive(Serialize)]
        struct Unsigned<'a> {
            format: &'a str,
            licence_id: &'a str,
            licensee: &'a str,
            state: &'a str,
            evaluated_at_unix: i64,
            licensor_key_fingerprint: &'a str,
            claims_sha256: &'a str,
        }
        let unsigned = Unsigned {
            format: &self.format,
            licence_id: &self.licence_id,
            licensee: &self.licensee,
            state: &self.state,
            evaluated_at_unix: self.evaluated_at_unix,
            licensor_key_fingerprint: &self.licensor_key_fingerprint,
            claims_sha256: &self.claims_sha256,
        };
        let json = serde_json::to_string(&unsigned)
            .map_err(|e| LicenceError::Serialization(e.to_string()))?;
        let mut bytes = Vec::with_capacity(ATTEST_DOMAIN.len() + json.len());
        bytes.extend_from_slice(ATTEST_DOMAIN);
        bytes.extend_from_slice(json.as_bytes());
        Ok(bytes)
    }

    /// Verify the deployment signature, when one is present.
    ///
    /// # Errors
    /// Returns [`LicenceError::BadSignature`] if the signature does
    /// not verify, or a serialization/crypto error.
    pub fn verify_deployment_signature(
        &self,
        deployment_key: &VerifyingKey,
    ) -> Result<(), LicenceError> {
        let Some(signature_hex) = &self.deployment_signature else {
            return Err(LicenceError::Malformed(
                "attestation carries no deployment signature".to_string(),
            ));
        };
        if self.deployment_key_fingerprint.as_deref() != Some(&deployment_key.fingerprint()) {
            return Err(LicenceError::Malformed(
                "attestation names a different deployment key".to_string(),
            ));
        }
        let signature =
            hex::decode(signature_hex).map_err(|e| LicenceError::Malformed(e.to_string()))?;
        deployment_key
            .verify(&self.signing_bytes()?, &signature)
            .map_err(|_| LicenceError::BadSignature)
    }
}

/// Produce attestation evidence for an enforcement decision.
///
/// Only an allowing decision (`Allow` / `AllowWithWarning`) yields
/// an attestation; a refusal is an error here, by design. When
/// `deployment_key` is given, the record is signed with it.
///
/// # Errors
/// Returns [`AttestationError::LicenceRefused`] for a refusing
/// decision, [`AttestationError::Licence`] for hashing/signing
/// failures.
pub fn attest(
    decision: &Enforcement,
    claims: &Claims,
    licensor_key: &VerifyingKey,
    evaluated_at_unix: i64,
    deployment_key: Option<&SigningKeypair>,
) -> Result<LicenceAttestation, AttestationError> {
    let state = match decision {
        Enforcement::Allow { state } | Enforcement::AllowWithWarning { state, .. } => *state,
        Enforcement::Refuse { reason, .. } => {
            return Err(AttestationError::LicenceRefused(reason.clone()));
        }
    };
    let mut record = LicenceAttestation {
        format: ATTESTATION_FORMAT.to_string(),
        licence_id: claims.licence_id.clone(),
        licensee: claims.licensee.clone(),
        state: state.name().to_string(),
        evaluated_at_unix,
        licensor_key_fingerprint: licensor_key.fingerprint(),
        claims_sha256: claims.sha256_hex()?,
        deployment_signature: None,
        deployment_key_fingerprint: None,
    };
    if let Some(key) = deployment_key {
        let signature = key
            .sign(&record.signing_bytes()?)
            .map_err(LicenceError::Crypto)?;
        record.deployment_signature = Some(hex::encode(signature));
        record.deployment_key_fingerprint = Some(
            key.verifying_key()
                .map_err(LicenceError::Crypto)?
                .fingerprint(),
        );
    }
    Ok(record)
}

/// SHA-256 helper kept local so attestation consumers can bind
/// evidence files by the same hash the record carries.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::enforce::{EnforcementPolicy, LicenceGuard};
    use crate::token::issue_token;
    use daf_crypto::{SignatureAlgorithm, SigningKeypair};

    const ISSUED: i64 = 1_767_225_600;
    const EXPIRES: i64 = 1_798_761_600;

    fn setup() -> (SigningKeypair, LicenceGuard) {
        let licensor = SigningKeypair::generate(SignatureAlgorithm::MlDsa65).expect("licensor");
        let claims = Claims {
            licence_id: "lic-test-0001".to_string(),
            licensee: "Example Council".to_string(),
            scope: vec!["directus-rs".to_string()],
            issuer_key_id: "metis-licence-prototype-1".to_string(),
            issued_at_unix: ISSUED,
            expires_at_unix: EXPIRES,
            grace_days: 30,
        };
        let token = issue_token(&licensor, &claims).expect("issue");
        let guard = LicenceGuard::from_token(
            &token,
            &licensor.verifying_key().expect("vk"),
            EnforcementPolicy::default(),
        )
        .expect("guard");
        (licensor, guard)
    }

    #[test]
    fn valid_presentation_produces_signed_attestation() {
        let (licensor, guard) = setup();
        let deployment =
            SigningKeypair::generate(SignatureAlgorithm::MlDsa65).expect("deployment key");
        let now = ISSUED + 1_000;
        let decision = guard.check_at(now);
        let record = attest(
            &decision,
            guard.claims(),
            &licensor.verifying_key().expect("vk"),
            now,
            Some(&deployment),
        )
        .expect("attest");
        assert_eq!(record.state, "VALID");
        record
            .verify_deployment_signature(&deployment.verifying_key().expect("vk"))
            .expect("deployment signature verifies");
    }

    #[test]
    fn refused_presentation_produces_no_attestation() {
        let (licensor, guard) = setup();
        let now = EXPIRES + 31 * 86_400;
        let decision = guard.check_at(now);
        let err = attest(
            &decision,
            guard.claims(),
            &licensor.verifying_key().expect("vk"),
            now,
            None,
        )
        .expect_err("refused licence must not attest");
        assert!(
            matches!(err, AttestationError::LicenceRefused(_)),
            "got {err}"
        );
    }
}
