#![allow(clippy::assertions_on_constants)]
//! `daf-messaging` — secure messaging via `daf_crypto` (the canonicalized
//! `thesix::crypto` envelope).
//!
//! ML-KEM key establishment + ML-DSA sign/verify; sealed payloads; `pqc`
//! default-on; no panic; typed. Re-homes W-P5. The message signing goes over
//! `daf_crypto::sealed_canonical_bytes` — the `kem_ct ‖ aead_ct ‖ key_id ‖
//! version` contract is owned there, not rebuilt here.
//!
//! The fabric seam lives in [`transport`]: sealed canonical bytes travel over
//! mTLS ML-DSA-65 transport identities ([`FabricProfile`] combines the two);
//! the transport wiring is provided by the implementor of
//! [`FabricConnector`] — daf-http owns the rustls-backed one.

use daf_crypto::{Keyring, PqcError, SealedEntry, sealed_canonical_bytes};

pub mod transport;
pub mod worker;

pub use transport::{
    EnvelopeIdentity, FabricChannel, FabricConnector, FabricProfile, FabricTransportError,
    PlaintextConnector, TransportIdentity, TransportKind,
};

pub use worker::JobTopic;

/// Errors.
#[derive(Debug, thiserror::Error)]
pub enum MessagingError {
    #[error("pqc error")]
    /// A PQC primitive (sign/seal/open) failed inside daf-crypto.
    Pqc(#[from] PqcError),
    #[error("malformed")]
    /// The message or envelope bytes violate the canonical shape.
    Malformed,
}

/// Message: sealed payload + ML-DSA signature over sealed bytes.
#[derive(Debug, Clone)]
pub struct SecureMessage {
    /// The ML-KEM-sealed payload record.
    pub sealed: SealedEntry,
    /// The ML-DSA signature over the sealed bytes.
    pub signature: Vec<u8>,
    /// Which keyring key signed it (stable identity, not the key itself).
    pub signer_key_id: String,
    /// Envelope format version, for forward-compatible evolution.
    pub version: u32,
}

/// Secure messaging. `Messaging` stub -> `SecureMessaging`.
pub struct SecureMessaging {
    keyring: Keyring,
}

impl SecureMessaging {
    /// A sealer over the given keyring (the process's pinned PQC identity).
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
        // An empty/truncated recipient key is caller input: the seal below
        // refuses it typed, in every profile.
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
        debug_assert!(!signature.is_empty(), "a sealed frame is signed");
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
        // Every label on the frame must agree with the sealed record it
        // wraps, and the suite the caller expects must be the suite the
        // record claims: a mismatched signer/version/suite or unminted
        // metadata is refused, never verified-around.
        let expected_suite = match recipient_suite {
            daf_crypto::MlKemSuite::MlKem512 => "ml-kem-512",
            daf_crypto::MlKemSuite::MlKem768 => "ml-kem-768",
            daf_crypto::MlKemSuite::MlKem1024 => "ml-kem-1024",
        };
        if msg.signer_key_id.is_empty()
            || msg.signer_key_id != msg.sealed.key_id
            || msg.version != msg.sealed.version
            || msg.sealed.kem_suite != expected_suite
            || !daf_crypto::sealed_metadata_is_minted_shape(&msg.sealed)
        {
            return Err(MessagingError::Malformed);
        }
        // Verify before open, over the daf-crypto canonical bytes.
        let canon = sealed_canonical_bytes(&msg.sealed);
        self.keyring
            .verify_trusted(&msg.signer_key_id, &canon, &msg.signature)?;
        debug_assert!(!msg.signature.is_empty(), "a verified frame was signed");
        let pt = self.keyring.open(&msg.sealed)?;
        Ok(pt)
    }
}

/// Backward-compat `Messaging` alias.
pub type Messaging = SecureMessaging;

impl SecureMessaging {
    /// [`FabricProfile`] for this channel: the sealed-envelope side comes from
    /// the keyring (`key_id` + `version` — the exact fields that sit at the
    /// end of the canonical bytes), the transport side from the caller's
    /// mTLS identity. Send/receive behavior is unchanged: the profile is an
    /// attachment to the channel, not a second wire format.
    ///
    /// # Errors
    /// `MessagingError` when the keyring has no envelope identity.
    pub fn fabric_profile(
        &self,
        transport: crate::TransportIdentity,
    ) -> Result<crate::FabricProfile, MessagingError> {
        let key_id = self.keyring.key_id().to_string();
        if key_id.is_empty() {
            return Err(MessagingError::Malformed);
        }
        transport
            .validate()
            .map_err(|_| MessagingError::Malformed)?;
        Ok(crate::FabricProfile {
            transport,
            envelope: crate::EnvelopeIdentity {
                key_id,
                version: self.keyring.version(),
            },
        })
    }
}
