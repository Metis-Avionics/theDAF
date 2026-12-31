//! `daf-licence-issuer`: the licensor side of `daf-licence`.
//!
//! Metis Avionics issues a licence by signing a token with its
//! ML-DSA-65 licensor key ([`Issuer`]). Every issuance — manual or
//! payment-triggered — is recorded in an append-only, hash-chained
//! issuance ledger ([`IssuanceLedger`]), the same pattern as the
//! estate's maintenance ledger: each entry binds to the previous
//! entry's hash, so a ledger with a missing or edited entry does not
//! verify, and the ledger is re-verified every time it is opened.
//!
//! Payment-triggered issuance lives in [`payment`]: a verified
//! Stripe webhook event (or, by design, an x402 payment) names a
//! payment id; the payment id is the idempotency key, so a replayed
//! webhook returns the originally issued licence instead of issuing
//! a second one.
//!
//! Custody, stated plainly: this prototype loads the signing key
//! from a PKCS#8 file the operator points it at, and every key it
//! generates is labelled a prototype key. The estate's production
//! custody seam (OS keyring / HSM, as used for the policy signers)
//! is where a production licensor key belongs, and putting it there
//! is a human-gated step this prototype does not perform.

#![forbid(unsafe_code)]
#![deny(warnings)]

pub mod ledger;
pub mod payment;

use daf_crypto::{SignatureAlgorithm, SigningKeypair, VerifyingKey};
use daf_licence::{Claims, SignedToken, issue_token};
use serde::{Deserialize, Serialize};

pub use ledger::{IssuanceLedger, IssuanceRecord};
pub use payment::{
    PaymentError, PaymentService, WebhookOutcome, process_stripe_webhook, verify_stripe_signature,
};

/// Why issuance failed. Every variant is loud: a failed issuance is
/// an operational event (a buyer may have paid), never a silent
/// no-op.
#[derive(Debug, thiserror::Error)]
pub enum IssuerError {
    /// The licensor key could not be generated, loaded, or used.
    #[error("licensor key error: {0}")]
    Key(String),
    /// Token issuance failed in `daf-licence`.
    #[error("token issuance failed: {0}")]
    Licence(#[from] daf_licence::LicenceError),
    /// The issuance ledger refused or failed.
    #[error("issuance ledger error: {0}")]
    Ledger(#[from] ledger::LedgerError),
    /// Writing an issued token to the token store failed.
    #[error("token store error ({path}): {source}")]
    TokenStore {
        /// The path that was attempted.
        path: String,
        /// The underlying I/O error.
        source: std::io::Error,
    },
    /// The request itself is not issuable (e.g. non-positive term).
    #[error("issuance request is invalid: {0}")]
    BadRequest(String),
}

/// A request to issue one licence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueRequest {
    /// Who the licence is issued to.
    pub licensee: String,
    /// Scope of use (product / deployment identifiers).
    pub scope: Vec<String>,
    /// Term length in whole days from the issue instant.
    pub term_days: i64,
    /// Grace period after expiry, in whole days.
    pub grace_days: u32,
    /// The payment this issuance is bound to, if any. When present
    /// it is the idempotency key: a second request with the same
    /// payment id returns the first issuance.
    pub payment_id: Option<String>,
    /// The rail the request arrived on: `manual`, `stripe`, `x402`.
    pub channel: String,
    /// Buyer contact the token is delivered to (recorded for the
    /// delivery step; delivery itself is the caller's channel —
    /// email/download in production, the outbox directory in this
    /// prototype).
    pub buyer_email: Option<String>,
}

/// The result of an issuance: the signed token plus its ledger
/// record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedLicence {
    /// The signed token to deliver to the buyer.
    pub token: SignedToken,
    /// The issuance-ledger entry recording this issuance.
    pub record: IssuanceRecord,
}

/// The licensor: an ML-DSA-65 signing keypair under a key id.
///
/// The key id is what tokens carry as `issuer_key_id`; rotating the
/// licensor key means issuing under a new key id and retiring the
/// old one (see the pack README's key-compromise playbook).
pub struct Issuer {
    keypair: SigningKeypair,
    key_id: String,
}

impl Issuer {
    /// Generate a fresh licensor keypair under `key_id`.
    ///
    /// PROTOTYPE KEY: anything generated here is for prototype and
    /// test use. A production licensor key is generated and held
    /// through the custody seam (OS keyring / HSM), not a file this
    /// tool writes.
    ///
    /// # Errors
    /// Returns [`IssuerError::Key`] if generation fails.
    pub fn generate(key_id: impl Into<String>) -> Result<Self, IssuerError> {
        let keypair = SigningKeypair::generate(SignatureAlgorithm::MlDsa65)
            .map_err(|e| IssuerError::Key(e.to_string()))?;
        Ok(Self {
            keypair,
            key_id: key_id.into(),
        })
    }

    /// Load a licensor keypair from PKCS#8 v1 bytes (as produced by
    /// [`SigningKeypair::to_pkcs8_v1`]).
    ///
    /// # Errors
    /// Returns [`IssuerError::Key`] for malformed bytes or the wrong
    /// parameter set.
    pub fn from_pkcs8_v1(key_id: impl Into<String>, bytes: &[u8]) -> Result<Self, IssuerError> {
        let keypair = SigningKeypair::from_pkcs8_v1(SignatureAlgorithm::MlDsa65, bytes)
            .map_err(|e| IssuerError::Key(e.to_string()))?;
        Ok(Self {
            keypair,
            key_id: key_id.into(),
        })
    }

    /// Serialize the signing key as PKCS#8 v1 bytes, for storage in
    /// the custody seam. Handle as a secret; never log.
    ///
    /// # Errors
    /// Returns [`IssuerError::Key`] if serialization fails.
    pub fn to_pkcs8_v1(&self) -> Result<Vec<u8>, IssuerError> {
        self.keypair
            .to_pkcs8_v1()
            .map_err(|e| IssuerError::Key(e.to_string()))
    }

    /// The key id tokens issued by this issuer carry.
    #[must_use]
    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    /// The public verifying key deployments trust.
    ///
    /// # Errors
    /// Returns [`IssuerError::Key`] if the key cannot be derived.
    pub fn verifying_key(&self) -> Result<VerifyingKey, IssuerError> {
        self.keypair
            .verifying_key()
            .map_err(|e| IssuerError::Key(e.to_string()))
    }

    /// A licence id for a new issuance: derived from the request,
    /// the issue instant, and fresh randomness, so two issuances for
    /// the same buyer never collide.
    fn new_licence_id(&self, now_unix: i64) -> Result<String, IssuerError> {
        let random = daf_crypto::random_vec(12).map_err(|e| IssuerError::Key(e.to_string()))?;
        Ok(format!("lic-{now_unix}-{}", hex::encode(random)))
    }

    /// Issue a licence and record it in `ledger`.
    ///
    /// Idempotency: this function always issues fresh. Callers
    /// handling payments must go through [`issue_idempotent`], which
    /// checks the ledger for the payment id first and returns the
    /// originally issued token instead of issuing a second licence
    /// for one payment.
    ///
    /// # Errors
    /// Returns [`IssuerError::BadRequest`] for a non-positive term,
    /// and propagates token/ledger failures.
    pub fn issue(
        &self,
        request: &IssueRequest,
        now_unix: i64,
        ledger: &mut IssuanceLedger,
    ) -> Result<IssuedLicence, IssuerError> {
        if request.term_days <= 0 {
            return Err(IssuerError::BadRequest(format!(
                "term_days must be positive, got {}",
                request.term_days
            )));
        }
        if request.scope.is_empty() {
            return Err(IssuerError::BadRequest(
                "scope must name at least one product".to_string(),
            ));
        }
        let claims = Claims {
            licence_id: self.new_licence_id(now_unix)?,
            licensee: request.licensee.clone(),
            scope: request.scope.clone(),
            issuer_key_id: self.key_id.clone(),
            issued_at_unix: now_unix,
            expires_at_unix: now_unix + request.term_days * 86_400,
            grace_days: request.grace_days,
        };
        let token = issue_token(&self.keypair, &claims)?;
        let record = ledger.append(
            &claims,
            request.payment_id.as_deref(),
            &request.channel,
            &token.sha256_of_document()?,
        )?;
        Ok(IssuedLicence { token, record })
    }
}

/// SHA helper on tokens for ledger binding, kept as a small trait so
/// the ledger records the hash of the exact delivered document.
trait TokenHash {
    /// SHA-256 (hex) of the token's canonical JSON document.
    fn sha256_of_document(&self) -> Result<String, IssuerError>;
}

impl TokenHash for SignedToken {
    fn sha256_of_document(&self) -> Result<String, IssuerError> {
        use sha2::{Digest, Sha256};
        let json = self.to_json()?;
        Ok(hex::encode(Sha256::digest(json.as_bytes())))
    }
}

/// Idempotent issuance for payment-triggered flows.
///
/// If `ledger` already holds an entry for `request.payment_id`, the
/// stored token is loaded from `token_store_dir` and returned with
/// its original record — no new token, no new ledger entry. This is
/// what makes a replayed webhook safe.
///
/// # Errors
/// Propagates issuance failures; a recorded payment whose stored
/// token is missing is an error (loud), never a silent re-issue —
/// that state means the store and the ledger disagree, which a human
/// must look at.
pub fn issue_idempotent(
    issuer: &Issuer,
    request: &IssueRequest,
    now_unix: i64,
    ledger: &mut IssuanceLedger,
    token_store_dir: &std::path::Path,
) -> Result<(IssuedLicence, bool), IssuerError> {
    if let Some(payment_id) = &request.payment_id
        && let Some(existing) = ledger.find_by_payment_id(payment_id).cloned()
    {
        let path = token_store_dir.join(format!("{}.token.json", existing.licence_id));
        let text = std::fs::read_to_string(&path).map_err(|source| IssuerError::TokenStore {
            path: path.display().to_string(),
            source,
        })?;
        let token = SignedToken::from_json(&text)?;
        return Ok((
            IssuedLicence {
                token,
                record: existing,
            },
            true,
        ));
    }
    let issued = issuer.issue(request, now_unix, ledger)?;
    let path = token_store_dir.join(format!("{}.token.json", issued.record.licence_id));
    std::fs::write(&path, issued.token.to_json()?).map_err(|source| IssuerError::TokenStore {
        path: path.display().to_string(),
        source,
    })?;
    Ok((issued, false))
}
