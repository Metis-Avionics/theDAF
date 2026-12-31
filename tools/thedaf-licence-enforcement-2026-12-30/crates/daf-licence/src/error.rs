//! Error surface for `daf-licence`. Every failure is a refusal:
//! loading, parsing, or verifying a token never falls back to a
//! permissive default (fail closed, per the estate ruling).

use thiserror::Error;

/// Everything that can go wrong between "the operator holds a token
/// file" and "the token's claims are trusted". Each variant is a
/// refusal with a named cause; none is ever swallowed into an
/// allow.
#[derive(Debug, Error)]
pub enum LicenceError {
    /// The token file could not be read at all.
    #[error("licence token could not be read ({path}): {source}")]
    Unreadable {
        /// The path that was attempted.
        path: String,
        /// The underlying I/O error.
        source: std::io::Error,
    },
    /// The token file is not a well-formed `daf-licence-token/v1`
    /// document.
    #[error("licence token is malformed: {0}")]
    Malformed(String),
    /// The token names a different format or signature algorithm
    /// than this build enforces.
    #[error("licence token is not a supported token: {0}")]
    Unsupported(String),
    /// The token was signed by a different licensor key than the one
    /// this build trusts.
    #[error(
        "licence token was issued under a different licensor key (token key fingerprint {token_fingerprint}, trusted licensor fingerprint {trusted_fingerprint})"
    )]
    WrongLicensor {
        /// SHA-256 fingerprint of the key the token names.
        token_fingerprint: String,
        /// SHA-256 fingerprint of the trusted licensor key.
        trusted_fingerprint: String,
    },
    /// The signature does not verify over the token's claims.
    #[error(
        "licence token signature does not verify: the token was not issued by the licensor, or it has been altered"
    )]
    BadSignature,
    /// A cryptographic operation in `daf-crypto` failed.
    #[error("licence cryptography failed: {0}")]
    Crypto(#[from] daf_crypto::CryptoError),
    /// Serializing claims for signing failed (a bug, not bad input —
    /// still refused rather than signed loosely).
    #[error("licence claims could not be serialized: {0}")]
    Serialization(String),
}
