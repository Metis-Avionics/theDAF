//! `daf-crypto` — the ML-KEM (FIPS-203) / ML-DSA (FIPS-204) sealed-envelope
//! authority for the Data Access Factory.
//!
//! One crate is the single crypto surface: every DAF call site names
//! `daf_crypto`, never `thesix::crypto` directly, so a protocol change
//! lands in exactly one place. What lives here:
//!
//! * the keyring handle ([`DafKeyring`]): ML-DSA sign/verify, ML-KEM
//!   seal-to-recipient-ek ([`DafKeyring::seal_to`]) and seal/open self, and
//!   the encoded verifying/encapsulation keys;
//! * the canonical-bytes contract `kem_ciphertext ‖ aead_ciphertext ‖
//!   key_id ‖ version` (big-endian `version`) that secure messaging signs
//!   and verifies ([`sealed_canonical_bytes`], [`sign_sealed`],
//!   [`verify_sealed`]);
//! * the portable sealed-record JSON codec used at the C boundary
//!   ([`sealed_to_json`]/[`sealed_from_json`]);
//! * the signed-entry routing daf-core's `SignedSubject` and
//!   daf-application's cache projections go through
//!   ([`sign_entry`]/[`verify_entry`]);
//! * the certificate/identity authority: the self-managed ML-DSA-65 internal
//!   CA ([`InternalCa`]) issuing server/client fabric identities with expiry
//!   and rotation hooks, PKCS8/SPKI/PEM codecs, and chain verification
//!   ([`identity`] module) — certificate material assembly lives here;
//!   transport wiring lives in daf-http.
//!
//! Wire behavior is byte-identical with the 0.3.x surface this crate
//! consolidated out of `daf-ffi`'s C ABI and `daf-messaging`'s send/receive:
//! those existing tests are the behavioral spec. Sync-only — no async
//! runtime; the envelope primitives come from the pinned `thesix =0.6.0`
//! (`thesix::crypto`, `pqc` default-on) and the certificate stack from the
//! pinned rcgen/aws-lc-rs pair (see the workspace pins).
//!
pub mod envelope;
pub mod identity;
pub mod keyring;

pub use envelope::{
    sealed_canonical_bytes, sealed_from_json, sealed_metadata_is_minted_shape, sealed_to_json,
    sign_entry, sign_sealed, verify_entry, verify_sealed,
};
pub use identity::{
    IdentityError, IdentityMaterial, IdentityRole, InternalCa, IssuedIdentity, MlDsa65Certificate,
    MlDsa65KeyPair, PEM_CERTIFICATE, PEM_PRIVATE_KEY, PEM_PUBLIC_KEY, verify_issued_by,
};
pub use keyring::{DafKeyring, KeyringGenerateError};

// The single crypto surface: DAF consumers reach `thesix::crypto` only here.
pub use thesix::crypto;
pub use thesix::crypto::{Keyring, MlDsaSuite, MlKemSuite, PqcError, SealedEntry, SignedEntry};
