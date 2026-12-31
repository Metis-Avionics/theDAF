//! The Data Access Factory core: ids, the error taxonomy, the legacy
//! request/result info shapes, and the repository and authorizer traits.
//!
//! The cache surface — the `Generation` counter, the native `thesix` cache
//! plumbing and `CacheError` — is defined in `daf-six`, the thesix-facing
//! integration crate, and re-exported below: `daf-core` itself carries no
//! `thesix` dependency (F-1, full move — Leo's decision, 2026-12-31).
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

/// The cache error type is defined in `daf-six` (it carries the
/// `From<thesix::CacheError>` mapping, which the orphan rule homes there);
/// re-exported so `daf_core::CacheError` and the `#[from]` conversions in
/// this crate's error taxonomy keep working on the same type.
pub use daf_six::CacheError;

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
// The thesix-facing cache surface, defined in `daf-six` (F-1 full move,
// 2026-12-31) and re-exported here so existing `daf_core::…` paths —
// daf-application, daf-ffi, daf-agents — keep compiling on the same types.
// New code should import these from `daf_six` directly.
// ---------------------------------------------------------------------------

pub use daf_six::{
    DafCache, DafCacheExt, DafCacheValue, Generation, MokaCache, PostgresCache, cache_context,
    native_cache,
};
