//! Durable backing for the worker pool (audit #74).
//!
//! The pool's state machine is in-memory by construction; this module is
//! the persistence seam the audit asked for. A [`PoolStore`] persists one
//! opaque snapshot — the pool's whole delivery state as canonical bytes —
//! and the pool rewrites it after every mutation when a store is attached
//! via [`super::pool::WorkerPool::with_store`].
//!
//! **The guarantee, stated precisely.** With a store attached:
//!
//! - queued jobs, the dedupe (live) set, in-flight reservations and
//!   retained dead letters survive a process restart: a pool rebuilt over
//!   the same store resumes with them;
//! - a job that was in flight at the crash is requeued as immediately due
//!   with its consumed attempt count preserved, so a crash after a handler
//!   ran but before its ack was persisted redelivers the job — delivery
//!   stays **at-least-once**, and handler idempotency keyed on
//!   `(producer, job_id)` (the [`super::job::DedupeKey`]) remains the
//!   contract, exactly as it is for in-process retries;
//! - the monotone counters survive; the events ring and the breaker
//!   ladders do **not** — events are ephemeral telemetry and breaker state
//!   is runtime state that re-derives from live traffic.
//!
//! Without a store the pool is exactly as durable as it was before this
//! module existed: not at all. Attaching a store is a named, visible
//! decision at construction, never a default.
//!
//! Persistence failures never block delivery: a failed save is recorded
//! and exposed via [`super::pool::WorkerPool::persistence_error`], and the
//! next successful save clears it. A failed *load* at construction is
//! different — it fails closed ([`super::pool::WorkerPoolError::Store`]),
//! because starting empty over a store that may hold live jobs would
//! silently drop them.

use super::canon::{Canon, CanonError, put_block, put_u32, put_u64};
use super::envelope::{JobEnvelope, SEALED_BODY_MAX};
use super::events::DeadLetterWhy;
use super::job::META_CANON_MAX;
use std::path::PathBuf;
use std::sync::Mutex;

/// Snapshot codec magic + version.
const SNAPSHOT_MAGIC: &[u8; 4] = b"DPS1";
const SNAPSHOT_VERSION: u8 = 1;
/// Per-envelope cap inside a snapshot (meta + sealed record + slack).
const SNAPSHOT_ENVELOPE_MAX: usize = SEALED_BODY_MAX + META_CANON_MAX + 4096;
/// Per-string cap inside a snapshot (worker names, dead-letter reasons).
const SNAPSHOT_STRING_MAX: usize = 4096;

/// Pool persistence failures. `Clone + PartialEq + Eq` so the pool error
/// that wraps it keeps its own derives.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PoolStoreError {
    #[error("pool store io: {0}")]
    /// The backing store failed to read or write.
    Io(String),
    #[error("pool store corrupt: {0}")]
    /// The stored bytes are not a decodable snapshot (typed reject,
    /// fail-closed — never a partial restore).
    Corrupt(String),
}

impl From<CanonError> for PoolStoreError {
    fn from(e: CanonError) -> Self {
        PoolStoreError::Corrupt(e.to_string())
    }
}

/// The persistence seam: one opaque snapshot, rewritten whole after every
/// pool mutation. Implementations must make `save` atomic from the
/// reader's perspective — a crash mid-save must yield either the old
/// snapshot or the new one, never a torn one.
pub trait PoolStore: Send + Sync {
    /// Persist `snapshot`, replacing any previous one.
    ///
    /// # Errors
    /// [`PoolStoreError::Io`] on a backing failure.
    fn save(&self, snapshot: &[u8]) -> Result<(), PoolStoreError>;

    /// Load the last persisted snapshot, if one exists.
    ///
    /// # Errors
    /// [`PoolStoreError::Io`] on a backing failure. A missing snapshot is
    /// `Ok(None)`, not an error.
    fn load(&self) -> Result<Option<Vec<u8>>, PoolStoreError>;
}

/// An in-memory [`PoolStore`] — the seam exercised without a filesystem.
/// Durable across pool rebuilds within the process only; it exists for
/// tests and for embedders with their own backing behind the trait.
#[derive(Debug, Default)]
pub struct MemoryPoolStore {
    slot: Mutex<Option<Vec<u8>>>,
}

impl MemoryPoolStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }
}

impl PoolStore for MemoryPoolStore {
    fn save(&self, snapshot: &[u8]) -> Result<(), PoolStoreError> {
        let mut slot = self
            .slot
            .lock()
            .map_err(|_| PoolStoreError::Io("memory store lock poisoned".to_string()))?;
        *slot = Some(snapshot.to_vec());
        Ok(())
    }

    fn load(&self) -> Result<Option<Vec<u8>>, PoolStoreError> {
        let slot = self
            .slot
            .lock()
            .map_err(|_| PoolStoreError::Io("memory store lock poisoned".to_string()))?;
        Ok(slot.clone())
    }
}

/// A file-backed [`PoolStore`]: the snapshot lives at one path, replaced
/// atomically (write a sibling temp file, fsync, rename over the target),
/// so a crash mid-save leaves either the old snapshot or the new one.
#[derive(Debug, Clone)]
pub struct FilePoolStore {
    path: PathBuf,
}

impl FilePoolStore {
    /// A store at `path`. The parent directory must exist; saves fail
    /// loudly (recorded, see the module docs) when it does not.
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn tmp_path(&self) -> PathBuf {
        let mut os = self.path.clone().into_os_string();
        os.push(".tmp");
        let tmp = PathBuf::from(os);
        // Postcondition: the temp path is the store path plus the suffix —
        // never the store path itself (a save must not clobber in place).
        debug_assert!(
            tmp.as_os_str().len() > self.path.as_os_str().len(),
            "tmp path must extend the store path"
        );
        tmp
    }
}

impl PoolStore for FilePoolStore {
    fn save(&self, snapshot: &[u8]) -> Result<(), PoolStoreError> {
        let tmp = self.tmp_path();
        {
            let mut file = std::fs::File::create(&tmp)
                .map_err(|e| PoolStoreError::Io(format!("create {}: {e}", tmp.display())))?;
            std::io::Write::write_all(&mut file, snapshot)
                .map_err(|e| PoolStoreError::Io(format!("write {}: {e}", tmp.display())))?;
            file.sync_all()
                .map_err(|e| PoolStoreError::Io(format!("fsync {}: {e}", tmp.display())))?;
        }
        std::fs::rename(&tmp, &self.path).map_err(|e| {
            PoolStoreError::Io(format!(
                "rename {} -> {}: {e}",
                tmp.display(),
                self.path.display()
            ))
        })?;
        Ok(())
    }

    fn load(&self) -> Result<Option<Vec<u8>>, PoolStoreError> {
        match std::fs::read(&self.path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(PoolStoreError::Io(format!(
                "read {}: {e}",
                self.path.display()
            ))),
        }
    }
}

/// What a restore put back — the receipt [`super::pool::WorkerPool::
/// with_store`] exposes via `restore_report()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RestoreReport {
    /// Queued jobs restored as queued.
    pub queued_restored: usize,
    /// In-flight jobs requeued as immediately due (attempts preserved).
    pub in_flight_requeued: usize,
    /// Dead-letter entries restored to the dead-letter lane.
    pub dead_letters_restored: usize,
}

/// One queued job in a snapshot.
#[derive(Debug, Clone)]
pub(crate) struct QueuedSnapshot {
    pub(crate) envelope_bytes: Vec<u8>,
    pub(crate) ready_at_ms: u64,
}

/// One in-flight reservation in a snapshot.
#[derive(Debug, Clone)]
pub(crate) struct InFlightSnapshot {
    pub(crate) envelope_bytes: Vec<u8>,
    pub(crate) attempt: u8,
    pub(crate) worker_name: String,
}

/// One dead-letter entry in a snapshot.
#[derive(Debug, Clone)]
pub(crate) struct DeadSnapshot {
    pub(crate) envelope_bytes: Vec<u8>,
    pub(crate) failed_at_unix_seconds: u64,
    pub(crate) why: DeadLetterWhy,
}

/// The pool's whole delivery state, serialised over canonical bytes
/// (envelopes ride as their own canonical form; dedupe keys are
/// re-derived from envelope meta on restore, so the snapshot cannot drift
/// from the envelopes it carries).
#[derive(Debug, Clone, Default)]
pub(crate) struct PoolSnapshot {
    pub(crate) queued: Vec<QueuedSnapshot>,
    pub(crate) in_flight: Vec<InFlightSnapshot>,
    pub(crate) dead: Vec<DeadSnapshot>,
    pub(crate) dispatches: u64,
    pub(crate) completed: u64,
    pub(crate) dead_lettered: u64,
    pub(crate) duplicates_suppressed: u64,
    pub(crate) events_dropped: u64,
}

impl PoolSnapshot {
    /// Serialise (magic + version + fields + FNV-1a-64 integrity trailer,
    /// the same corruption-detection class as the envelope codec).
    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(SNAPSHOT_MAGIC);
        out.push(SNAPSHOT_VERSION);
        put_u32(&mut out, self.queued.len() as u32);
        for q in &self.queued {
            put_block(&mut out, &q.envelope_bytes);
            put_u64(&mut out, q.ready_at_ms);
        }
        put_u32(&mut out, self.in_flight.len() as u32);
        for f in &self.in_flight {
            put_block(&mut out, &f.envelope_bytes);
            out.push(f.attempt);
            put_block(&mut out, f.worker_name.as_bytes());
        }
        put_u32(&mut out, self.dead.len() as u32);
        for d in &self.dead {
            put_block(&mut out, &d.envelope_bytes);
            put_u64(&mut out, d.failed_at_unix_seconds);
            put_why(&mut out, &d.why);
        }
        put_u64(&mut out, self.dispatches);
        put_u64(&mut out, self.completed);
        put_u64(&mut out, self.dead_lettered);
        put_u64(&mut out, self.duplicates_suppressed);
        put_u64(&mut out, self.events_dropped);
        let digest = fnv1a64(&out);
        put_u64(&mut out, digest);
        out
    }

    /// Decode — fail closed on magic, version, caps, integrity, trailing
    /// bytes, or an undecodable envelope.
    ///
    /// # Errors
    /// [`PoolStoreError::Corrupt`].
    pub(crate) fn from_bytes(bytes: &[u8]) -> Result<Self, PoolStoreError> {
        if bytes.len() < 8 {
            return Err(PoolStoreError::Corrupt(format!(
                "snapshot too short ({} bytes)",
                bytes.len()
            )));
        }
        let split = bytes.len() - 8;
        let (record, trailer) = (&bytes[..split], &bytes[split..]);
        let mut want = [0u8; 8];
        want.copy_from_slice(trailer);
        if fnv1a64(record) != u64::from_be_bytes(want) {
            return Err(PoolStoreError::Corrupt(
                "snapshot integrity trailer mismatch".to_string(),
            ));
        }
        let mut cur = Canon::new(record);
        let magic = cur.block(4)?;
        if magic != SNAPSHOT_MAGIC.as_slice() {
            return Err(PoolStoreError::Corrupt("bad snapshot magic".to_string()));
        }
        let version = cur.u8()?;
        if version != SNAPSHOT_VERSION {
            return Err(PoolStoreError::Corrupt(format!(
                "unsupported snapshot version {version}"
            )));
        }
        let mut queued = Vec::new();
        for _ in 0..cur.u32()? {
            let envelope_bytes = cur.block_capped(SNAPSHOT_ENVELOPE_MAX)?.to_vec();
            let ready_at_ms = cur.u64()?;
            queued.push(QueuedSnapshot {
                envelope_bytes,
                ready_at_ms,
            });
        }
        let mut in_flight = Vec::new();
        for _ in 0..cur.u32()? {
            let envelope_bytes = cur.block_capped(SNAPSHOT_ENVELOPE_MAX)?.to_vec();
            let attempt = cur.u8()?;
            let name = cur.block_capped(SNAPSHOT_STRING_MAX)?;
            let worker_name = String::from_utf8(name.to_vec())
                .map_err(|_| PoolStoreError::Corrupt("worker name not utf-8".to_string()))?;
            in_flight.push(InFlightSnapshot {
                envelope_bytes,
                attempt,
                worker_name,
            });
        }
        let mut dead = Vec::new();
        for _ in 0..cur.u32()? {
            let envelope_bytes = cur.block_capped(SNAPSHOT_ENVELOPE_MAX)?.to_vec();
            let failed_at_unix_seconds = cur.u64()?;
            let why = read_why(&mut cur)?;
            dead.push(DeadSnapshot {
                envelope_bytes,
                failed_at_unix_seconds,
                why,
            });
        }
        let snap = Self {
            queued,
            in_flight,
            dead,
            dispatches: cur.u64()?,
            completed: cur.u64()?,
            dead_lettered: cur.u64()?,
            duplicates_suppressed: cur.u64()?,
            events_dropped: cur.u64()?,
        };
        cur.exact()?;
        Ok(snap)
    }

    /// Decode one envelope carried in the snapshot.
    ///
    /// # Errors
    /// [`PoolStoreError::Corrupt`] when the envelope's own canonical form
    /// rejects.
    pub(crate) fn decode_envelope(bytes: &[u8]) -> Result<JobEnvelope, PoolStoreError> {
        JobEnvelope::from_canonical_bytes(bytes)
            .map_err(|e| PoolStoreError::Corrupt(format!("snapshot envelope: {e}")))
    }
}

/// Serialise a dead-letter reason (tag + payload).
fn put_why(out: &mut Vec<u8>, why: &DeadLetterWhy) {
    let before = out.len();
    match why {
        DeadLetterWhy::Terminal { reason } => {
            out.push(0);
            put_block(out, reason.as_bytes());
        }
        DeadLetterWhy::DeadlineExceeded {
            deadline_unix_seconds,
        } => {
            out.push(1);
            put_u64(out, *deadline_unix_seconds);
        }
        DeadLetterWhy::AttemptsExhausted { attempts } => {
            out.push(2);
            out.push(*attempts);
        }
    }
    // Postcondition: every arm writes at least the tag byte.
    debug_assert!(out.len() > before, "put_why must append at least a tag");
}

/// Decode a dead-letter reason written by [`put_why`].
fn read_why(cur: &mut Canon<'_>) -> Result<DeadLetterWhy, PoolStoreError> {
    match cur.u8()? {
        0 => {
            let raw = cur.block_capped(SNAPSHOT_STRING_MAX)?;
            let reason = String::from_utf8(raw.to_vec())
                .map_err(|_| PoolStoreError::Corrupt("dead-letter reason not utf-8".to_string()))?;
            Ok(DeadLetterWhy::Terminal { reason })
        }
        1 => Ok(DeadLetterWhy::DeadlineExceeded {
            deadline_unix_seconds: cur.u64()?,
        }),
        2 => Ok(DeadLetterWhy::AttemptsExhausted {
            attempts: cur.u8()?,
        }),
        tag => Err(PoolStoreError::Corrupt(format!(
            "unknown dead-letter tag {tag}"
        ))),
    }
}

/// FNV-1a-64 (the envelope codec's corruption-detection class, mirrored —
/// accidental corruption at rest decodes as a typed reject; adversarial
/// tamper of a job body still faces the envelope's AEAD seal).
fn fnv1a64(bytes: &[u8]) -> u64 {
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    let mut hash = OFFSET;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    // FNV-1a specification anchor: the hash of the empty input is the
    // offset basis itself.
    debug_assert!(
        !bytes.is_empty() || hash == OFFSET,
        "FNV-1a of empty input must be the offset basis"
    );
    hash
}
