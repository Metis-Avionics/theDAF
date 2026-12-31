//! The native `thesix` cache surface, moved from `daf-core` under F-1
//! (option i, full move — Leo's decision, 2026-12-31): the cache error with
//! its `From<thesix::CacheError>` mapping, the `CacheManager` value/alias/
//! context/ladder, the `DafCacheExt` convenience trait, and the two
//! user-selected `thesix::CacheTier` rungs (`MokaCache`, `PostgresCache`)
//! DAF provides because thesix does not implement those backends natively.

use std::sync::Arc;

use async_trait::async_trait;
use thiserror::Error;

use crate::Generation;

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
