//! The sealed job envelope: a job body at rest in a queue is **SEALED**
//! (`SealedEntry`, ML-KEM→AEAD via daf-crypto), and the routing metadata is
//! bound into the seal (the meta-chain). This ties the Inbox/Outbox
//! guarantee to the fabric: the queue lane stores bytes that only the
//! consuming node's keyring can open, and any tamper — of the body *or* of
//! the routing metadata — is a loud typed reject.
//!
//! Compile-visible tripwire: there is no constructor here that takes a
//! plaintext body without sealing it, and the pool's dispatch API accepts
//! only envelopes — unsealed dispatch does not type-check (a `compile_fail`
//! doc test is pinned on `WorkerPool::dispatch`).

use super::canon::{Canon, CanonError, put_u32, put_u64};
use super::job::{JobMeta, JobMetaError, META_CANON_MAX};
use super::topic::JobTopic;
use crate::transport::EnvelopeIdentity;
use daf_crypto::{Keyring, PqcError, SealedEntry, sealed_from_json, sealed_to_json};

/// Hard cap on the sealed-record JSON bytes inside the canonical envelope
/// form (2 MiB): the codec is bounded, never ambient.
pub const SEALED_BODY_MAX: usize = 2_097_152;

/// Canonical envelope magic + codec version.
const CODEC_MAGIC: &[u8; 4] = b"DJW1";
const CODEC_VERSION: u8 = 1;
/// Integrity trailer width (FNV-1a-64 big-endian `u64`).
const CODEC_TRAILER: usize = 8;

/// One of the negative cases named by the program: unknown identity — the
/// envelope was sealed to a foreign node's encapsulation key.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JobEnvelopeError {
    #[error("job envelope meta: {0}")]
    /// The routing metadata inside the envelope failed its own shape checks.
    Meta(#[from] JobMetaError),
    #[error("job envelope codec: {0}")]
    /// The canonical byte form failed length/magic/version/digest checks.
    Codec(#[from] CanonError),
    #[error("sealed open rejected: unknown identity (envelope sealed to a foreign keyring)")]
    /// The AEAD opened to nothing this keyring knows: encapsulated for a foreign node.
    UnknownIdentity,
    #[error("sealed open rejected: payload tampered (AEAD failure)")]
    /// The AEAD authentication tag failed — sealed bytes are not what was stored.
    SealTampered,
    #[error("sealed open rejected: malformed sealed record")]
    /// The sealed record did not decode as a daf-crypto `SealedEntry`.
    SealedMalformed,
    #[error("sealed record rejected: {0}")]
    /// The decoded sealed record failed a daf-crypto shape rule.
    SealedRecord(String),
    #[error("sealed open rejected: {0}")]
    /// The sealed open refused the record, with daf-crypto's own wording.
    Seal(String),
    #[error("routing metadata tampered: the meta-chain seal disagrees with the envelope meta")]
    /// The meta-chain (routing metadata bound into the seal) does not verify.
    MetaChainMismatch,
}

/// An opened job body: the routing meta (verified against the chain) plus
/// the payload.
#[derive(Debug, Clone)]
pub struct JobBody {
    /// The verified routing metadata.
    pub meta: JobMeta,
    /// The decrypted payload bytes.
    pub payload: Vec<u8>,
}

/// The sealed job envelope a queue holds at rest. Nothing in here is
/// plaintext at rest — the body is ML-KEM/AEAD sealed by daf-crypto.
#[derive(Debug, Clone)]
pub struct JobEnvelope {
    /// Routing metadata (bounded, grammar-checked at construction).
    pub meta: JobMeta,
    /// The sealed body — `SealedEntry` owned by daf-crypto/theSix.
    pub sealed: SealedEntry,
}

impl JobEnvelope {
    /// Seal a job body into the envelope (the queue lane seals to the pool
    /// node's own ML-KEM encapsulation key; cross-node transport rides the
    /// existing `SecureMessaging`/mTLS lane unchanged). The routing meta's
    /// canonical bytes are chained into the sealed plaintext, so tampering
    /// the outside meta breaks the open.
    ///
    /// # Errors
    /// [`JobEnvelopeError`] on crypto failure.
    pub fn seal(keys: &Keyring, meta: JobMeta, body: &[u8]) -> Result<Self, JobEnvelopeError> {
        // Codec bound, fail closed in every profile: an over-cap body
        // would seal into an envelope the canonical codec refuses to
        // decode, so refuse it here, typed, before sealing.
        if body.len() > SEALED_BODY_MAX {
            return Err(JobEnvelopeError::SealedRecord(format!(
                "job body {} bytes exceeds the sealed-body cap {SEALED_BODY_MAX}",
                body.len()
            )));
        }
        debug_assert!(
            meta.canonical_bytes().len() <= META_CANON_MAX,
            "meta chain prefix stays under its cap"
        );
        let chained = chain_bytes(&meta.chain_bytes(), body);
        let sealed = keys.seal_self(&chained).map_err(map_pqc)?;
        Ok(Self { meta, sealed })
    }

    /// The envelope's fabric identity — exactly the fields at the tail of
    /// the daf-crypto canonical bytes (key_id + version); the pool pairs it
    /// against the configured [`crate::FabricProfile`] at dispatch.
    pub fn envelope_identity(&self) -> EnvelopeIdentity {
        debug_assert!(
            !self.sealed.key_id.is_empty(),
            "envelope identities name their key"
        );
        EnvelopeIdentity {
            key_id: self.sealed.key_id.clone(),
            version: self.sealed.version,
        }
    }

    /// Open the sealed body (consume step). The meta-chain is verified
    /// bit-for-bit against the envelope meta before any payload is returned.
    ///
    /// # Errors
    /// [`JobEnvelopeError`] — typed: unknown identity, seal tamper, meta
    /// chain mismatch, malformed record.
    pub fn open(&self, keys: &Keyring) -> Result<JobBody, JobEnvelopeError> {
        // The record must name THIS node's key/version and carry minted
        // metadata: a foreign-labelled or metadata-tampered record is
        // refused before the AEAD open, not opened on trust.
        if self.sealed.key_id != keys.key_id()
            || self.sealed.version != keys.version()
            || !daf_crypto::sealed_metadata_is_minted_shape(&self.sealed)
        {
            return Err(JobEnvelopeError::UnknownIdentity);
        }
        let plain = keys.open(&self.sealed).map_err(map_pqc)?;
        debug_assert!(plain.len() >= 4, "the chain prefix is present after open");
        let need_bytes = Self::split_meta(&plain)?;
        debug_assert!(plain.len() >= need_bytes, "chain length was bounds-checked");
        let meta = JobMeta::from_canonical(&plain[4..need_bytes])?;
        // The chain is the identity/routing shape (attempts evolve freely);
        // any other drift is a tamper reject. The body carries the LIVE
        // outside meta (its attempt counter is current).
        if meta.chain_bytes() != self.meta.chain_bytes() {
            return Err(JobEnvelopeError::MetaChainMismatch);
        }
        let payload = plain[need_bytes..].to_vec();
        debug_assert_eq!(
            meta.chain_bytes(),
            self.meta.chain_bytes(),
            "the chain verified above"
        );
        Ok(JobBody {
            meta: self.meta.clone(),
            payload,
        })
    }

    /// Canonical byte form for at-rest storage / wire copies of the whole
    /// envelope (meta in the fixed codec + the sealed record JSON bytes +
    /// an integrity trailer). The trailer is corruption detection in the
    ///Six class (FNV-1a-64 over every preceding byte): a single-flip or
    /// accidental corruption at rest decodes as a typed reject; adversarial
    /// tamper of the JOB BODY is the sealed record's AEAD, and adversarial
    /// tamper of the WIRE is the ML-DSA fabric lane.
    #[must_use]
    pub fn to_canonical_bytes(&self) -> Vec<u8> {
        let meta_bytes = self.meta.canonical_bytes();
        let sealed_json = sealed_to_json(&self.sealed).unwrap_or_default();
        debug_assert!(
            !sealed_json.is_empty(),
            "SealedEntry serialization is infallible for these fields"
        );
        debug_assert!(
            sealed_json.len() <= SEALED_BODY_MAX,
            "sealed record rides under its cap"
        );
        let mut out = Vec::new();
        out.extend_from_slice(CODEC_MAGIC);
        out.push(CODEC_VERSION);
        put_u32(&mut out, meta_bytes.len() as u32);
        out.extend_from_slice(&meta_bytes);
        put_u32(&mut out, sealed_json.len() as u32);
        out.extend_from_slice(&sealed_json);
        let digest = fnv1a64(&out);
        put_u64(&mut out, digest);
        out
    }

    /// Decode the canonical byte form ([`JobEnvelope::to_canonical_bytes`]
    /// inverse) — fail closed on magic, version, caps, integrity and
    /// trailing bytes.
    ///
    /// # Errors
    /// [`JobEnvelopeError`].
    pub fn from_canonical_bytes(bytes: &[u8]) -> Result<Self, JobEnvelopeError> {
        if bytes.len() < 8 {
            return Err(CanonError::Short {
                need: 8,
                got: bytes.len(),
            }
            .into());
        }
        let split = bytes.len() - CODEC_TRAILER;
        let (record, trailer) = (&bytes[..split], &bytes[split..]);
        let mut want = [0u8; 8];
        want.copy_from_slice(trailer);
        let got = fnv1a64(record);
        if got != u64::from_be_bytes(want) {
            return Err(CanonError::Digest {
                got,
                want: u64::from_be_bytes(want),
            }
            .into());
        }
        debug_assert_eq!(
            got,
            u64::from_be_bytes(want),
            "integrity holds after the check"
        );
        let mut cur = Canon::new(record);
        let magic = cur.block(4)?;
        if magic != CODEC_MAGIC.as_slice() {
            return Err(CanonError::Magic {
                found: [magic[0], magic[1], magic[2], magic[3]],
            }
            .into());
        }
        let version = cur.u8()?;
        if version != CODEC_VERSION {
            return Err(CanonError::Version {
                want: CODEC_VERSION,
                got: version,
            }
            .into());
        }
        let meta_bytes = cur.block_capped(META_CANON_MAX)?;
        let meta = JobMeta::from_canonical(meta_bytes)?;
        let sealed_json = cur.block_capped(SEALED_BODY_MAX)?;
        let sealed = sealed_from_json(sealed_json)
            .map_err(|e| JobEnvelopeError::SealedRecord(e.to_string()))?;
        cur.exact()?;
        if !daf_crypto::sealed_metadata_is_minted_shape(&sealed) {
            return Err(JobEnvelopeError::SealedRecord(
                "sealed metadata is not the minted shape".to_string(),
            ));
        }
        Ok(Self { meta, sealed })
    }

    /// The topic lane from the meta (convenience accessor).
    pub fn topic(&self) -> &JobTopic {
        debug_assert!(
            self.meta.topic.to_string().contains('.'),
            "typed lanes render domain.rest"
        );
        &self.meta.topic
    }

    /// Validate that `plain` carries `meta_len ≤ META_CANON_MAX`, that the
    /// bytes exist, and answer the end index of the chained meta.
    fn split_meta(plain: &[u8]) -> Result<usize, JobEnvelopeError> {
        let meta_len = read_chain_prefix(plain)?;
        let end = 4usize.saturating_add(meta_len);
        if plain.len() < end {
            return Err(CanonError::Short {
                need: end - plain.len(),
                got: plain.len(),
            }
            .into());
        }
        Ok(end)
    }
}

/// Chain prefix: `u32(meta_len BE) ‖ chain_bytes ‖ *body` (the chain is the
/// attempts-free immutable meta — see [`JobMeta::chain_bytes`]).
fn chain_bytes(meta_bytes: &[u8], body: &[u8]) -> Vec<u8> {
    debug_assert!(
        meta_bytes.len() <= META_CANON_MAX,
        "the chained meta rides under its cap"
    );
    let mut out = Vec::with_capacity(4usize + meta_bytes.len() + body.len());
    put_u32(&mut out, meta_bytes.len() as u32);
    out.extend_from_slice(meta_bytes);
    out.extend_from_slice(body);
    debug_assert_eq!(
        out.len(),
        4usize + meta_bytes.len() + body.len(),
        "the chain prefix is exact"
    );
    out
}

/// Read the chain prefix length (bounded; a too-cap prefix is a reject).
fn read_chain_prefix(plain: &[u8]) -> Result<usize, JobEnvelopeError> {
    let mut cur = Canon::new(plain);
    let meta_len = cur.u32()?;
    if meta_len as usize > META_CANON_MAX {
        return Err(CanonError::TooLong {
            cap: META_CANON_MAX,
            got: meta_len as usize,
        }
        .into());
    }
    debug_assert!(
        meta_len as usize <= META_CANON_MAX,
        "cap enforced before return"
    );
    Ok(meta_len as usize)
}

/// FNV-1a-64 over the canonical record (corruption detection — theSix's
/// FNV class). Injective in any single-byte change, so a one-byte flip at
/// rest is always a typed decode reject; adversarial tamper of the job body
/// still faces the AEAD seal itself.
fn fnv1a64(bytes: &[u8]) -> u64 {
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    let mut hash = OFFSET;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    debug_assert!(
        bytes.is_empty() || hash != OFFSET,
        "the digest advanced over the record"
    );
    hash
}

/// Typed PQC error mapping — the three loud negative cases get their own
/// variants (unknown identity, tamper, malformed); everything else bundles.
fn map_pqc(e: PqcError) -> JobEnvelopeError {
    debug_assert!(
        !format!("{e}").is_empty(),
        "typed crypto rejections carry their variant's message"
    );
    match e {
        PqcError::InvalidKey => JobEnvelopeError::UnknownIdentity,
        PqcError::Aead => JobEnvelopeError::SealTampered,
        PqcError::Malformed => JobEnvelopeError::SealedMalformed,
        other => JobEnvelopeError::Seal(other.to_string()),
    }
}
