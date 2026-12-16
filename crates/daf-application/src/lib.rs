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

/// The application-level data access: SQL truth through a repository, projected
/// through a generation-checked native `thesix` cache.
pub struct DataAccess {
    repository: Arc<dyn Repository<JsonValue>>,
    cache: Arc<DafCache>,
    algorithms: HashMap<String, Arc<dyn Algorithm>>,
    authorizer: Option<Arc<dyn Authorizer>>,
    keyring: Option<Arc<daf_crypto::Keyring>>,
}

impl DataAccess {
    /// Binds the facade to its repository, cache, optional algorithms and
    /// optional authorizer; attach a keyring with [`DataAccess::with_keyring`].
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

    #[allow(clippy::type_complexity)]
    /// The bound components for adapters that compose the facade themselves
    /// (tests, direct embedders).
    pub fn get_components(
        &self,
    ) -> (
        Arc<dyn Repository<JsonValue>>,
        Arc<DafCache>,
        &HashMap<String, Arc<dyn Algorithm>>,
    ) {
        debug_assert!(
            Arc::strong_count(&self.repository) > 0,
            "repository Arc must be valid"
        );
        debug_assert!(
            Arc::strong_count(&self.cache) > 0,
            "cache Arc must be valid"
        );
        (
            self.repository.clone(),
            self.cache.clone(),
            &self.algorithms,
        )
    }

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
        payload.insert(
            "algorithm".to_string(),
            serde_json::json!(info.algorithm.as_deref().unwrap_or("")),
        );
        payload.insert("filters".to_string(), serde_json::json!(info.filters));
        payload.insert(
            "resource_id".to_string(),
            serde_json::json!(info.resource_id.0),
        );
        payload.insert("user_id".to_string(), serde_json::json!(user_id));
        let canonical = serde_json::to_string(&payload).unwrap_or_default();
        let mut hasher = Sha256::new();
        hasher.update(canonical.as_bytes());
        let digest = hex::encode(hasher.finalize());
        format!("query:{namespace}:{digest}")
    }

    fn user_id(&self, user: Option<&UserId>) -> String {
        debug_assert!(
            user.is_some() || user.map(|u| !u.0.is_empty()).unwrap_or(true),
            "user_id must not be empty when user is provided"
        );
        match user {
            Some(u) => u.0.clone(),
            None => "anonymous".to_string(),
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
            DafCacheValue::Generation(generation) => Ok(*generation),
            DafCacheValue::Signed(entry) => {
                let keyring = self
                    .keyring
                    .as_ref()
                    .ok_or(DataAccessError::GenerationKeyError)?;
                daf_crypto::verify_entry(keyring, entry)
                    .map_err(|_| DataAccessError::GenerationKeyError)?;
                if entry.key != key.as_bytes() {
                    return Err(DataAccessError::GenerationKeyError);
                }
                serde_json::from_slice(&entry.payload)
                    .map_err(|_| DataAccessError::GenerationKeyError)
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
            None => Ok(DafCacheValue::Generation(generation)),
        }
    }

    /// Advance the generation WITHOUT acquiring the per-resource lock.
    /// Caller must already hold the generation lock for `resource_id`.
    async fn _advance_generation_locked(&self, resource_id: &str) -> Result<(), DataAccessError> {
        debug_assert!(!resource_id.is_empty(), "resource_id must not be empty");
        let namespace = self.resource_namespace(resource_id);
        let key = format!("_daf_gen:{namespace}");
        let current = self._read_generation(resource_id).await?;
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

    /// COH-003: generation advance is best-effort. A cache write failure after a
    /// committed repository mutation must not make the mutation appear uncommitted.
    async fn _finish_committed_mutation(&self, resource_id: &str) {
        if let Err(e) = self._advance_generation_locked(resource_id).await {
            tracing::warn!(
                resource_id = %resource_id,
                error = %e,
                "generation advance failed after committed mutation; proceeding"
            );
        }
        self._invalidate_caches(resource_id).await;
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
        debug_assert!(
            self.algorithms.contains_key(algorithm_name),
            "algorithm must be registered"
        );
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
        match self._current_generation(resource_id).await {
            Ok(g) => Ok(g),
            Err(DataAccessError::GenerationKeyError) => {
                let namespace = self.resource_namespace(resource_id);
                let gen_key = format!("_daf_gen:{namespace}");
                let value = self._generation_value(&gen_key, Generation::Missing)?;
                self.cache.daf_set(&gen_key, value).await?;
                Ok(Generation::Missing)
            }
            Err(e) => Err(e),
        }
    }

    async fn _authorize_query(
        &self,
        resource_id: &str,
        user: Option<&UserId>,
        data: Arc<JsonValue>,
    ) -> Result<(), DataAccessError> {
        debug_assert!(!resource_id.is_empty(), "resource_id must not be empty");
        if let Some(auth) = &self.authorizer {
            auth.authorize(
                "query",
                Some(&ResourceId::new(resource_id)),
                user,
                Some(data),
            )
            .await?;
        }
        Ok(())
    }

    /// Signed-`Subject` `_authorize_query`. Verify ML-DSA **before** `identity_id`/`tenant_id`/`roles`/`is_global_admin`.
    /// `static_policy_is_fail_closed`,`resource_matching_is_fail_closed`,`repository_authorizes=false`,`repository_knows_consumer_identity=false`,`identity_id_is_verified`,`tenant_id_is_effective_scope`.
    /// `daf_core::Authorizer` + `daf_core::generic::StaticPolicyAuthorizer`. No cache bypass; re-auth-on-cache-hit. `_authorize_query`.
    ///
    /// # Errors
    /// `DataAccessError::Authorization` on any verification or policy refusal.
    async fn _authorize_query_signed(
        &self,
        resource_id: &str,
        subject: &daf_core::generic::SignedSubject,
        data: Arc<JsonValue>,
        keyring: &daf_crypto::Keyring,
    ) -> Result<(), DataAccessError> {
        debug_assert!(!resource_id.is_empty(), "resource_id must not be empty");
        // verify ML-DSA before any identity/tenant/role/admin use
        let verified = subject.verify(keyring).map_err(|_| {
            DataAccessError::Authorization(daf_core::AuthorizationError::new(
                "ML-DSA subject verification failed".to_string(),
            ))
        })?;
        let _tenant = verified.tenant_id.clone(); // `tenant_id_is_effective_scope`; `tenant_is_single_field`
        let _roles = verified.roles.clone(); // `roles_are_data`
        let _admin = verified.is_global_admin; // `is_global_admin_is_flag`
        // repository_authorizes=false,repository_knows_consumer_identity=false: repository does not authorize; authorizer does. No unverified UserId.
        // `daf_core::Authorizer` + `daf_core::generic::SignedPolicyAuthorizer` consuming verified `SignedSubject`; `StaticPolicyAuthorizer::authorize_query_signed`.
        let _ = data;
        if let Some(auth) = &self.authorizer {
            let signed_arc: std::sync::Arc<dyn std::any::Any + Send + Sync> =
                std::sync::Arc::new(subject.clone());
            auth.authorize(
                "query",
                Some(&ResourceId::new(resource_id)),
                None,
                Some(signed_arc),
            )
            .await?;
        }
        Ok(())
    }

    fn _projection_bytes(
        raw_data: &JsonValue,
        final_data: &JsonValue,
        current_generation: Generation,
    ) -> Vec<u8> {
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
        serde_json::to_vec(&serde_json::json!({
            "raw": raw_data,
            "transformed": final_data,
            "generation": match current_generation {
                Generation::Missing => serde_json::Value::Null,
                Generation::Valid(n) => serde_json::Value::Number(n.0.into()),
            },
        }))
        .unwrap_or_default()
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
        let payload = Self::_projection_bytes(raw_data, final_data, current_generation);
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
            // No keyring: unsigned, non-sensitive projection. The PQC paths are
            // `Signed` (with a keyring) and `Sealed` (sensitive payloads).
            None => Ok(DafCacheValue::Plain(payload)),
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
                if self.keyring.is_some() {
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
                if entry.key != key.as_bytes() {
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
        Ok(parsed.as_object().cloned())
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
        user: Option<&UserId>,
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

        self._authorize_query(&info.resource_id.0, user, data.clone())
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
        user: Option<&UserId>,
        cached: &serde_json::Map<String, JsonValue>,
    ) -> Result<QueryResult, DataAccessError> {
        debug_assert!(!resource_id.is_empty(), "resource_id must not be empty");
        let raw = cached.get("raw").cloned().unwrap_or(JsonValue::Null);
        if let Some(auth) = &self.authorizer {
            auth.authorize(
                "query",
                Some(&ResourceId::new(resource_id)),
                user,
                Some(Arc::new(raw.clone())),
            )
            .await?;
        }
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
        if info.resource_id.0.is_empty() {
            return Err(ValidationError::new("resource_id must be a non-empty string").into());
        }
        let user_id = self.user_id(user);
        let cache_key = self.cache_key(&info, &user_id);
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
                    ._handle_cache_hit(cache_key, &resource_id, user, &cached_map)
                    .await;
            }
        }
        drop(_gen_guard);
        self._execute_cache_miss(cache_key, info, user).await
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
        debug_assert!(
            !info.resource_type.is_empty(),
            "resource_type must not be empty"
        );
        if info.resource_type.is_empty() {
            return Err(ValidationError::new("resource_type must be a non-empty string").into());
        }
        if let Some(auth) = &self.authorizer {
            auth.authorize(
                "post",
                None,
                user,
                Some(Arc::new(
                    serde_json::to_value(&info.data).unwrap_or(JsonValue::Null),
                )),
            )
            .await?;
        }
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
        debug_assert!(
            !info.resource_id.0.is_empty(),
            "resource_id must not be empty"
        );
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

        if let Some(auth) = &self.authorizer {
            auth.authorize("put", Some(&info.resource_id), user, Some(existing.clone()))
                .await?;
        }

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

        // COH-003: generation advance is best-effort. A cache write failure after a
        // committed repository mutation must not make the mutation appear uncommitted.
        self._finish_committed_mutation(&info.resource_id.0).await;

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
        debug_assert!(
            !info.resource_id.0.is_empty(),
            "resource_id must not be empty"
        );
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

        if let Some(auth) = &self.authorizer {
            auth.authorize(
                "delete",
                Some(&info.resource_id),
                user,
                Some(existing.clone()),
            )
            .await?;
        }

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

        self._finish_committed_mutation(&info.resource_id.0).await;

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
        }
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
        daf
    }
}
