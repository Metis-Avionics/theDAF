//! The DAF keyring handle over `thesix::crypto::Keyring` — the FFI handle
//! and the high-level envelope operations moved beneath one owned type.

use std::ffi::CStr;
use std::ffi::CString;

use thesix::crypto::{Keyring, MlKemSuite, PqcError, SealedEntry};

use crate::envelope::sealed_canonical_bytes;

/// DAF keyring handle: ML-DSA + ML-KEM under one `key_id`.
///
/// The handle owns the identity, NUL-terminated so the C boundary can borrow
/// it directly (`daf_ffi::daf_keyring_key_id`); the cryptographic primitives
/// stay the pinned `thesix` keyring. A handle is opaque to secrets: no
/// `Debug`, no seed access, public keys and signatures only.
pub struct DafKeyring {
    inner: Keyring,
    key_id: CString,
}

/// [`DafKeyring::generate`] refusal. The two messages are part of the FFI
/// contract: `daf_keyring_generate` surfaces them verbatim through
/// `daf_last_error_message`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyringGenerateError {
    #[error("ML-KEM/ML-DSA key generation failed")]
    /// The primitive suite failed to produce a keypair.
    Generate,
    #[error("key_id contains an interior NUL")]
    /// A `key_id` with a NUL cannot be a C-friendly FFI handle name.
    InteriorNul,
    #[error("key_id must be non-empty and at most 512 bytes")]
    /// An empty or oversized `key_id` names nobody (or breaks every
    /// downstream bound that assumes the 512-byte cap).
    BadKeyId,
}

// No secret Debug: the handle's public identity is `key_id` + `version`;
// every other field (including the whole pinned keyring) stays redacted.
impl std::fmt::Debug for DafKeyring {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DafKeyring")
            .field("key_id", &self.key_id)
            .field("version", &self.inner.version())
            .finish_non_exhaustive()
    }
}

impl DafKeyring {
    /// Generate a fresh keyring (`MlDsa87` + `MlKem1024` defaults).
    ///
    /// # Errors
    /// [`KeyringGenerateError::Generate`] when key generation fails;
    /// [`KeyringGenerateError::InteriorNul`] when the `key_id` cannot live in
    /// the handle's NUL-terminated identity slot.
    pub fn generate(key_id: impl Into<String>) -> Result<Self, KeyringGenerateError> {
        let key_id = key_id.into();
        if key_id.is_empty() || key_id.len() > 512 {
            return Err(KeyringGenerateError::BadKeyId);
        }
        let inner =
            Keyring::generate(key_id.clone()).map_err(|_| KeyringGenerateError::Generate)?;
        let key_id = CString::new(key_id).map_err(|_| KeyringGenerateError::InteriorNul)?;
        Ok(Self { inner, key_id })
    }

    /// Borrow the `key_id` as the NUL-terminated string owned by the handle.
    #[must_use]
    pub fn key_id_c(&self) -> &CStr {
        debug_assert!(
            self.key_id.as_bytes_with_nul().last() == Some(&0),
            "the FFI identity slot stays NUL-terminated"
        );
        &self.key_id
    }

    /// The keyring `key_id`.
    #[must_use]
    pub fn key_id(&self) -> &str {
        let key_id = self.inner.key_id();
        assert_eq!(
            key_id,
            self.key_id.to_string_lossy().as_ref(),
            "the C identity slot and the keyring record stay in lockstep"
        );
        key_id
    }

    /// The keyring record `version`.
    #[must_use]
    pub fn version(&self) -> u32 {
        let version = self.inner.version();
        assert_eq!(
            version,
            self.inner.version(),
            "the handle's record version is stable across reads"
        );
        version
    }

    /// ML-DSA sign `msg` over the given canonical bytes.
    ///
    /// # Errors
    /// `PqcError::Sign`.
    pub fn sign(&self, msg: &[u8]) -> Result<Vec<u8>, PqcError> {
        let signature = self.inner.sign(msg)?;
        debug_assert!(!signature.is_empty(), "ML-DSA signatures are never empty");
        Ok(signature)
    }

    /// ML-DSA verify `signature` over `msg`.
    ///
    /// # Errors
    /// `PqcError::Verify`.
    pub fn verify(&self, msg: &[u8], signature: &[u8]) -> Result<(), PqcError> {
        self.inner.verify(msg, signature)?;
        debug_assert!(!signature.is_empty(), "a verified signature is never empty");
        Ok(())
    }

    /// Copy the encoded ML-DSA verifying key (public).
    #[must_use]
    pub fn verifying_key_bytes(&self) -> &[u8] {
        let verifying_key = self.inner.verifying_key_bytes();
        debug_assert!(
            !verifying_key.is_empty(),
            "the public verifying key carries its encoded form"
        );
        verifying_key
    }

    /// Copy the encoded ML-KEM encapsulation key (public).
    #[must_use]
    pub fn kem_encapsulation_key_bytes(&self) -> &[u8] {
        let kem_key = self.inner.kem_encapsulation_key_bytes();
        debug_assert!(
            !kem_key.is_empty(),
            "the encapsulation key carries its encoded form"
        );
        kem_key
    }

    /// ML-KEM seal `plaintext` to this keyring's own encapsulation key.
    ///
    /// # Errors
    /// `PqcError`.
    pub fn seal_self(&self, plaintext: &[u8]) -> Result<SealedEntry, PqcError> {
        let sealed = self.inner.seal_self(plaintext)?;
        debug_assert!(
            !sealed.aead_ciphertext.is_empty(),
            "a sealed record carries ciphertext (the AEAD slot is populated)"
        );
        debug_assert!(
            !sealed.kem_ciphertext.is_empty(),
            "a sealed record carries its ML-KEM encapsulation"
        );
        Ok(sealed)
    }

    /// ML-KEM open a sealed record addressed to this keyring's own key.
    ///
    /// # Errors
    /// `PqcError::InvalidKey` / `PqcError::Aead`.
    pub fn open_self(&self, sealed: &SealedEntry) -> Result<Vec<u8>, PqcError> {
        // The label names the SENDER (seal_to convention), so it is not
        // compared to this keyring: the AEAD open is the authority on
        // whether the record was sealed to this key. Unminted metadata
        // (foreign tenant/key/generation, unknown suite) is refused.
        if !crate::envelope::sealed_metadata_is_minted_shape(sealed) {
            return Err(PqcError::Verify);
        }
        let plaintext = self.inner.open(sealed)?;
        debug_assert!(
            !sealed.aead_ciphertext.is_empty(),
            "a record that opened carried ciphertext to decrypt"
        );
        Ok(plaintext)
    }

    /// ML-KEM seal `plaintext` to a recipient encapsulation key. The sealed
    /// record's `key_id`/`version` label the sender by convention — the entry
    /// names this keyring so a recipient can attribute the ML-DSA signature
    /// over the canonical bytes (see `daf_messaging::SecureMessaging`).
    ///
    /// # Errors
    /// `PqcError::InvalidKey` when the recipient key is malformed.
    pub fn seal_to(
        &self,
        plaintext: &[u8],
        recipient_ek: &[u8],
        recipient_suite: MlKemSuite,
    ) -> Result<SealedEntry, PqcError> {
        let sealed = self.inner.seal(
            plaintext,
            recipient_ek,
            recipient_suite,
            self.inner.key_id().to_string(),
            self.inner.version(),
        )?;
        debug_assert_eq!(
            sealed.key_id,
            self.inner.key_id(),
            "a record sealed by this keyring labels itself as the sender"
        );
        debug_assert!(
            !sealed.aead_ciphertext.is_empty(),
            "a sealed record carries ciphertext (the AEAD slot is populated)"
        );
        Ok(sealed)
    }

    /// ML-DSA sign the canonical bytes of a sealed envelope.
    ///
    /// # Errors
    /// `PqcError::Sign`.
    pub fn sign_sealed(&self, sealed: &SealedEntry) -> Result<Vec<u8>, PqcError> {
        if sealed.key_id != self.inner.key_id()
            || !crate::envelope::sealed_metadata_is_minted_shape(sealed)
        {
            return Err(PqcError::Malformed);
        }
        let signature = self.sign(&sealed_canonical_bytes(sealed))?;
        debug_assert!(
            !signature.is_empty(),
            "ML-DSA signatures over canonical bytes are never empty"
        );
        Ok(signature)
    }

    /// ML-DSA verify a signature over a sealed envelope's canonical bytes for
    /// `signer_key_id`.
    ///
    /// # Errors
    /// `PqcError::UnknownKey` / `PqcError::Verify`.
    pub fn verify_sealed(
        &self,
        sealed: &SealedEntry,
        signer_key_id: &str,
        signature: &[u8],
    ) -> Result<(), PqcError> {
        if signer_key_id.is_empty()
            || signer_key_id != sealed.key_id
            || !crate::envelope::sealed_metadata_is_minted_shape(sealed)
        {
            return Err(PqcError::Verify);
        }
        self.inner
            .verify_trusted(signer_key_id, &sealed_canonical_bytes(sealed), signature)?;
        debug_assert!(!signature.is_empty(), "a verified signature is never empty");
        Ok(())
    }
}
