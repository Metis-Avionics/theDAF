#![allow(clippy::assertions_on_constants)]
//! `daf-messaging` — secure messaging via `daf_crypto` (the canonicalized
//! `thesix::crypto` envelope).
//!
//! ML-KEM key establishment + ML-DSA sign/verify; sealed payloads; `pqc`
//! default-on; no panic; typed. Re-homes W-P5. The message signing goes over
//! `daf_crypto::sealed_canonical_bytes` — the `kem_ct ‖ aead_ct ‖ key_id ‖
//! version` contract is owned there, not rebuilt here.

use daf_crypto::{Keyring, PqcError, SealedEntry, sealed_canonical_bytes};

/// Errors.
#[derive(Debug, thiserror::Error)]
pub enum MessagingError {
    #[error("pqc error")]
    Pqc(#[from] PqcError),
    #[error("malformed")]
    Malformed,
}

/// Message: sealed payload + ML-DSA signature over sealed bytes.
#[derive(Debug, Clone)]
pub struct SecureMessage {
    pub sealed: SealedEntry,
    pub signature: Vec<u8>,
    pub signer_key_id: String,
    pub version: u32,
}

/// Secure messaging. `Messaging` stub -> `SecureMessaging`.
pub struct SecureMessaging {
    keyring: Keyring,
}

impl SecureMessaging {
    pub fn new(keyring: Keyring) -> Self {
        Self { keyring }
    }

    /// Establish + seal + sign. ML-KEM to `recipient_ek`, ML-DSA sign.
    ///
    /// # Errors
    /// `MessagingError`.
    pub fn send(
        &self,
        payload: &[u8],
        recipient_ek: &[u8],
        recipient_suite: daf_crypto::MlKemSuite,
    ) -> Result<SecureMessage, MessagingError> {
        debug_assert!(
            !recipient_ek.is_empty(),
            "recipient ML-KEM key must not be empty"
        );
        let sealed = self.keyring.seal(
            payload,
            recipient_ek,
            recipient_suite,
            self.keyring.key_id().to_string(),
            self.keyring.version(),
        )?;
        // ML-DSA over the canonical sealed bytes owned by daf-crypto:
        // `kem_ct ‖ aead_ct ‖ key_id ‖ version` (big-endian version).
        let canon = sealed_canonical_bytes(&sealed);
        let signature = self.keyring.sign(&canon)?;
        Ok(SecureMessage {
            sealed,
            signature,
            signer_key_id: self.keyring.key_id().to_string(),
            version: self.keyring.version(),
        })
    }

    /// Verify ML-DSA (before open) + open ML-KEM seal.
    ///
    /// # Errors
    /// `MessagingError`.
    pub fn receive(
        &self,
        msg: &SecureMessage,
        recipient_suite: daf_crypto::MlKemSuite,
    ) -> Result<Vec<u8>, MessagingError> {
        debug_assert!(
            !msg.signature.is_empty(),
            "ML-DSA signature must not be empty"
        );
        // Verify before open, over the daf-crypto canonical bytes.
        let canon = sealed_canonical_bytes(&msg.sealed);
        self.keyring
            .verify_trusted(&msg.signer_key_id, &canon, &msg.signature)?;
        let _ = recipient_suite;
        let pt = self.keyring.open(&msg.sealed)?;
        Ok(pt)
    }
}

/// Backward-compat `Messaging` alias.
pub type Messaging = SecureMessaging;
