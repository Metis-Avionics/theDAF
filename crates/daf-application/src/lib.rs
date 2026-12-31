//! The application facade over repository, cache, algorithms and the
//! authorizer: `DataAccess` (query/CRUD with generation-checked caching) and
//! the `DataAccessFactory` that binds it.
//!
//! The facade never bypasses the cache: every read compares the cached
//! projection's generation against the repository's, and every write bumps
//! the generation authority before responding.
#![allow(deprecated)]
#![allow(clippy::assertions_on_constants)]
use std::collections::HashMap;
use std::sync::Arc;

use jiff::Timestamp;
use sha2::{Digest, Sha256};

use daf_core::{
    Algorithm, AlgorithmError, AlgorithmStats, Authorizer, DafCache, DafCacheExt, DafCacheValue,
    DataAccessError, DeleteInfo, Generation, JsonValue, MutationResult, NotFoundError, PostInfo,
    PutInfo, QueryInfo, QueryResult, Repository, ResourceId, UserId, ValidationError,
};

/// How a query presents its caller to the authorizer: the legacy
/// `UserId` adapter, or a `SignedSubject` for `SignedPolicyAuthorizer`.
enum QueryAuth<'a> {
    Legacy(Option<&'a UserId>),
    Signed(&'a daf_core::generic::SignedSubject),
}

/// The application-level data access: SQL truth through a repository, projected
/// through a generation-checked native `thesix` cache.
pub struct DataAccess {
    repository: Arc<dyn Repository<JsonValue>>,
    cache: Arc<DafCache>,
    algorithms: HashMap<String, Arc<dyn Algorithm>>,
    authorizer: Option<Arc<dyn Authorizer>>,
    keyring: Option<Arc<daf_crypto::Keyring>>,
    /// Explicit opt-in: no authorizer means DENY unless this is set by
    /// [`DataAccess::allow_unauthenticated`]. The absence of a policy is
    /// never itself a policy of allow-all.
    unauthenticated_allowed: bool,
    /// Explicit opt-in for unsigned (`Plain`) cache projections when no
    /// keyring is attached, via [`DataAccess::allow_unsigned_cache`].
    unsigned_cache_allowed: bool,
}

impl DataAccess {
    /// Binds the facade to its repository, cache, optional algorithms and
    /// authorizer; attach a keyring with [`DataAccess::with_keyring`].
    ///
    /// Fail-closed defaults: `authorizer: None` DENIES every operation
    /// unless [`DataAccess::allow_unauthenticated`] is called explicitly,
    /// and without a keyring the cache legs refuse unsigned projections
    /// unless [`DataAccess::allow_unsigned_cache`] is called explicitly.
    /// Both opt-ins are named decisions for local/trusted embeddings
    /// (FFI handle, parity harness, tests), never ambient defaults.
    pub fn new(
        repository: Arc<dyn Repository<JsonValue>>,
        cache: Arc<DafCache>,
        algorithms: Option<HashMap<String, Arc<dyn Algorithm>>>,
        authorizer: Option<Arc<dyn Authorizer>>,
    ) -> Self {
        Self {
            repository,
            cache,
            algorithms: algorithms.unwrap_or_default(),
            authorizer,
            keyring: None,
            unauthenticated_allowed: false,
            unsigned_cache_allowed: false,
        }
    }

    /// Explicitly allow operations with no authorizer configured. Named,
    /// loud, and scoped to this facade instance — the local-embedding
    /// decision (in-process FFI/parity/test), never a network default.
    #[must_use]
    pub fn allow_unauthenticated(mut self) -> Self {
        self.unauthenticated_allowed = true;
        self
    }

    /// Explicitly allow unsigned cache projections/generations when no
    /// keyring is attached. Without this (or a keyring) cache writes
    /// refuse rather than trusting an unsigned store.
    #[must_use]
    pub fn allow_unsigned_cache(mut self) -> Self {
        self.unsigned_cache_allowed = true;
        self
    }

    /// Whether this facade will admit operations with NO authorizer
    /// decision at all (explicit opt-in and no authorizer configured).
    /// Network adapters must refuse such a facade: the opt-in is a
    /// trusted-local-embedding decision, never a network default.
    #[must_use]
    pub fn admits_unauthenticated(&self) -> bool {
        self.authorizer.is_none() && self.unauthenticated_allowed
    }

    /// The authorization gate every operation passes: an authorizer
    /// decides, an explicit unauthenticated opt-in admits, and the
    /// absence of both DENIES. An empty user id is refused outright —
    /// `Some("")` is not an authenticated principal.
    async fn authorize(
        &self,
        operation: &str,
        resource_id: Option<&ResourceId>,
        user: Option<&UserId>,
        data: Option<Arc<dyn std::any::Any + Send + Sync>>,
    ) -> Result<(), DataAccessError> {
        if let Some(user) = user
            && user.0.is_empty()
        {
            return Err(DataAccessError::Authorization(
                daf_core::AuthorizationError::new(
                    "empty user id is not an authenticated principal".to_string(),
                ),
            ));
        }
        match &self.authorizer {
            Some(auth) => Ok(auth.authorize(operation, resource_id, user, data).await?),
            None if self.unauthenticated_allowed => Ok(()),
            None => Err(DataAccessError::Authorization(
                daf_core::AuthorizationError::new(
                    "no authorizer configured (fail closed;                      call allow_unauthenticated() only for trusted local embedding)"
                        .to_string(),
                ),
            )),
        }
    }

    /// Attach an explicit ML-DSA keyring. Cached projections are then stored as
    /// [`DafCacheValue::Signed`] and verified before use. Without a keyring the
    /// legacy [`DafCacheValue::Plain`] path is used (unsigned, non-sensitive).
    #[must_use]
    pub fn with_keyring(mut self, keyring: Arc<daf_crypto::Keyring>) -> Self {
        debug_assert!(keyring.key_id().len() <= 512, "key_id");
        self.keyring = Some(keyring);
        self
    }

    // No `get_components` extraction (round-two sweep): a holder of the
    // facade must not pull the raw repository/cache out and bypass the
    // authorizer + generation authority the facade exists to enforce.

    fn resource_namespace(&self, resource_id: &str) -> String {
        debug_assert!(
            !resource_id.is_empty(),
            "resource_id must not be empty for namespace"
        );
        let mut hasher = Sha256::new();
        hasher.update(resource_id.as_bytes());
        hex::encode(hasher.finalize())
    }

    fn cache_key(&self, info: &QueryInfo, user_id: &str) -> String {
        debug_assert!(
            !info.resource_id.0.is_empty(),
            "resource_id must not be empty for cache key"
        );
        let namespace = self.resource_namespace(&info.resource_id.0);
        let mut payload = serde_json::Map::new();
        // Option-framed: `None` and `Some("")` are different requests
        // and must never share a projection slot (an empty algorithm
        // name is an unknown-algorithm refusal on a miss, not a hit).
        payload.insert("algorithm".to_string(), serde_json::json!(info.algorithm));
        payload.insert("filters".to_string(), serde_json::json!(info.filters));
        payload.insert(
            "resource_id".to_string(),
            serde_json::json!(info.resource_id.0),
        );
        payload.insert("user_id".to_string(), serde_json::json!(user_id));
        // Serialization failure must never collapse distinct queries
        // onto the empty-encoding key (same rule as subject_json_key).
        let canonical = match serde_json::to_string(&payload) {
            Ok(text) => text,
            Err(error) => panic!("cache key payload must serialize: {error}"),
        };
        let mut hasher = Sha256::new();
        hasher.update(canonical.as_bytes());
        let digest = hex::encode(hasher.finalize());
        format!("query:{namespace}:{digest}")
    }

    /// Cache-key identity framing for the legacy lane. JSON-framed and
    /// lane-tagged so `None`, a user literally named `anonymous`, and a
    /// crafted legacy id mimicking the signed lane's framing can never
    /// share a projection slot.
    fn legacy_cache_user(user: Option<&UserId>) -> String {
        match user {
            Some(u) => serde_json::json!(["legacy", u.0]).to_string(),
            None => serde_json::json!(["legacy", null]).to_string(),
        }
    }

    fn apply_filters(
        data: &JsonValue,
        filters: &Option<HashMap<String, JsonValue>>,
    ) -> Option<JsonValue> {
        let filters = match filters {
            Some(f) if !f.is_empty() => f,
            _ => return Some(data.clone()),
        };
        let obj = data.as_object()?;
        for (key, value) in filters {
            if obj.get(key) != Some(value) {
                return None;
            }
        }
        Some(data.clone())
    }

    async fn generation_lock(&self, resource_id: &str) -> daf_core::LockGuard<'_> {
        debug_assert!(
            !resource_id.is_empty(),
            "resource_id must not be empty for lock"
        );
        daf_core::LockRegistry::global().acquire(resource_id).await
    }

    /// Read the current generation WITHOUT acquiring the per-resource lock.
    /// Callers needing atomicity w.r.t. concurrent advancement must already hold
    /// the generation lock for `resource_id` (see `generation_lock`).
    async fn _read_generation(&self, resource_id: &str) -> Result<Generation, DataAccessError> {
        debug_assert!(!resource_id.is_empty(), "resource_id must not be empty");
        let namespace = self.resource_namespace(resource_id);
        let key = format!("_daf_gen:{namespace}");
        match self.cache.daf_get(&key).await? {
            Some(value) => self._decode_generation(&key, &value),
            None => Ok(Generation::Missing),
        }
    }

    /// Decode `_daf_gen`. `Signed` values are ML-DSA-verified before the counter
    /// is trusted; a verification or key mismatch is `GenerationKeyError`, never
    /// a silently-trusted counter.
    fn _decode_generation(
        &self,
        key: &str,
        value: &DafCacheValue,
    ) -> Result<Generation, DataAccessError> {
        debug_assert!(!key.is_empty(), "generation key must not be empty");
        match value {
            DafCacheValue::Generation(generation) => {
                if self.keyring.is_some() || !self.unsigned_cache_allowed {
                    return Err(DataAccessError::GenerationKeyError);
                }
                Ok(*generation)
            }
            DafCacheValue::Signed(entry) => {
                let keyring = self
                    .keyring
                    .as_ref()
                    .ok_or(DataAccessError::GenerationKeyError)?;
                daf_crypto::verify_entry(keyring, entry)
                    .map_err(|_| DataAccessError::GenerationKeyError)?;
                if entry.key != key.as_bytes()
                    || entry.tenant != daf_core::cache_context().identity().tenant
                {
                    return Err(DataAccessError::GenerationKeyError);
                }
                let generation: Generation = serde_json::from_slice(&entry.payload)
                    .map_err(|_| DataAccessError::GenerationKeyError)?;
                if entry.generation != generation.as_u64().unwrap_or(0) {
                    return Err(DataAccessError::GenerationKeyError);
                }
                Ok(generation)
            }
            _ => Err(DataAccessError::GenerationKeyError),
        }
    }

    /// Encode `_daf_gen`. With a keyring the counter is ML-DSA-signed; without
    /// one it is the plain [`DafCacheValue::Generation`] used by the legacy path.
    fn _generation_value(
        &self,
        key: &str,
        generation: Generation,
    ) -> Result<DafCacheValue, DataAccessError> {
        debug_assert!(!key.is_empty(), "generation key must not be empty");
        match &self.keyring {
            Some(keyring) => {
                let payload = serde_json::to_vec(&generation)
                    .map_err(|_| DataAccessError::GenerationKeyError)?;
                let tenant = daf_core::cache_context().identity().tenant.clone();
                let signed = daf_crypto::sign_entry(
                    keyring,
                    payload,
                    key.as_bytes().to_vec(),
                    generation.as_u64().unwrap_or(0),
                    tenant,
                )
                .map_err(|_| {
                    DataAccessError::Cache(daf_core::CacheError::new(
                        "ML-DSA generation signing failed",
                    ))
                })?;
                Ok(DafCacheValue::Signed(signed))
            }
            None if self.unsigned_cache_allowed => Ok(DafCacheValue::Generation(generation)),
            None => Err(DataAccessError::Cache(daf_core::CacheError::new(
                "unsigned generation refused: attach a keyring or call                  allow_unsigned_cache() explicitly",
            ))),
        }
    }

    /// Advance the generation WITHOUT acquiring the per-resource lock.
    /// Caller must already hold the generation lock for `resource_id`.
    async fn _advance_generation_locked(&self, resource_id: &str) -> Result<(), DataAccessError> {
        debug_assert!(!resource_id.is_empty(), "resource_id must not be empty");
        let namespace = self.resource_namespace(resource_id);
        let key = format!("_daf_gen:{namespace}");
        let current = self._read_generation(resource_id).await?;
        if current.as_u64() == Some(u64::MAX) {
            // Saturated counter: advancing would compare equal forever
            // and serve stale projections. Refuse loudly instead.
            return Err(DataAccessError::GenerationKeyError);
        }
        let next = current.advance();
        // Mirror the control-plane bump so thesix's per-key generation tracks
        // `_daf_gen`; the value is still the authority DAF reads.
        self.cache.daf_bump_generation(&key).await?;
        let value = self._generation_value(&key, next)?;
        self.cache.daf_set(&key, value).await?;
        debug_assert!(
            matches!(next, Generation::Valid(_)),
            "generation must be Valid after advance, got {:?}",
            next
        );
        Ok(())
    }

    async fn _current_generation(&self, resource_id: &str) -> Result<Generation, DataAccessError> {
        debug_assert!(
            !resource_id.is_empty(),
            "generation reads require a named resource"
        );
        let _guard = self.generation_lock(resource_id).await;
        self._read_generation(resource_id).await
    }

    async fn _advance_generation(&self, resource_id: &str) -> Result<(), DataAccessError> {
        debug_assert!(
            !resource_id.is_empty(),
            "generation advances require a named resource"
        );
        let _guard = self.generation_lock(resource_id).await;
        self._advance_generation_locked(resource_id).await
    }

    /// Generation advance after a committed mutation. Failure is
    /// PROPAGATED, never swallowed: if the generation does not advance,
    /// the pre-mutation projection still compares current and stale data
    /// would be served as fresh (fail-open). The caller learns the
    /// outcome is uncertain and can retry/reconcile; the repository
    /// commit itself is not rolled back.
    async fn _finish_committed_mutation(&self, resource_id: &str) -> Result<(), DataAccessError> {
        self._advance_generation_locked(resource_id).await?;
        self._invalidate_caches(resource_id).await;
        Ok(())
    }

    /// The shared CAS-conflict result for `try_update`/`try_delete` misses.
    fn _conflict_result(resource_id: &ResourceId) -> MutationResult {
        debug_assert!(
            !resource_id.0.is_empty(),
            "conflict result must name the contended resource"
        );
        MutationResult {
            success: false,
            resource_id: Some(resource_id.clone()),
            data: None,
            error: Some("Conflict".to_string()),
            error_type: Some("conflict".to_string()),
            timestamp: Timestamp::now(),
        }
    }

    async fn _invalidate_caches(&self, resource_id: &str) {
        // `_daf_gen` was advanced by `_advance_generation_locked`. Mirror the
        // native `thesix::CacheManager::bump_generation` + `invalidate_resource`
        // on a per-resource control key. There is deliberately no `delete_prefix`,
        // `clear`, or `shake`: query projections are rejected at read time when
        // `cached_gen != current_gen`, so a newer projection can never be
        // silently deleted by a stale invalidator.
        let namespace = self.resource_namespace(resource_id);
        let control_key = format!("_daf_cache:{namespace}");
        if let Err(e) = self.cache.daf_bump_generation(&control_key).await {
            tracing::warn!(
                resource_id = resource_id,
                error = %e,
                "cache bump_generation degraded; proceeding despite error"
            );
        }
        if let Err(e) = self.cache.daf_invalidate(&control_key).await {
            tracing::warn!(
                resource_id = resource_id,
                error = %e,
                "cache invalidate_resource degraded; proceeding despite error"
            );
        }
    }

    async fn _run_algorithm(
        &self,
        data: JsonValue,
        algorithm_name: &str,
    ) -> Result<(JsonValue, Option<AlgorithmStats>), DataAccessError> {
        // An unknown algorithm name is caller input: the typed refusal
        // below, in every profile — never a debug-only panic.
        let algorithm = self
            .algorithms
            .get(algorithm_name)
            .ok_or_else(|| ValidationError::new(format!("Unknown algorithm: {algorithm_name}")))?;
        let result = algorithm.execute(Arc::new(data.clone())).await?;
        let result_value = result
            .downcast_ref::<JsonValue>()
            .cloned()
            .ok_or_else(|| AlgorithmError::new("Algorithm result is not a JSON value"))?;
        let stats = algorithm.get_stats().await?;
        Ok((result_value, Some(stats)))
    }

    async fn _resolve_current_generation(
        &self,
        resource_id: &str,
    ) -> Result<Generation, DataAccessError> {
        debug_assert!(!resource_id.is_empty(), "resource_id must not be empty");
        // A generation that fails verification is NEVER silently reset
        // to Missing: resetting the authority erases tamper evidence and
        // can resurrect a pre-write `Missing`-generation projection as
        // current (stale read). The error propagates, fail closed.
        self._current_generation(resource_id).await
    }

    async fn _authorize_query(
        &self,
        resource_id: &str,
        auth: &QueryAuth<'_>,
        raw_data: JsonValue,
    ) -> Result<(), DataAccessError> {
        debug_assert!(!resource_id.is_empty(), "resource_id must not be empty");
        match auth {
            QueryAuth::Legacy(user) => {
                self.authorize(
                    "query",
                    Some(&ResourceId::new(resource_id)),
                    *user,
                    Some(Arc::new(raw_data)),
                )
                .await
            }
            // The signed subject rides the authorizer data slot exactly
            // as `SignedPolicyAuthorizer` consumes it: ML-DSA + freshness
            // verification and nonce consumption happen there, once.
            QueryAuth::Signed(subject) => {
                self.authorize(
                    "query",
                    Some(&ResourceId::new(resource_id)),
                    None,
                    Some(Arc::new((*subject).clone())),
                )
                .await
            }
        }
    }

    fn _projection_bytes(
        raw_data: &JsonValue,
        final_data: &JsonValue,
        current_generation: Generation,
    ) -> Result<Vec<u8>, DataAccessError> {
        debug_assert!(
            matches!(
                current_generation,
                Generation::Missing | Generation::Valid(_)
            ),
            "projection generation must be Missing or Valid"
        );
        debug_assert!(
            std::mem::size_of_val(final_data) > 0,
            "projection inputs are both present"
        );
        // Serialization failure propagates: an empty projection must
        // never be signed/stored as if it were the data.
        serde_json::to_vec(&serde_json::json!({
            "raw": raw_data,
            "transformed": final_data,
            "generation": match current_generation {
                Generation::Missing => serde_json::Value::Null,
                Generation::Valid(n) => serde_json::Value::Number(n.0.into()),
            },
        }))
        .map_err(|_| {
            DataAccessError::Cache(daf_core::CacheError::new("cache projection encode failed"))
        })
    }

    fn _build_cache_value(
        &self,
        key: &str,
        raw_data: &JsonValue,
        final_data: &JsonValue,
        current_generation: Generation,
    ) -> Result<DafCacheValue, DataAccessError> {
        debug_assert!(!key.is_empty(), "cache key must not be empty");
        debug_assert!(
            matches!(
                current_generation,
                Generation::Missing | Generation::Valid(_)
            ),
            "generation must be Missing or Valid"
        );
        let payload = Self::_projection_bytes(raw_data, final_data, current_generation)?;
        match &self.keyring {
            Some(keyring) => {
                let generation = current_generation.as_u64().unwrap_or(0);
                let tenant = daf_core::cache_context().identity().tenant.clone();
                let signed = daf_crypto::sign_entry(
                    keyring,
                    payload,
                    key.as_bytes().to_vec(),
                    generation,
                    tenant,
                )
                .map_err(|_| {
                    DataAccessError::Cache(daf_core::CacheError::new("ML-DSA cache signing failed"))
                })?;
                Ok(DafCacheValue::Signed(signed))
            }
            None if self.unsigned_cache_allowed => Ok(DafCacheValue::Plain(payload)),
            None => Err(DataAccessError::Cache(daf_core::CacheError::new(
                "unsigned cache projection refused: attach a keyring or                  call allow_unsigned_cache() explicitly",
            ))),
        }
    }

    /// Decode a cached projection. `Signed` values are ML-DSA-verified before
    /// their payload is deserialized or served. A verification failure is a
    /// miss (the caller re-fetches and overwrites), never a served value.
    fn _decode_cache_value(
        &self,
        key: &str,
        value: &DafCacheValue,
    ) -> Result<Option<serde_json::Map<String, JsonValue>>, DataAccessError> {
        let bytes: &[u8] = match value {
            DafCacheValue::Plain(bytes) => {
                // Fail closed: an unsigned projection is only acceptable when no
                // keyring is configured. With PQC enabled, an injected `Plain`
                // value is treated as a miss (re-fetch + re-sign), never served.
                if self.keyring.is_some() || !self.unsigned_cache_allowed {
                    return Ok(None);
                }
                bytes.as_slice()
            }
            DafCacheValue::Signed(entry) => {
                let keyring = self.keyring.as_ref().ok_or_else(|| {
                    DataAccessError::Cache(daf_core::CacheError::new(
                        "signed cache value requires a keyring",
                    ))
                })?;
                daf_crypto::verify_entry(keyring, entry).map_err(|_| {
                    DataAccessError::Cache(daf_core::CacheError::new(
                        "ML-DSA cache verification failed",
                    ))
                })?;
                if entry.key != key.as_bytes()
                    || entry.tenant != daf_core::cache_context().identity().tenant
                {
                    return Err(DataAccessError::Cache(daf_core::CacheError::new(
                        "cache key mismatch",
                    )));
                }
                entry.payload.as_slice()
            }
            _ => return Ok(None),
        };
        let parsed: JsonValue = serde_json::from_slice(bytes).map_err(|_| {
            DataAccessError::Cache(daf_core::CacheError::new("cache projection decode failed"))
        })?;
        // Minted shape only: exactly {raw, transformed, generation}.
        // A projection missing `transformed` must be a miss (re-fetch),
        // never a successful Null served as the data; smuggled extra
        // fields are likewise not the minted shape.
        let Some(map) = parsed.as_object() else {
            return Ok(None);
        };
        if map.len() != 3
            || !map.contains_key("raw")
            || !map.contains_key("transformed")
            || !map.contains_key("generation")
        {
            return Ok(None);
        }
        Ok(Some(map.clone()))
    }

    fn _build_put_merger(
        data: HashMap<String, JsonValue>,
    ) -> Box<dyn FnOnce(JsonValue) -> JsonValue + Send + Sync> {
        debug_assert!(!data.is_empty(), "merger data must not be empty");
        Box::new(move |e| {
            let mut map = match e {
                JsonValue::Object(map) => map,
                other => return other,
            };
            for (k, v) in data {
                map.insert(k, v);
            }
            JsonValue::Object(map)
        })
    }

    async fn _execute_cache_miss(
        &self,
        cache_key: String,
        info: QueryInfo,
        auth: &QueryAuth<'_>,
    ) -> Result<QueryResult, DataAccessError> {
        debug_assert!(!cache_key.is_empty(), "cache key must not be empty");
        let current_generation = self
            ._resolve_current_generation(&info.resource_id.0)
            .await?;

        let data = self.repository.get(&info.resource_id).await?;
        let data = data.ok_or_else(|| {
            NotFoundError::new(format!("Resource '{}' not found", info.resource_id.0))
        })?;
        let raw_data = (*data).clone();

        self._authorize_query(&info.resource_id.0, auth, (*data).clone())
            .await?;

        let filtered = Self::apply_filters(&data, &info.filters);
        let (final_data, algorithm_stats) = if let Some(filtered) = filtered {
            if let Some(alg_name) = &info.algorithm {
                self._run_algorithm(filtered, alg_name).await?
            } else {
                (filtered, None)
            }
        } else {
            (JsonValue::Null, None)
        };

        let cache_value =
            self._build_cache_value(&cache_key, &raw_data, &final_data, current_generation)?;
        self.cache.daf_set(&cache_key, cache_value).await?;

        Ok(QueryResult {
            success: true,
            data: Some(final_data),
            error: None,
            error_type: None,
            cache_hit: false,
            algorithm_stats,
            timestamp: Timestamp::now(),
        })
    }

    async fn _handle_cache_hit(
        &self,
        _cache_key: String,
        resource_id: &str,
        auth: &QueryAuth<'_>,
        cached: &serde_json::Map<String, JsonValue>,
    ) -> Result<QueryResult, DataAccessError> {
        debug_assert!(!resource_id.is_empty(), "resource_id must not be empty");
        // Re-authorize on every cache hit: a cached projection is never
        // served on the strength of an earlier caller's admission.
        let raw = cached.get("raw").cloned().unwrap_or(JsonValue::Null);
        self._authorize_query(resource_id, auth, raw).await?;
        let transformed = cached
            .get("transformed")
            .cloned()
            .unwrap_or(JsonValue::Null);
        Ok(QueryResult {
            success: true,
            data: Some(transformed),
            error: None,
            error_type: None,
            cache_hit: true,
            algorithm_stats: None,
            timestamp: Timestamp::now(),
        })
    }

    /// Runs a resource query: generation-checked cache read first, repository
    /// or algorithm compute on a miss.
    ///
    /// # Errors
    /// `DataAccessError` for validation, authorization, repository, cache or
    /// algorithm failure.
    pub async fn query(
        &self,
        info: QueryInfo,
        user: Option<&UserId>,
    ) -> Result<QueryResult, DataAccessError> {
        let cache_user = Self::legacy_cache_user(user);
        self._query(info, &QueryAuth::Legacy(user), &cache_user)
            .await
    }

    /// Signed-subject query: the credential is verified (ML-DSA +
    /// freshness) before its identity/tenant scope the cache key, and the
    /// authorizer (`SignedPolicyAuthorizer`) re-verifies and consumes the
    /// nonce exactly once, on cache hit or miss alike. A replayed,
    /// expired, or foreign subject is refused; there is no fallback to
    /// the legacy user lane.
    ///
    /// # Errors
    /// `DataAccessError` for validation, authorization, repository, cache
    /// or algorithm failure.
    pub async fn query_signed(
        &self,
        info: QueryInfo,
        subject: &daf_core::generic::SignedSubject,
        keyring: &daf_crypto::Keyring,
        now_unix: u64,
    ) -> Result<QueryResult, DataAccessError> {
        let verified = subject.verify(keyring, now_unix).map_err(|_| {
            DataAccessError::Authorization(daf_core::AuthorizationError::new(
                "ML-DSA subject verification failed".to_string(),
            ))
        })?;
        // Tenant + identity both scope the cache key, JSON-framed so no
        // separator ambiguity can collide two tenants' projections.
        let cache_user =
            serde_json::json!(["signed", verified.tenant_id, verified.identity_id]).to_string();
        self._query(info, &QueryAuth::Signed(subject), &cache_user)
            .await
    }

    async fn _query(
        &self,
        info: QueryInfo,
        auth: &QueryAuth<'_>,
        cache_user_id: &str,
    ) -> Result<QueryResult, DataAccessError> {
        if info.resource_id.0.is_empty() {
            return Err(ValidationError::new("resource_id must be a non-empty string").into());
        }
        let cache_key = self.cache_key(&info, cache_user_id);
        let resource_id = info.resource_id.0.clone();

        // COH-001: hold the per-resource generation lock across the value read and
        // the generation read so a concurrent writer's commit+advance cannot split
        // them. Without this, a reader can observe cached_gen == current_gen == old
        // in the window between a repository commit and the subsequent generation
        // advance, accepting a stale value after the mutation has committed.
        let _gen_guard = self.generation_lock(&resource_id).await;

        let entry = self.cache.daf_get(&cache_key).await?;
        if let Some(cached_value) = entry
            && let Ok(current_gen) = self._read_generation(&resource_id).await
            && let Ok(Some(cached_map)) = self._decode_cache_value(&cache_key, &cached_value)
        {
            let cached_gen = cached_map.get("generation").and_then(|g| {
                if g.is_null() {
                    Some(Generation::Missing)
                } else {
                    g.as_u64().map(Generation::valid)
                }
            });
            if cached_gen == Some(current_gen) {
                drop(_gen_guard);
                return self
                    ._handle_cache_hit(cache_key, &resource_id, auth, &cached_map)
                    .await;
            }
        }
        drop(_gen_guard);
        self._execute_cache_miss(cache_key, info, auth).await
    }

    /// Creates a resource instance; bumps the generation authority after the
    /// repository commits.
    ///
    /// # Errors
    /// `DataAccessError` for validation, authorization or repository failure.
    pub async fn post(
        &self,
        info: PostInfo,
        user: Option<&UserId>,
    ) -> Result<MutationResult, DataAccessError> {
        // Empty is caller input: the typed validation below, every profile.
        if info.resource_type.is_empty() {
            return Err(ValidationError::new("resource_type must be a non-empty string").into());
        }
        // The resource TYPE is the policy resource for a creation: an
        // authorizer must be able to refuse by type, never see `None`
        // and wave the write through.
        self.authorize(
            "post",
            Some(&ResourceId::new(info.resource_type.clone())),
            user,
            Some(Arc::new(
                serde_json::to_value(&info.data).unwrap_or(JsonValue::Null),
            )),
        )
        .await?;
        let data_map: serde_json::Map<String, JsonValue> = info.data.clone().into_iter().collect();
        let resource_id = self.repository.create(JsonValue::Object(data_map)).await?;
        self._advance_generation(&resource_id.0).await?;
        let mut result_data = serde_json::Map::new();
        result_data.insert("id".to_string(), serde_json::json!(resource_id));
        result_data.insert(
            "resource_type".to_string(),
            serde_json::json!(info.resource_type),
        );
        for (k, v) in info.data {
            result_data.insert(k, v);
        }
        Ok(MutationResult {
            success: true,
            resource_id: Some(resource_id),
            data: Some(JsonValue::Object(result_data)),
            error: None,
            error_type: None,
            timestamp: Timestamp::now(),
        })
    }

    /// Replaces a resource instance; invalidates the cached projection and
    /// bumps the generation authority.
    ///
    /// # Errors
    /// `DataAccessError` for validation, authorization or repository failure.
    pub async fn put(
        &self,
        info: PutInfo,
        user: Option<&UserId>,
    ) -> Result<MutationResult, DataAccessError> {
        if info.resource_id.0.is_empty() {
            return Err(ValidationError::new("resource_id must be a non-empty string").into());
        }
        let existing = self.repository.get(&info.resource_id).await?;
        let existing = existing.ok_or_else(|| {
            NotFoundError::new(format!(
                "Resource '{}' not found for update",
                info.resource_id.0
            ))
        })?;

        self.authorize("put", Some(&info.resource_id), user, Some(existing.clone()))
            .await?;

        // COH-001/COH-002: hold the per-resource generation lock across the
        // repository commit, the generation advance, and the cache invalidation so
        // that no reader can observe "committed repository + old generation" and the
        // advance+invalidation are atomic (the superedge pattern).
        let _gen_guard = self.generation_lock(&info.resource_id.0).await;

        let result = self
            .repository
            .try_update(
                &info.resource_id,
                &existing,
                Self::_build_put_merger(info.data.clone()),
            )
            .await?;

        if result.is_none() {
            return Ok(Self::_conflict_result(&info.resource_id));
        }

        self._finish_committed_mutation(&info.resource_id.0).await?;

        Ok(MutationResult {
            success: true,
            resource_id: Some(info.resource_id),
            data: result,
            error: None,
            error_type: None,
            timestamp: Timestamp::now(),
        })
    }

    /// Deletes a resource instance; invalidates the cached projection and
    /// bumps the generation authority.
    ///
    /// # Errors
    /// `DataAccessError` for validation, authorization or repository failure.
    pub async fn delete(
        &self,
        info: DeleteInfo,
        user: Option<&UserId>,
    ) -> Result<MutationResult, DataAccessError> {
        if info.resource_id.0.is_empty() {
            return Err(ValidationError::new("resource_id must be a non-empty string").into());
        }
        let existing = self.repository.get(&info.resource_id).await?;
        let existing = existing.ok_or_else(|| {
            NotFoundError::new(format!(
                "Resource '{}' not found for deletion",
                info.resource_id.0
            ))
        })?;

        self.authorize(
            "delete",
            Some(&info.resource_id),
            user,
            Some(existing.clone()),
        )
        .await?;

        // COH-001/COH-002: commit + advance + invalidate atomic per resource.
        let _gen_guard = self.generation_lock(&info.resource_id.0).await;

        let deleted = self
            .repository
            .try_delete(&info.resource_id, &existing)
            .await?;
        if !deleted {
            return Ok(MutationResult {
                success: false,
                resource_id: Some(info.resource_id),
                data: None,
                error: Some("Conflict".to_string()),
                error_type: Some("conflict".to_string()),
                timestamp: Timestamp::now(),
            });
        }

        self._finish_committed_mutation(&info.resource_id.0).await?;

        Ok(MutationResult {
            success: true,
            resource_id: Some(info.resource_id),
            data: None,
            error: None,
            error_type: None,
            timestamp: Timestamp::now(),
        })
    }
}

/// The builder for [`DataAccess`]: collect components first, `create` at the end.
pub struct DataAccessFactory {
    repository: Arc<dyn Repository<JsonValue>>,
    cache: Arc<DafCache>,
    algorithms: Option<HashMap<String, Arc<dyn Algorithm>>>,
    authorizer: Option<Arc<dyn Authorizer>>,
    keyring: Option<Arc<daf_crypto::Keyring>>,
    unauthenticated_allowed: bool,
    unsigned_cache_allowed: bool,
}

impl DataAccessFactory {
    /// Starts a factory with the repository/cache and optional algorithms and
    /// authorizer.
    pub fn new(
        repository: Arc<dyn Repository<JsonValue>>,
        cache: Arc<DafCache>,
        algorithms: Option<HashMap<String, Arc<dyn Algorithm>>>,
        authorizer: Option<Arc<dyn Authorizer>>,
    ) -> Self {
        Self {
            repository,
            cache,
            algorithms,
            authorizer,
            keyring: None,
            unauthenticated_allowed: false,
            unsigned_cache_allowed: false,
        }
    }

    /// Explicitly allow operations with no authorizer (see
    /// [`DataAccess::allow_unauthenticated`]).
    #[must_use]
    pub fn allow_unauthenticated(mut self) -> Self {
        self.unauthenticated_allowed = true;
        self
    }

    /// Explicitly allow unsigned cache projections (see
    /// [`DataAccess::allow_unsigned_cache`]).
    #[must_use]
    pub fn allow_unsigned_cache(mut self) -> Self {
        self.unsigned_cache_allowed = true;
        self
    }

    /// Attach an explicit ML-DSA keyring used for cached projections.
    #[must_use]
    pub fn with_keyring(mut self, keyring: Arc<daf_crypto::Keyring>) -> Self {
        debug_assert!(keyring.key_id().len() <= 512, "key_id");
        self.keyring = Some(keyring);
        self
    }

    /// Produces the bound facade.
    pub fn create(self) -> DataAccess {
        debug_assert!(
            Arc::strong_count(&self.repository) > 0,
            "factory repository must be valid"
        );
        debug_assert!(
            Arc::strong_count(&self.cache) > 0,
            "factory cache must be valid"
        );
        let mut daf = DataAccess::new(
            self.repository,
            self.cache,
            self.algorithms,
            self.authorizer,
        );
        if let Some(keyring) = self.keyring {
            daf = daf.with_keyring(keyring);
        }
        if self.unauthenticated_allowed {
            daf = daf.allow_unauthenticated();
        }
        if self.unsigned_cache_allowed {
            daf = daf.allow_unsigned_cache();
        }
        daf
    }
}

#[cfg(test)]
mod fail_open_round_two {
    use super::*;

    fn facade() -> DataAccess {
        let repo: Arc<dyn Repository<JsonValue>> =
            Arc::new(daf_repository::MemoryRepository::new());
        DataAccess::new(repo, daf_core::native_cache(), None, None)
            .allow_unsigned_cache()
            .allow_unauthenticated()
    }

    #[test]
    fn projection_missing_transformed_is_a_miss_not_null_success() {
        let daf = facade();
        // Minted shape decodes.
        let minted = DafCacheValue::Plain(
            serde_json::json!({"raw": {"a": 1}, "transformed": {"a": 1}, "generation": null})
                .to_string()
                .into_bytes(),
        );
        assert!(daf._decode_cache_value("k", &minted).unwrap().is_some());
        // Missing `transformed`, missing `raw`, and smuggled extra
        // fields are all misses — never served as successful Null.
        for bad in [
            serde_json::json!({"raw": {"a": 1}, "generation": null}),
            serde_json::json!({"transformed": {"a": 1}, "generation": null}),
            serde_json::json!({"raw": 1, "transformed": 1, "generation": null, "admin": true}),
            serde_json::json!([1, 2, 3]),
        ] {
            let value = DafCacheValue::Plain(bad.to_string().into_bytes());
            assert!(
                daf._decode_cache_value("k", &value).unwrap().is_none(),
                "unminted projection shape must miss: {bad}"
            );
        }
    }
}
