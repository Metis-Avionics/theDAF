#![allow(clippy::assertions_on_constants)]
//! `daf-messaging` — secure messaging via `thesix::crypto`.
//!
//! ML-KEM key establishment + ML-DSA sign/verify; sealed payloads; `pqc`
//! default-on; no panic; typed. Re-homes W-P5. Uses `thesix::crypto::Keyring`.

use thesix::crypto::{Keyring, PqcError, SealedEntry};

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
        recipient_suite: thesix::crypto::MlKemSuite,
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
        // sign canonical sealed bytes
        let mut canon = Vec::new();
        canon.extend_from_slice(&sealed.kem_ciphertext);
        canon.extend_from_slice(&sealed.aead_ciphertext);
        canon.extend_from_slice(sealed.key_id.as_bytes());
        canon.extend_from_slice(&sealed.version.to_be_bytes());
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
        recipient_suite: thesix::crypto::MlKemSuite,
    ) -> Result<Vec<u8>, MessagingError> {
        debug_assert!(
            !msg.signature.is_empty(),
            "ML-DSA signature must not be empty"
        );
        let mut canon = Vec::new();
        canon.extend_from_slice(&msg.sealed.kem_ciphertext);
        canon.extend_from_slice(&msg.sealed.aead_ciphertext);
        canon.extend_from_slice(msg.sealed.key_id.as_bytes());
        canon.extend_from_slice(&msg.sealed.version.to_be_bytes());
        self.keyring
            .verify_trusted(&msg.signer_key_id, &canon, &msg.signature)?;
        let _ = recipient_suite;
        let pt = self.keyring.open(&msg.sealed)?;
        Ok(pt)
    }
}

/// Backward-compat `Messaging` alias.
pub type Messaging = SecureMessaging;
