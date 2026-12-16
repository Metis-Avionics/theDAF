//! The sealed-envelope contract: canonical bytes, ML-DSA over them, the
//! portable sealed-record JSON codec, and the signed-entry routing daf-core
//! and daf-application consume.

use thesix::crypto::{Keyring, PqcError, SealedEntry, SignedEntry};

/// Canonical ML-DSA signing bytes for a sealed entry:
/// `kem_ciphertext ‖ aead_ciphertext ‖ key_id ‖ version` with `version`
/// big-endian. The `key_id` runs in as raw UTF-8 bytes, unprefixed and
/// unseparated — the ordering is pinned here because both peers of the wire
/// sign these exact bytes: a change is a wire break, not a refactor.
#[must_use]
pub fn sealed_canonical_bytes(sealed: &SealedEntry) -> Vec<u8> {
    let mut canon = Vec::new();
    canon.extend_from_slice(&sealed.kem_ciphertext);
    canon.extend_from_slice(&sealed.aead_ciphertext);
    canon.extend_from_slice(sealed.key_id.as_bytes());
    canon.extend_from_slice(&sealed.version.to_be_bytes());
    canon
}

/// ML-DSA sign the canonical bytes of `sealed`.
///
/// # Errors
/// `PqcError::Sign` when ML-DSA signing fails.
pub fn sign_sealed(keyring: &Keyring, sealed: &SealedEntry) -> Result<Vec<u8>, PqcError> {
    keyring.sign(&sealed_canonical_bytes(sealed))
}

/// ML-DSA verify `signature` over the canonical bytes of `sealed`,
/// attributable to `signer_key_id` (the keyring's own key or a trusted one).
///
/// # Errors
/// `PqcError::UnknownKey` when the signer is not trusted, `PqcError::Verify`
/// when the canonical bytes or the signature were tampered with.
pub fn verify_sealed(
    keyring: &Keyring,
    sealed: &SealedEntry,
    signer_key_id: &str,
    signature: &[u8],
) -> Result<(), PqcError> {
    keyring.verify_trusted(signer_key_id, &sealed_canonical_bytes(sealed), signature)
}

/// Encode a sealed record as JSON — the portable byte form crossing the C
/// boundary and storage tiers. Byte-identical with the 0.3.x FFI codec.
///
/// # Errors
/// `serde_json::Error` when serialization fails.
pub fn sealed_to_json(sealed: &SealedEntry) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec(sealed)
}

/// Decode a sealed record from its JSON byte form.
///
/// # Errors
/// `serde_json::Error` when the bytes are not a sealed record.
pub fn sealed_from_json(bytes: &[u8]) -> Result<SealedEntry, serde_json::Error> {
    serde_json::from_slice(bytes)
}

/// Construct + sign a [`SignedEntry`] — the one routing point for daf-core's
/// `SignedSubject` and daf-application's ML-DSA-signed cache projections.
///
/// # Errors
/// `PqcError::Sign` when ML-DSA signing fails.
pub fn sign_entry(
    keyring: &Keyring,
    payload: Vec<u8>,
    key: Vec<u8>,
    generation: u64,
    tenant: String,
) -> Result<SignedEntry, PqcError> {
    SignedEntry::sign(keyring, payload, key, generation, tenant)
}

/// Verify a [`SignedEntry`] before any use — fail closed.
///
/// # Errors
/// `PqcError::Verify` on a tampered payload or signature,
/// `PqcError::UnknownKey` when the signing key is not trusted.
pub fn verify_entry(keyring: &Keyring, entry: &SignedEntry) -> Result<(), PqcError> {
    entry.verify(keyring)
}
