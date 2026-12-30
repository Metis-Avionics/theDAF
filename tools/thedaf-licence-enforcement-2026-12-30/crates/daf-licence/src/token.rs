//! Licence tokens: readable claims, ML-DSA-65 signed by the licensor.
//!
//! A token is a JSON document. The claims are plain fields an operator
//! can read with any text editor — licensee, scope of use, issue and
//! expiry instants, grace period, and the id of the licensor key that
//! signed it. The signature covers a domain-separated canonical
//! serialization of the claims, so altering any claim (extending the
//! expiry, widening the scope) invalidates the signature.
//!
//! Verification is local and offline: [`verify_token`] needs only the
//! token and the licensor's public verifying key. No network, no
//! licensor server, no clock other than the caller's.

use daf_crypto::{SignatureAlgorithm, SigningKeypair, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{LicenceError, TOKEN_FORMAT};

/// The signature parameter set licence tokens use. ML-DSA-65 is the
/// estate floor (see `daf-crypto`); tokens naming anything else are
/// refused as unsupported rather than negotiated down.
pub const TOKEN_ALGORITHM: SignatureAlgorithm = SignatureAlgorithm::MlDsa65;

/// Domain separator prepended to the signed bytes, so a licence
/// signature can never be replayed as a signature in another
/// `daf-crypto` context (and vice versa).
const SIGNING_DOMAIN: &[u8] = b"daf-licence-token/v1\n";

/// The readable claims inside a licence token. Every field is exactly
/// what the licensee was told in the licence terms: who, what, when,
/// and how much grace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claims {
    /// Unique id of this licence (also the id its issuance-ledger
    /// entry and any attestation carry).
    pub licence_id: String,
    /// Who the licence is issued to (organisation or person, as named
    /// in the licence agreement).
    pub licensee: String,
    /// Scope of use: the product / deployment identifiers this
    /// licence covers (e.g. `["directus-rs"]`). An enforcement point
    /// names the scope it requires; a token that does not list it
    /// does not cover it.
    pub scope: Vec<String>,
    /// Id of the licensor signing key that issued this token. Key
    /// rotation phases old tokens out at renewal: a deployment
    /// trusts named key ids, and a retired id stops being trusted
    /// when the licensor says so in a release.
    pub issuer_key_id: String,
    /// Issue instant (Unix seconds). Also the not-before instant: a
    /// token presented before it is not yet valid.
    pub issued_at_unix: i64,
    /// Expiry instant (Unix seconds). After this, the grace period
    /// runs; after grace, enforcement refuses service start.
    pub expires_at_unix: i64,
    /// Grace period after expiry, in whole days, during which the
    /// service still runs with a loud warning.
    pub grace_days: u32,
}

impl Claims {
    /// Canonical bytes that the licensor signs and the verifier
    /// re-derives. Deterministic: struct field order is fixed by the
    /// type, and every field is an integer, string, or string list.
    ///
    /// # Errors
    /// Returns [`LicenceError::Serialization`] if serialization
    /// fails (a bug, refused rather than signed loosely).
    pub fn signing_bytes(&self) -> Result<Vec<u8>, LicenceError> {
        let json =
            serde_json::to_string(self).map_err(|e| LicenceError::Serialization(e.to_string()))?;
        let mut bytes = Vec::with_capacity(SIGNING_DOMAIN.len() + json.len());
        bytes.extend_from_slice(SIGNING_DOMAIN);
        bytes.extend_from_slice(json.as_bytes());
        Ok(bytes)
    }

    /// SHA-256 of the canonical claims serialization (hex). Evidence
    /// and attestations bind to this hash, never to a re-typed copy
    /// of the claims.
    ///
    /// # Errors
    /// Propagates [`Self::signing_bytes`] failures.
    pub fn sha256_hex(&self) -> Result<String, LicenceError> {
        let bytes = self.signing_bytes()?;
        Ok(hex::encode(Sha256::digest(&bytes)))
    }

    /// Whether this licence's scope lists `required`.
    #[must_use]
    pub fn covers(&self, required: &str) -> bool {
        self.scope.iter().any(|s| s == required)
    }
}

/// A signed licence token: the document the operator holds as a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedToken {
    /// Format identifier; must be [`TOKEN_FORMAT`].
    pub format: String,
    /// Signature algorithm name (`ML-DSA-65`); anything else is
    /// refused as unsupported.
    pub algorithm: String,
    /// The licensor's public key (hex). Carried in the token so the
    /// operator can see whose signature they are trusting; the
    /// verifier still checks it against the key the deployment was
    /// built/configured to trust — a token cannot vouch for its own
    /// key.
    pub licensor_public_key: String,
    /// The claims, in readable form.
    pub claims: Claims,
    /// ML-DSA-65 signature over [`Claims::signing_bytes`] (hex).
    pub signature: String,
}

impl SignedToken {
    /// Serialize the token as the JSON document an operator stores
    /// as their licence file.
    ///
    /// # Errors
    /// Returns [`LicenceError::Serialization`] on failure.
    pub fn to_json(&self) -> Result<String, LicenceError> {
        serde_json::to_string_pretty(self).map_err(|e| LicenceError::Serialization(e.to_string()))
    }

    /// Parse a token document.
    ///
    /// # Errors
    /// Returns [`LicenceError::Malformed`] if the document is not a
    /// well-formed token.
    pub fn from_json(text: &str) -> Result<Self, LicenceError> {
        serde_json::from_str(text).map_err(|e| LicenceError::Malformed(e.to_string()))
    }

    /// Read and parse a token file.
    ///
    /// # Errors
    /// Returns [`LicenceError::Unreadable`] if the file cannot be
    /// read, [`LicenceError::Malformed`] if it does not parse.
    pub fn load(path: &std::path::Path) -> Result<Self, LicenceError> {
        let text = std::fs::read_to_string(path).map_err(|source| LicenceError::Unreadable {
            path: path.display().to_string(),
            source,
        })?;
        Self::from_json(&text)
    }
}

/// Issue a token: sign `claims` with the licensor's keypair.
///
/// Licensor-side only. The signing key never leaves the licensor's
/// custody (see the pack's issuance design for the custody seam);
/// deployments receive the token and the public key, never this
/// function with a real key behind it.
///
/// # Errors
/// Returns [`LicenceError::Crypto`] if the keypair cannot sign or
/// its public key cannot be derived, and
/// [`LicenceError::Unsupported`] if the keypair is not ML-DSA-65.
pub fn issue_token(keypair: &SigningKeypair, claims: &Claims) -> Result<SignedToken, LicenceError> {
    if keypair.algorithm() != TOKEN_ALGORITHM {
        return Err(LicenceError::Unsupported(format!(
            "licence tokens are signed with {}, not {}",
            TOKEN_ALGORITHM.name(),
            keypair.algorithm().name()
        )));
    }
    let signature = keypair.sign(&claims.signing_bytes()?)?;
    Ok(SignedToken {
        format: TOKEN_FORMAT.to_string(),
        algorithm: TOKEN_ALGORITHM.name().to_string(),
        licensor_public_key: hex::encode(keypair.public_key_bytes()?),
        claims: claims.clone(),
        signature: hex::encode(signature),
    })
}

/// Verify a token against the licensor key a deployment trusts.
///
/// Checks, in order: the format identifier, the algorithm, that the
/// token's named licensor key *is* the trusted key (otherwise
/// [`LicenceError::WrongLicensor`]), and the ML-DSA-65 signature over
/// the claims. On success the claims are trustworthy as the
/// licensor's statement; whether they *permit* running is
/// [`crate::enforce`]'s question, not this function's.
///
/// # Errors
/// Returns the [`LicenceError`] variant naming the first failed
/// check. Every failure is a refusal.
pub fn verify_token<'a>(
    token: &'a SignedToken,
    trusted: &VerifyingKey,
) -> Result<&'a Claims, LicenceError> {
    if token.format != TOKEN_FORMAT {
        return Err(LicenceError::Unsupported(format!(
            "format {:?} (this build enforces {TOKEN_FORMAT})",
            token.format
        )));
    }
    if token.algorithm != TOKEN_ALGORITHM.name() || trusted.algorithm() != TOKEN_ALGORITHM {
        return Err(LicenceError::Unsupported(format!(
            "algorithm {:?} (this build enforces {})",
            token.algorithm,
            TOKEN_ALGORITHM.name()
        )));
    }
    let token_key_bytes = hex::decode(&token.licensor_public_key)
        .map_err(|e| LicenceError::Malformed(e.to_string()))?;
    let token_key = VerifyingKey::new(TOKEN_ALGORITHM, token_key_bytes)?;
    if token_key.fingerprint() != trusted.fingerprint() {
        return Err(LicenceError::WrongLicensor {
            token_fingerprint: token_key.fingerprint(),
            trusted_fingerprint: trusted.fingerprint(),
        });
    }
    let signature =
        hex::decode(&token.signature).map_err(|e| LicenceError::Malformed(e.to_string()))?;
    trusted
        .verify(&token.claims.signing_bytes()?, &signature)
        .map_err(|_| LicenceError::BadSignature)?;
    Ok(&token.claims)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keypair() -> SigningKeypair {
        SigningKeypair::generate(TOKEN_ALGORITHM).expect("generate")
    }

    fn claims() -> Claims {
        Claims {
            licence_id: "lic-test-0001".to_string(),
            licensee: "Example Council".to_string(),
            scope: vec!["directus-rs".to_string()],
            issuer_key_id: "metis-licence-prototype-1".to_string(),
            issued_at_unix: 1_767_225_600,  // 2026-01-01T00:00:00Z
            expires_at_unix: 1_798_761_600, // 2027-01-01T00:00:00Z
            grace_days: 30,
        }
    }

    #[test]
    fn issued_token_verifies_against_issuer_key() {
        let kp = keypair();
        let token = issue_token(&kp, &claims()).expect("issue");
        let verified = verify_token(&token, &kp.verifying_key().expect("vk")).expect("verify");
        assert_eq!(verified, &claims());
    }

    #[test]
    fn token_json_round_trips_and_still_verifies() {
        let kp = keypair();
        let token = issue_token(&kp, &claims()).expect("issue");
        let parsed = SignedToken::from_json(&token.to_json().expect("json")).expect("parse");
        assert_eq!(parsed, token);
        verify_token(&parsed, &kp.verifying_key().expect("vk")).expect("verify");
    }

    #[test]
    fn tampered_expiry_breaks_the_signature() {
        let kp = keypair();
        let mut token = issue_token(&kp, &claims()).expect("issue");
        token.claims.expires_at_unix += 86_400 * 365;
        let err = verify_token(&token, &kp.verifying_key().expect("vk"))
            .expect_err("tampered token must refuse");
        assert!(matches!(err, LicenceError::BadSignature), "got {err}");
    }

    #[test]
    fn token_from_another_licensor_is_wrong_licensor() {
        let issuer = keypair();
        let other = keypair();
        let token = issue_token(&issuer, &claims()).expect("issue");
        let err = verify_token(&token, &other.verifying_key().expect("vk"))
            .expect_err("foreign token must refuse");
        assert!(
            matches!(err, LicenceError::WrongLicensor { .. }),
            "got {err}"
        );
    }

    #[test]
    fn wrong_format_is_unsupported() {
        let kp = keypair();
        let mut token = issue_token(&kp, &claims()).expect("issue");
        token.format = "daf-licence-token/v99".to_string();
        let err = verify_token(&token, &kp.verifying_key().expect("vk"))
            .expect_err("unknown format must refuse");
        assert!(matches!(err, LicenceError::Unsupported(_)), "got {err}");
    }
}
