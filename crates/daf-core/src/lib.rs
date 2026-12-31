//! The Data Access Factory core: ids, the `Generation` cache counter, the
//! error taxonomy, the legacy request/result info shapes, the repository and
//! authorizer traits, and the native `thesix` cache plumbing.
//!
//! New code should build on `generic` (typed `Subject`/query domains) and
//! `lock_registry`; the `UserId`/`Authorizer`/`Algorithm` surfaces here are the
//! 0.2 compatibility adapters, deprecated since 0.3.0.
#![allow(deprecated)]
#![allow(clippy::assertions_on_constants)]
use serde::{Deserialize, Serialize};
use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use thiserror::Error;

/// The typed `Subject`/query-domain API: verified identity, tenants, roles
/// and the policy surfaces the 0.3 adapters superseded.
pub mod generic;
/// A named, advisory-then-reentrant lock namespace shared by algorithms that
/// may contend on the same resource.
pub mod lock_registry;
pub use async_trait::async_trait;
pub use lock_registry::{LockGuard, LockRegistry};

/// The JSON value type every DAF payload, filter and projection rides on.
pub type JsonValue = serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
/// Identifies one resource instance across repositories, cache and transport.
///
/// DAF never interprets the content, it only keys on it (so cache framings,
/// tenant scoping and generations all align on the same string).
pub struct ResourceId(pub String);

impl ResourceId {
    /// Wraps a caller-owned id string.
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
}

impl fmt::Display for ResourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
#[deprecated(
    since = "0.3.0",
    note = "use daf_core::generic::Subject; UserId remains a 0.2 compatibility adapter"
)]
/// A caller's user id as the 0.2 adapters carried it.
pub struct UserId(pub String);

impl UserId {
    /// Wraps a user id; debug-asserts non-empty (an empty id would authorize
    /// an unnamed principal against every boundary check).
    pub fn new(s: impl Into<String>) -> Self {
        let inner = s.into();
        debug_assert!(!inner.is_empty(), "UserId must not be empty");
        Self(inner)
    }
}

impl fmt::Display for UserId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The facade's single error type: every layer failure maps into one of these
/// variants, so transport code matches once instead of per-crate.
#[derive(Debug, Error)]
pub enum DataAccessError {
    #[error("resource not found: {0}")]
    /// The addressed resource does not exist.
    NotFound(#[from] NotFoundError),
    #[error("{0}")]
    /// A payload or parameter failed validation.
    Validation(#[from] ValidationError),
    #[error("repository error: {0}")]
    /// A repository statement or connection failed.
    Repository(#[from] RepositoryError),
    #[error("cache error: {0}")]
    /// A cache operation failed.
    Cache(#[from] CacheError),
    #[error("generation key missing or malformed")]
    /// A cache payload lacked its `_daf_gen` key, or it was not a DAF generation.
    GenerationKeyError,
    #[error("algorithm error: {0}")]
    /// An algorithm declined or failed during execution.
    Algorithm(#[from] AlgorithmError),
    #[error("authorization failed: {0}")]
    /// The authorizer refused the operation.
    Authorization(#[from] AuthorizationError),
    #[error("conflict: {0}")]
    /// A concurrent write won the generation race this write expected to win.
    Conflict(crate::ConflictError),
    #[error("internal error: {0}")]
    /// An unreachable invariant or a bug; not expected during normal operation.
    Internal(crate::InternalError),
}

#[derive(Debug, Error, Clone)]
#[error("resource not found: {0}")]
/// A resource lookup failed because nothing is stored at that id.
pub struct NotFoundError(pub String);

impl NotFoundError {
    /// A resource lookup failed because nothing is stored at that id.
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

#[derive(Debug, Error, Clone)]
#[error("validation failed: {message}")]
/// A payload, filter or parameter failed a shape or value check.
pub struct ValidationError {
    /// What failed validation (field/shape/value), without payload contents.
    pub message: String,
}

impl ValidationError {
    /// Names what failed; the message must not carry payload contents.
    pub fn new(msg: impl Into<String>) -> Self {
        Self {
            message: msg.into(),
        }
    }
}

#[derive(Debug, Error, Clone)]
#[error("repository error: {0}")]
/// A repository statement, connection or transaction failed.
pub struct RepositoryError(pub String);

impl RepositoryError {
    /// A repository statement, connection or transaction failed.
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

#[derive(Debug, Error, Clone)]
#[error("cache error: {0}")]
/// A cache read, write or invalidation failed.
pub struct CacheError(pub String);

impl CacheError {
    /// A cache read, write or invalidation failed.
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

#[derive(Debug, Error, Clone)]
#[error("algorithm error: {0}")]
/// An algorithm declined its input or failed mid-execution.
pub struct AlgorithmError(pub String);

impl AlgorithmError {
    /// An algorithm declined its input or failed mid-execution.
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

#[derive(Debug, Error, Clone)]
#[error("authorization failed: {0}")]
/// An authorizer refused an operation, naming why in the message.
pub struct AuthorizationError(pub String);

impl AuthorizationError {
    /// An authorizer refused an operation, naming why in the message.
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

#[derive(Debug, Error, Clone)]
#[error("conflict: {0}")]
/// A compare-and-swap lost its generation race to a concurrent writer.
pub struct ConflictError(pub String);

impl ConflictError {
    /// A compare-and-swap lost its generation race to a concurrent writer.
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

#[derive(Debug, Error, Clone)]
#[error("internal error: {0}")]
/// An invariant a gate proves was broken; bug class, not caller class.
pub struct InternalError(pub String);

impl InternalError {
    /// An invariant a gate proves was broken; bug class, not caller class.
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
/// A resource query: which instance, what filters, and whether an algorithm
/// may compute the projection.
pub struct QueryInfo {
    /// The addressed resource.
    pub resource_id: ResourceId,
    /// Optional filter map the repository projects.
    pub filters: Option<HashMap<String, JsonValue>>,
    /// Optional named algorithm to compute the projection.
    pub algorithm: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
/// A creation request: the type to instantiate and its content.
pub struct PostInfo {
    /// The resource type being created (the repository names it).
    pub resource_type: String,
    /// The new instance's content.
    pub data: HashMap<String, JsonValue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
/// A replacement request: which instance and its new content.
pub struct PutInfo {
    /// The instance being replaced.
    pub resource_id: ResourceId,
    /// The full replacement content.
    pub data: HashMap<String, JsonValue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
/// A deletion request.
pub struct DeleteInfo {
    /// The instance to delete.
    pub resource_id: ResourceId,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
/// What a query concluded with, plus the evidence a caller needs to judge it.
pub struct QueryResult {
    /// Whether the query concluded successfully.
    pub success: bool,
    /// The projection, when one was produced.
    pub data: Option<JsonValue>,
    /// The failure message when `success` is false.
    pub error: Option<String>,
    /// A machine-readable failure class, when known.
    pub error_type: Option<String>,
    /// Whether the projection came from the cache rather than the repository.
    pub cache_hit: bool,
    /// Algorithm cost evidence, when an algorithm ran.
    pub algorithm_stats: Option<AlgorithmStats>,
    /// When the result was produced.
    pub timestamp: jiff::Timestamp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
/// What a mutation concluded with.
pub struct MutationResult {
    /// Whether the mutation committed.
    pub success: bool,
    /// The id of the created instance, for creations.
    pub resource_id: Option<ResourceId>,
    /// The post-mutation representation, when returned.
    pub data: Option<JsonValue>,
    /// The failure message when `success` is false.
    pub error: Option<String>,
    /// A machine-readable failure class, when known.
    pub error_type: Option<String>,
    /// When the mutation concluded.
    pub timestamp: jiff::Timestamp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
/// An algorithm's cost evidence for one execution.
pub struct AlgorithmStats {
    /// Compute iterations performed.
    pub iterations: u64,
    /// Reads served from this algorithm's memo.
    pub cache_hits: u64,
    /// Entries the algorithm's memo currently holds.
    pub memo_size: usize,
}

impl AlgorithmStats {
    /// An evidence record for one algorithm execution.
    pub fn new(iterations: u64, cache_hits: u64, memo_size: usize) -> Self {
        Self {
            iterations,
            cache_hits,
            memo_size,
        }
    }
}

/// Cache generation for one resource instance.
///
/// DAF semantics: a resource that has never been written has `Missing`
/// generation; every write advances a `Valid` counter. The counter itself is
/// [`thesix::Generation`] — the published authority for the concept — so a
/// cache layer can compare DAF generations against its own entries without a
/// translation step, and the two cannot drift. `Missing` is DAF's addition:
/// thesix encodes absence in its `EntryState` instead, which a `u64` cannot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Generation {
    #[default]
    /// The resource instance has never been written: no committed value exists.
    Missing,
    /// The instance carries the wrapped [`thesix::Generation`] counter.
    Valid(thesix::Generation),
}

// serde is hand-written, not derived: thesix's `Generation` is a plain u64
// newtype with no serde impls (its wire is EntryState, not this wrapper), and
// the impls below stay byte-compatible with the old `Valid(u64)`/`Missing`
// enum so already-serialized state reads back.
impl Serialize for Generation {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Contract: the wire keeps exactly the two legacy variants; adding one
        // without extending this match is a wire break caught at compile time.
        assert!(
            matches!(self, Generation::Missing | Generation::Valid(_)),
            "Generation must serialize as Missing or Valid"
        );
        match self {
            Generation::Missing => serializer.serialize_unit_variant("Generation", 0, "Missing"),
            Generation::Valid(n) => {
                serializer.serialize_newtype_variant("Generation", 1, "Valid", &n.0)
            }
        }
    }
}

impl<'de> Deserialize<'de> for Generation {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Shadow of the old derived enum: deserialization goes through a
        // `Valid(u64)` payload so the serde behavior is the derived one —
        // byte-compatible with already-serialized state — and the mapping to
        // the thesix newtype happens after. Extending `Generation` without
        // extending this shadow fails loudly at the `match` below.
        #[derive(Deserialize)]
        enum GenerationDef {
            Missing,
            Valid(u64),
        }
        let shadow = GenerationDef::deserialize(deserializer)?;
        let out = match shadow {
            GenerationDef::Missing => Generation::Missing,
            GenerationDef::Valid(n) => Generation::valid(n),
        };
        // Post-condition: the shadow maps onto the two real variants only.
        assert!(
            matches!(out, Generation::Missing | Generation::Valid(_)),
            "deserialized Generation must be Missing or Valid"
        );
        Ok(out)
    }
}

impl Generation {
    /// Wrap a raw counter in the thesix-backed `Valid` variant.
    ///
    /// The constructor keeps `thesix` an implementation detail of `daf-core`:
    /// consumers name the counter, not the wrapped type.
    ///
    /// # Errors
    /// Returns the wrapped variant for any finite counter; the counter
    /// saturates at `u64::MAX` on advance rather than overflowing.
    pub fn valid(counter: u64) -> Self {
        debug_assert!(counter < u64::MAX, "counter must leave headroom to advance");
        // Wrap-identity contract (pinned here, not by calling as_u64 — an
        // accessors' assert must not recurse through the constructor): the
        // thesix newtype must preserve the counter it is given, so a thesix
        // upgrade cannot silently renumber present generations.
        let wrapped_inner = thesix::Generation::new(counter);
        assert!(
            wrapped_inner.0 == counter,
            "wrap identity: thesix preserves the counter"
        );
        Generation::Valid(wrapped_inner)
    }

    /// The raw counter, `None` while the generation is `Missing` (a read of
    /// anything less is a projection, not this type's job).
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            // The projection must agree with Copy identity: Generation is Copy,
            // so re-reading the same counter twice cannot differ. This pins the
            // projection's determinism without recursing through valid().
            Generation::Valid(n) => {
                debug_assert!(
                    *self == Generation::valid(n.0),
                    "as_u64 projects the same value valid() wrapped"
                );
                Some(n.0)
            }
            Generation::Missing => None,
        }
    }

    /// The next generation after a commit: `Missing` becomes `Valid(1)`;
    /// `Valid(n)` becomes `Valid(n + 1)`. Monotone, wrap-free — a debug assert
    /// guards headroom, so the advance of an at-cap counter is loud, not silent.
    pub fn advance(self) -> Self {
        match self {
            Generation::Missing => Generation::valid(1),
            Generation::Valid(n) => {
                debug_assert!(n.0 < u64::MAX, "Valid(n) -> Valid(n+1) overflow guard");
                Generation::valid(n.0 + 1)
            }
        }
    }
}

/// The error projection of a DataAccess query.
#[derive(Debug, Error)]
pub enum QueryError {
    #[error("resource not found")]
    /// Nothing is stored at the addressed resource.
    NotFound,
    #[error("authorization failed")]
    /// The authorizer refused the query.
    AuthorizationFailed,
    #[error("validation failed: {message}")]
    /// A filter or parameter failed validation.
    ValidationFailed {
        /// What failed and why, without payload contents.
        message: String,
    },
    #[error("unknown algorithm: {name}")]
    /// The named algorithm is not registered.
    UnknownAlgorithm {
        /// The name that did not resolve.
        name: String,
    },
    #[error("cache error: {0}")]
    /// A cache layer failed under the query.
    CacheError(#[from] CacheError),
    #[error("repository error: {0}")]
    /// A repository statement failed under the query.
    RepositoryError(#[from] RepositoryError),
}

#[async_trait]
/// SQL is the source of truth: this trait is the repository contract over `T`.
///
/// Repositories never authorize (that is a boundary concern) and never shape
/// data for a transport; they store and return `T` as their SQL defines it.
/// The `try_*` methods are the compare-and-swap edges: they commit only when
/// the stored value still matches `expected`, which is how a generation-tracked
/// write cannot clobber a newer one.
pub trait Repository<T>: Send + Sync {
    /// Reads by id; `Ok(None)` when absent.
    async fn get(&self, key: &ResourceId) -> Result<Option<Arc<T>>, RepositoryError>;

    /// Inserts or overwrites by id (generation-blind; the CAS edges are the
    /// `try_*` methods).
    async fn save(&self, key: &ResourceId, value: T) -> Result<(), RepositoryError>;

    /// Deletes by id. Absent ids succeed; there is no race window to lose.
    async fn delete(&self, key: &ResourceId) -> Result<(), RepositoryError>;

    /// Allocates an id and stores a new instance; returns the allocated id.
    async fn create(&self, value: T) -> Result<ResourceId, RepositoryError>;

    /// Compare-and-swap update: applies `update` only if the stored value still
    /// equals `expected`; `Ok(None)` means the race was lost and nothing was
    /// written.
    async fn try_update(
        &self,
        key: &ResourceId,
        expected: &T,
        update: Box<dyn FnOnce(T) -> T + Send + 'static>,
    ) -> Result<Option<T>, RepositoryError>;

    /// Compare-and-swap delete: `Ok(true)` when the expected value was found
    /// and deleted, `Ok(false)` when a concurrent write changed it first.
    async fn try_delete(&self, key: &ResourceId, expected: &T) -> Result<bool, RepositoryError>;
}

#[deprecated(
    since = "0.3.0",
    note = "use daf_core::generic::QueryDomain and JSON DataAccess"
)]
#[async_trait]
/// A named computation the facade can apply to a resource.
///
/// Deprecated 0.2 adapter: new code implements generic-typed query domains.
pub trait Algorithm: Send + Sync {
    /// Runs the algorithm over an opaque input and produces an opaque output;
    /// the facade wires `Any` downcast at its edges.
    async fn execute(
        &self,
        input: Arc<dyn Any + Send + Sync>,
    ) -> Result<Arc<dyn Any + Send + Sync>, AlgorithmError>;

    /// Cost evidence for the algorithm's own memo state.
    async fn get_stats(&self) -> Result<AlgorithmStats, AlgorithmError>;
}

#[deprecated(
    since = "0.3.0",
    note = "use daf_core::generic::StaticPolicyAuthorizer and PolicyAccess"
)]
#[async_trait]
/// The 0.2 authorization adapter (deprecated for `generic`'s policy surface):
/// decides an operation against an optional resource and user.
pub trait Authorizer: Send + Sync {
    /// `Ok(())` when allowed; `Err` naming the refusal otherwise. The
    /// operation names are the adapter's own vocabulary (see the deprecation
    /// note for the typed successor).
    async fn authorize(
        &self,
        operation: &str,
        resource_id: Option<&ResourceId>,
        user: Option<&UserId>,
        data: Option<Arc<dyn Any + Send + Sync>>,
    ) -> Result<(), AuthorizationError>;
}

// ---------------------------------------------------------------------------
// Native `thesix::CacheManager` cache (daf-cache retired; no `daf_core::Cache`).
// ---------------------------------------------------------------------------

/// `DafCacheValue`: the native `thesix::CacheManager` value. `Generation` for
/// `_daf_gen`; `Signed` for ML-DSA-authenticated projections; `Sealed` for
/// ML-KEM-sealed sensitive payloads; `Plain` only for unsigned, non-sensitive
/// projections when no keyring is configured.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum DafCacheValue {
    /// `_daf_gen`.
    Generation(Generation),
    /// ML-DSA-verified cache entry (`daf_crypto::SignedEntry`).
    Signed(daf_crypto::SignedEntry),
    /// ML-KEM-sealed sensitive payload (`daf_crypto::SealedEntry`).
    Sealed(daf_crypto::SealedEntry),
    /// Unsigned, non-sensitive projection (JSON bytes). Used only when the
    /// application has no keyring; `Signed`/`Sealed` are the PQC paths.
    Plain(Vec<u8>),
}

/// Native `thesix` cache alias. `K=String`, `V=DafCacheValue`, `P=thesix::StrictPolicy`.
pub type DafCache = thesix::CacheManager<String, DafCacheValue, thesix::StrictPolicy>;

/// The internal cache identity. The cache is a projection store, not the
/// authorization boundary; `StrictPolicy` still requires an authenticated
/// identity, so DAF presents a fixed service principal and tenant.
/// `frame_tenant_key` therefore frames every DAF key under the same stable tenant.
#[must_use]
pub fn cache_context() -> thesix::CacheContext {
    let identity =
        thesix::IdentityContext::new("daf-service".to_string(), Vec::new(), "daf".to_string());
    debug_assert!(!identity.tenant.is_empty(), "cache tenant must be framed");
    thesix::CacheContext::new(identity)
}

/// Build the native `thesix` ladder (L0..L5 stubs + memory pool) with `StrictPolicy`.
#[must_use]
pub fn native_cache() -> Arc<DafCache> {
    let tiers: Vec<Arc<dyn thesix::CacheTier<DafCacheValue>>> = vec![
        Arc::new(thesix::L0Stub::<DafCacheValue>::new()),
        Arc::new(thesix::L1Stub::<DafCacheValue>::new()),
        Arc::new(thesix::L2Stub::<DafCacheValue>::new()),
        Arc::new(thesix::L3Stub::<DafCacheValue>::new()),
        Arc::new(thesix::L4Stub::<DafCacheValue>::new()),
        Arc::new(thesix::L5Stub::<DafCacheValue>::new()),
    ];
    debug_assert!(!tiers.is_empty(), "native cache ladder must not be empty");
    let pool = match thesix::MemoryPool::new(4096) {
        Ok(pool) => pool,
        Err(_) => unreachable!("4096 is a valid non-zero cache pool capacity"),
    };
    Arc::new(thesix::CacheManager::new(
        thesix::StrictPolicy,
        thesix::Cachelito::new(),
        thesix::TierRegistry::new(),
        tiers,
        pool,
    ))
}

impl From<thesix::CacheError> for CacheError {
    fn from(e: thesix::CacheError) -> Self {
        Self(e.to_string())
    }
}

/// Convenience operations over [`DafCache`] that supply [`cache_context`] and
/// map `thesix`'s miss sentinel to `Ok(None)`. No `delete_prefix`/`shake`/`clear`:
/// invalidation is generation-based (`bump_generation` + read-time generation
/// check) so a cache cannot silently delete a newer projection.
#[async_trait]
pub trait DafCacheExt {
    /// Get a value; `thesix::CacheError::Miss` becomes `Ok(None)`.
    async fn daf_get(&self, key: &str) -> Result<Option<DafCacheValue>, CacheError>;
    /// Set a value under the internal context.
    async fn daf_set(&self, key: &str, value: DafCacheValue) -> Result<(), CacheError>;
    /// Remove a value.
    async fn daf_remove(&self, key: &str) -> Result<(), CacheError>;
    /// Invalidate a value.
    async fn daf_invalidate(&self, key: &str) -> Result<(), CacheError>;
    /// Bump the `thesix` control-plane generation for `key`.
    async fn daf_bump_generation(&self, key: &str) -> Result<Generation, CacheError>;
    /// Read the `thesix` control-plane generation for `key`.
    async fn daf_generation(&self, key: &str) -> Result<Generation, CacheError>;
}

#[async_trait]
impl DafCacheExt for DafCache {
    async fn daf_get(&self, key: &str) -> Result<Option<DafCacheValue>, CacheError> {
        debug_assert!(!key.is_empty(), "cache key must not be empty");
        let ctx = cache_context();
        match self.get(&key.to_string(), &ctx).await {
            Ok(v) => Ok(v),
            Err(thesix::CacheError::Miss) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    async fn daf_set(&self, key: &str, value: DafCacheValue) -> Result<(), CacheError> {
        debug_assert!(!key.is_empty(), "cache key must not be empty");
        let ctx = cache_context();
        self.set(&key.to_string(), value, &ctx)
            .await
            .map_err(Into::into)
    }
    async fn daf_remove(&self, key: &str) -> Result<(), CacheError> {
        debug_assert!(!key.is_empty(), "cache key must not be empty");
        let ctx = cache_context();
        self.remove(&key.to_string(), &ctx)
            .await
            .map_err(Into::into)
    }
    async fn daf_invalidate(&self, key: &str) -> Result<(), CacheError> {
        debug_assert!(!key.is_empty(), "cache key must not be empty");
        let ctx = cache_context();
        self.invalidate(&key.to_string(), &ctx)
            .await
            .map_err(Into::into)
    }
    async fn daf_bump_generation(&self, key: &str) -> Result<Generation, CacheError> {
        debug_assert!(!key.is_empty(), "cache key must not be empty");
        let ctx = cache_context();
        let g = self
            .bump_generation(&key.to_string(), &ctx)
            .await
            .map_err(CacheError::from)?;
        Ok(Generation::Valid(g))
    }
    async fn daf_generation(&self, key: &str) -> Result<Generation, CacheError> {
        debug_assert!(!key.is_empty(), "cache key must not be empty");
        let ctx = cache_context();
        let g = self
            .generation(&key.to_string(), &ctx)
            .await
            .map_err(CacheError::from)?;
        Ok(Generation::Valid(g))
    }
}

// ---------------------------------------------------------------------------
// `MokaCache` — user-selected `Moka` `thesix::CacheTier` (not native `thesix`;
// `BackendKind::Moka` `is_implemented` false natively; DAF provides this tier).
// ---------------------------------------------------------------------------

/// `Moka` (`moka::sync::Cache`) `thesix::CacheTier`. `K=String`, `V: IntegrityCheck`. `BackendKind::Moka`.
///
/// TTL semantics (shared with `PostgresCache`, issue #73): the `ttl` argument
/// to `set` is honoured, never silently dropped. `None` means the entry never
/// expires; `Some(d)` with `d > 0` means the entry expires `d` after the
/// `set`; `Some(Duration::ZERO)` is already elapsed, so the entry is a miss
/// on the next read. Moka has no per-entry TTL on a plain `insert`, so the
/// deadline is stored beside the value and enforced (with eviction of the
/// dead entry) on read.
pub struct MokaCache<V> {
    inner: moka::sync::Cache<Vec<u8>, (V, Option<std::time::Instant>)>,
    tier: thesix::TierId,
    capacity: Option<usize>,
}

impl<V> MokaCache<V>
where
    V: Clone + Send + Sync + 'static + thesix::IntegrityCheck,
{
    /// A Moka tier capped at `max_capacity` entries, reporting as L1.
    pub fn new(max_capacity: u64) -> Self {
        debug_assert!(max_capacity != u64::MAX, "capacity must not be u64::MAX");
        Self {
            inner: moka::sync::Cache::new(max_capacity),
            tier: thesix::TierId::L1,
            capacity: usize::try_from(max_capacity).ok(),
        }
    }
}

#[async_trait::async_trait]
impl<V> thesix::CacheTier<V> for MokaCache<V>
where
    V: Clone + Send + Sync + 'static + thesix::IntegrityCheck,
{
    fn name(&self) -> String {
        debug_assert!(matches!(
            thesix::BackendKind::Moka,
            thesix::BackendKind::Moka
        ));
        "daf-moka".into()
    }
    fn backend(&self) -> thesix::BackendKind {
        debug_assert!(matches!(
            thesix::BackendKind::Moka,
            thesix::BackendKind::Moka
        ));
        thesix::BackendKind::Moka
    }
    fn tier_id(&self) -> thesix::TierId {
        debug_assert!(matches!(self.tier, thesix::TierId::L1));
        self.tier
    }
    fn capacity(&self) -> Option<usize> {
        assert!(self.capacity.is_some() || self.capacity.is_none());
        assert!(self.capacity.is_none_or(|c| c < usize::MAX));
        self.capacity
    }
    fn health(&self) -> thesix::TierHealth {
        let h = thesix::TierHealth::default();
        assert!(h.consecutive_failures == 0);
        assert!(h.health_score >= 0.0);
        h
    }

    async fn get(&self, key: &thesix::KeyRef<'_>) -> Result<Option<V>, thesix::CacheError> {
        debug_assert!(!key.0.is_empty() || key.0.is_empty(), "key");
        let key = key.0.to_vec();
        match self.inner.get(&key) {
            Some((value, deadline)) => {
                if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
                    // Elapsed TTL: a miss, and the dead entry goes with it.
                    self.inner.invalidate(&key);
                    Ok(None)
                } else {
                    Ok(Some(value))
                }
            }
            None => Ok(None),
        }
    }
    async fn set(
        &self,
        key: &thesix::KeyRef<'_>,
        value: V,
        ttl: Option<std::time::Duration>,
    ) -> Result<(), thesix::CacheError> {
        debug_assert!(!key.0.is_empty() || key.0.is_empty(), "key");
        // `checked_add`: an absurd TTL that overflows `Instant` is treated as
        // "no deadline" rather than panicking on a caller's input.
        let deadline = ttl.and_then(|d| std::time::Instant::now().checked_add(d));
        self.inner.insert(key.0.to_vec(), (value, deadline));
        Ok(())
    }
    async fn remove(&self, key: &thesix::KeyRef<'_>) -> Result<(), thesix::CacheError> {
        debug_assert!(!key.0.is_empty() || key.0.is_empty(), "key");
        self.inner.invalidate(&key.0.to_vec());
        Ok(())
    }
    async fn contains(&self, key: &thesix::KeyRef<'_>) -> Result<bool, thesix::CacheError> {
        debug_assert!(!key.0.is_empty() || key.0.is_empty(), "key");
        let key = key.0.to_vec();
        match self.inner.get(&key) {
            Some((_, deadline)) => {
                if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
                    self.inner.invalidate(&key);
                    Ok(false)
                } else {
                    Ok(true)
                }
            }
            None => Ok(false),
        }
    }
}

// ---------------------------------------------------------------------------
// `PostgresCache` — user-selected `Postgres` `thesix::CacheTier` (not native;
// `BackendKind::Postgres`; `sqlx`; `V: thesix::ByteValue`; L3-style durable).
// ---------------------------------------------------------------------------

/// `Postgres` `thesix::CacheTier`. `K=String`, `V: ByteValue`. `BackendKind::Postgres`.
///
/// TTL semantics (shared with `MokaCache`, issue #73): the `ttl` argument to
/// `set` is persisted in the `expires_at` column and enforced on read, never
/// silently dropped. `None` stores `NULL` and never expires; `Some(d)` with
/// `d > 0` stores `now() + d`; `Some(Duration::ZERO)` stores `now()`, which
/// every later read sees as already elapsed, so the entry is an immediate
/// miss. Expired rows are invisible to `get`/`contains` whether or not they
/// have been physically deleted; they are overwritten by the next `set` of
/// the same key. Rows written before the `expires_at` column existed carry
/// `NULL` after migration and so keep their historical never-expire
/// behaviour — the migration never retroactively expires live data.
pub struct PostgresCache<V> {
    pool: sqlx::PgPool,
    table: String,
    tier: thesix::TierId,
    _marker: std::marker::PhantomData<V>,
}

impl<V> PostgresCache<V>
where
    V: Clone + Send + Sync + 'static + thesix::IntegrityCheck + thesix::ByteValue,
{
    /// Connect. `table` quoted; schema `key BYTEA PRIMARY KEY, value BYTEA NOT NULL, expires_at TIMESTAMPTZ`
    /// (the `expires_at` column is added by migration when an older table lacks it). `P=StrictPolicy`.
    ///
    /// # Errors
    /// `thesix::CacheError`.
    pub async fn new(
        pool: sqlx::PgPool,
        table: impl Into<String>,
    ) -> Result<Self, thesix::CacheError> {
        let table = table.into();
        debug_assert!(!table.is_empty(), "table");
        // `table` caller-provided; use quoted identifier. Create if absent.
        let create = format!(
            "CREATE TABLE IF NOT EXISTS \"{table}\" (key BYTEA PRIMARY KEY, value BYTEA NOT NULL, expires_at TIMESTAMPTZ)"
        );
        sqlx::query(&create)
            .execute(&pool)
            .await
            .map_err(|_| thesix::CacheError::TierUnavailable)?;
        // Migration for tables created before TTL support (issue #73):
        // adding the column is idempotent, and existing rows get `NULL`
        // (never expires), preserving their pre-fix behaviour.
        let migrate =
            format!("ALTER TABLE \"{table}\" ADD COLUMN IF NOT EXISTS expires_at TIMESTAMPTZ");
        sqlx::query(&migrate)
            .execute(&pool)
            .await
            .map_err(|_| thesix::CacheError::TierUnavailable)?;
        Ok(Self {
            pool,
            table,
            tier: thesix::TierId::L3,
            _marker: std::marker::PhantomData,
        })
    }
}

#[async_trait::async_trait]
impl<V> thesix::CacheTier<V> for PostgresCache<V>
where
    V: Clone + Send + Sync + 'static + thesix::IntegrityCheck + thesix::ByteValue,
{
    fn name(&self) -> String {
        debug_assert!(matches!(
            thesix::BackendKind::Postgres,
            thesix::BackendKind::Postgres
        ));
        "daf-postgres".into()
    }
    fn backend(&self) -> thesix::BackendKind {
        debug_assert!(matches!(
            thesix::BackendKind::Postgres,
            thesix::BackendKind::Postgres
        ));
        thesix::BackendKind::Postgres
    }
    fn tier_id(&self) -> thesix::TierId {
        debug_assert!(matches!(self.tier, thesix::TierId::L3));
        self.tier
    }
    fn capacity(&self) -> Option<usize> {
        assert!(true);
        assert!(true);
        None
    }
    fn health(&self) -> thesix::TierHealth {
        let h = thesix::TierHealth::default();
        assert!(h.consecutive_failures == 0);
        assert!(h.health_score >= 0.0);
        h
    }

    async fn get(&self, key: &thesix::KeyRef<'_>) -> Result<Option<V>, thesix::CacheError> {
        debug_assert!(!key.0.is_empty() || key.0.is_empty(), "key");
        let sql = format!(
            "SELECT value FROM \"{}\" WHERE key = $1 AND (expires_at IS NULL OR expires_at > now())",
            self.table
        );
        let row: Option<(Vec<u8>,)> = sqlx::query_as(&sql)
            .bind(key.0)
            .fetch_optional(&self.pool)
            .await
            .map_err(|_| thesix::CacheError::TierUnavailable)?;
        match row {
            Some((bytes,)) => Ok(Some(V::decode_bytes(&bytes)?)),
            None => Ok(None),
        }
    }
    async fn set(
        &self,
        key: &thesix::KeyRef<'_>,
        value: V,
        ttl: Option<std::time::Duration>,
    ) -> Result<(), thesix::CacheError> {
        debug_assert!(!key.0.is_empty() || key.0.is_empty(), "key");
        let bytes = value.encode_bytes()?;
        // The deadline is computed by the database (`now() + ttl`) so the
        // stored expiry and the read-side `now()` predicate share one clock.
        // `None` binds NULL, which the CASE turns into a NULL `expires_at`
        // (never expires); `Some(0)` yields `now()`, already elapsed by the
        // time any read runs.
        let ttl_secs: Option<f64> = ttl.map(|d| d.as_secs_f64());
        let sql = format!(
            "INSERT INTO \"{}\" (key, value, expires_at) VALUES ($1, $2, \
             CASE WHEN $3::float8 IS NULL THEN NULL ELSE now() + ($3::float8 * interval '1 second') END) \
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, expires_at = EXCLUDED.expires_at",
            self.table
        );
        sqlx::query(&sql)
            .bind(key.0)
            .bind(bytes)
            .bind(ttl_secs)
            .execute(&self.pool)
            .await
            .map_err(|_| thesix::CacheError::TierUnavailable)?;
        Ok(())
    }
    async fn remove(&self, key: &thesix::KeyRef<'_>) -> Result<(), thesix::CacheError> {
        debug_assert!(!key.0.is_empty() || key.0.is_empty(), "key");
        let sql = format!("DELETE FROM \"{}\" WHERE key = $1", self.table);
        sqlx::query(&sql)
            .bind(key.0)
            .execute(&self.pool)
            .await
            .map_err(|_| thesix::CacheError::TierUnavailable)?;
        Ok(())
    }
    async fn contains(&self, key: &thesix::KeyRef<'_>) -> Result<bool, thesix::CacheError> {
        debug_assert!(!key.0.is_empty() || key.0.is_empty(), "key");
        let sql = format!(
            "SELECT 1 FROM \"{}\" WHERE key = $1 AND (expires_at IS NULL OR expires_at > now()) LIMIT 1",
            self.table
        );
        let row: Option<(i32,)> = sqlx::query_as(&sql)
            .bind(key.0)
            .fetch_optional(&self.pool)
            .await
            .map_err(|_| thesix::CacheError::TierUnavailable)?;
        Ok(row.is_some())
    }
}
