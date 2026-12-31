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
    debug_assert!(
        canon.len()
            == sealed.kem_ciphertext.len() + sealed.aead_ciphertext.len() + sealed.key_id.len() + 4,
        "the canonical encoding is exactly the pinned composition"
    );
    debug_assert_eq!(
        &canon[canon.len() - 4..],
        &sealed.version.to_be_bytes(),
        "the canonical encoding closes with the big-endian version"
    );
    canon
}

/// The sealed record's unauthenticated metadata must carry the exact
/// shape the sealer mints: the canonical signing bytes cover
/// `kem_ct ‖ aead_ct ‖ key_id ‖ version` only, so `kem_suite`, `tenant`,
/// `key` and `generation` are NOT signature-bound. A record claiming a
/// foreign tenant/key/generation or an unknown suite is refused rather
/// than trusted on the strength of a signature that never covered it.
pub fn sealed_metadata_is_minted_shape(sealed: &SealedEntry) -> bool {
    // The suite label is not in the canonical signing bytes, so the
    // ciphertext length must agree with the claimed suite: relabelling
    // a 1024 record as 768 (or truncating/extending the KEM ciphertext
    // to shift the unframed canonical boundary) is unminted shape.
    let kem_ciphertext_len = match sealed.kem_suite.as_str() {
        "ml-kem-512" => 768,
        "ml-kem-768" => 1088,
        "ml-kem-1024" => 1568,
        _ => return false,
    };
    sealed.kem_ciphertext.len() == kem_ciphertext_len
        && sealed.aead_ciphertext.len() >= 16
        && !sealed.key_id.is_empty()
        && sealed.key_id.len() <= 512
        && sealed.tenant.is_empty()
        && sealed.key.is_empty()
        && sealed.generation == 0
        && sealed.aead_nonce.len() == 12
}

/// ML-DSA sign the canonical bytes of `sealed`.
///
/// # Errors
/// `PqcError::Sign` when ML-DSA signing fails.
pub fn sign_sealed(keyring: &Keyring, sealed: &SealedEntry) -> Result<Vec<u8>, PqcError> {
    if !sealed_metadata_is_minted_shape(sealed) || sealed.key_id != keyring.key_id() {
        return Err(PqcError::Malformed);
    }
    let signature = keyring.sign(&sealed_canonical_bytes(sealed))?;
    debug_assert!(
        !signature.is_empty(),
        "ML-DSA signatures over canonical bytes are never empty"
    );
    Ok(signature)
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
    // The signer named by the caller must be the signer named inside the
    // signed bytes: verifying under key A a record that labels itself
    // key B is an attribution confusion, refused before verification.
    if signer_key_id.is_empty()
        || signer_key_id != sealed.key_id
        || !sealed_metadata_is_minted_shape(sealed)
    {
        return Err(PqcError::Verify);
    }
    keyring.verify_trusted(signer_key_id, &sealed_canonical_bytes(sealed), signature)?;
    debug_assert!(!signature.is_empty(), "a verified signature is never empty");
    Ok(())
}

/// Encode a sealed record as JSON — the portable byte form crossing the C
/// boundary and storage tiers. Byte-identical with the 0.3.x FFI codec.
///
/// # Errors
/// `serde_json::Error` when serialization fails.
pub fn sealed_to_json(sealed: &SealedEntry) -> Result<Vec<u8>, serde_json::Error> {
    let bytes = serde_json::to_vec(sealed)?;
    debug_assert!(
        !bytes.is_empty(),
        "a serialized sealed record is never empty"
    );
    Ok(bytes)
}

/// Decode a sealed record from its JSON byte form.
///
/// # Errors
/// `serde_json::Error` when the bytes are not a sealed record.
pub fn sealed_from_json(bytes: &[u8]) -> Result<SealedEntry, serde_json::Error> {
    // Unknown fields are refused: the record type is thesix's (no
    // deny_unknown_fields there), so the exact key set is checked here
    // before decoding — a smuggled extra field never rides along.
    let value: serde_json::Value = serde_json::from_slice(bytes)?;
    const SEALED_FIELDS: [&str; 9] = [
        "kem_suite",
        "key_id",
        "version",
        "kem_ciphertext",
        "aead_nonce",
        "aead_ciphertext",
        "tenant",
        "key",
        "generation",
    ];
    fn invalid(msg: &str) -> serde_json::Error {
        serde_json::Error::io(std::io::Error::new(std::io::ErrorKind::InvalidData, msg))
    }
    let object = value
        .as_object()
        .ok_or_else(|| invalid("sealed record is not a JSON object"))?;
    if object.len() != SEALED_FIELDS.len()
        || !SEALED_FIELDS
            .iter()
            .all(|field| object.contains_key(*field))
    {
        return Err(invalid(
            "sealed record fields are not exactly the minted set",
        ));
    }
    let sealed: SealedEntry = serde_json::from_value(value)?;
    if !sealed_metadata_is_minted_shape(&sealed) {
        return Err(invalid("sealed record metadata is not the minted shape"));
    }
    debug_assert!(
        !bytes.is_empty(),
        "a record that decodes came from non-empty bytes"
    );
    Ok(sealed)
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
    let entry = SignedEntry::sign(keyring, payload, key, generation, tenant)?;
    debug_assert_eq!(
        entry.generation, generation,
        "a signed entry carries the caller's generation"
    );
    debug_assert!(
        !entry.signature.is_empty(),
        "a freshly signed entry carries its ML-DSA signature"
    );
    Ok(entry)
}

/// Verify a [`SignedEntry`] before any use — fail closed.
///
/// # Errors
/// `PqcError::Verify` on a tampered payload or signature,
/// `PqcError::UnknownKey` when the signing key is not trusted.
pub fn verify_entry(keyring: &Keyring, entry: &SignedEntry) -> Result<(), PqcError> {
    entry.verify(keyring)?;
    debug_assert!(
        !entry.signature.is_empty(),
        "a verified entry carries its ML-DSA signature"
    );
    Ok(())
}
