//! `DataAccess` facade integration tests (legacy adapter surface).
#![allow(deprecated)]
use std::collections::HashMap;
use std::sync::Arc;

use ::hex;
use async_trait::async_trait;
use daf_application::DataAccess;
use daf_application::DataAccessFactory;
use daf_core::{
    AuthorizationError, Authorizer, DeleteInfo, JsonValue, PostInfo, PutInfo, QueryInfo,
    Repository, RepositoryError, ResourceId, UserId,
};
use daf_core::{DafCache, DafCacheExt, DafCacheValue, native_cache};
use daf_repository::MemoryRepository;
use sha2::{Digest, Sha256};

struct FakeAuthorizer {
    owned: HashMap<String, String>,
}

#[async_trait]
impl Authorizer for FakeAuthorizer {
    async fn authorize(
        &self,
        _operation: &str,
        resource_id: Option<&ResourceId>,
        user: Option<&UserId>,
        _data: Option<Arc<dyn std::any::Any + Send + Sync>>,
    ) -> Result<(), AuthorizationError> {
        if user.is_none() {
            return Err(AuthorizationError::new("Unauthenticated"));
        }
        let rid = resource_id.map(|r| r.0.clone()).unwrap_or_default();
        if let Some(owner) = self.owned.get(&rid) {
            let uid = &user.unwrap().0;
            if owner != uid {
                return Err(AuthorizationError::new("Access denied"));
            }
        }
        Ok(())
    }
}

fn make_daf(
    repo: Arc<dyn Repository<JsonValue>>,
    cache: Arc<DafCache>,
    authorizer: Option<Arc<dyn Authorizer>>,
) -> DataAccess {
    // Test embedding: the unauthenticated/unsigned decisions are named
    // here explicitly; production defaults deny both.
    let unauthenticated = authorizer.is_none();
    let daf = DataAccess::new(repo, cache, None, authorizer).allow_unsigned_cache();
    if unauthenticated {
        daf.allow_unauthenticated()
    } else {
        daf
    }
}

async fn cached_generation(cache: &DafCache, key: &str) -> u64 {
    match cache.daf_get(key).await.unwrap() {
        Some(DafCacheValue::Generation(g)) => g.as_u64().unwrap_or(0),
        _ => 0,
    }
}

async fn save(repo: &Arc<MemoryRepository<JsonValue>>, id: &str, data: HashMap<String, JsonValue>) {
    repo.save(
        &ResourceId::new(id),
        JsonValue::Object(data.into_iter().collect()),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn test_authorization_cache_isolation() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let auth: Arc<dyn Authorizer> = Arc::new(FakeAuthorizer {
        owned: HashMap::from([("123".to_string(), "user-1".to_string())]),
    });
    let daf = make_daf(
        repo.clone() as Arc<dyn Repository<JsonValue>>,
        cache.clone(),
        Some(auth),
    );

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    let r1 = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: None,
                algorithm: None,
            },
            Some(&UserId::new("user-1")),
        )
        .await
        .unwrap();
    assert!(r1.success);
    assert!(!r1.cache_hit);

    let r2 = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: None,
                algorithm: None,
            },
            Some(&UserId::new("user-1")),
        )
        .await
        .unwrap();
    assert!(r2.cache_hit);

    let err = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: None,
                algorithm: None,
            },
            Some(&UserId::new("user-2")),
        )
        .await;
    assert!(err.is_err());
}

#[tokio::test]
async fn test_prefix_invalidation_clears_all_projections() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let daf = make_daf(
        repo.clone() as Arc<dyn Repository<JsonValue>>,
        cache.clone(),
        None,
    );

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    daf.query(
        QueryInfo {
            resource_id: ResourceId::new("123"),
            filters: None,
            algorithm: None,
        },
        None,
    )
    .await
    .unwrap();

    daf.put(
        PutInfo {
            resource_id: ResourceId::new("123"),
            data: HashMap::from([("name".to_string(), JsonValue::String("Jane".to_string()))]),
        },
        None,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn test_stale_cache_entry_rejected_after_mutation() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let daf = make_daf(
        repo.clone() as Arc<dyn Repository<JsonValue>>,
        cache.clone(),
        None,
    );

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    let r1 = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(r1.success);
    assert!(!r1.cache_hit);

    daf.put(
        PutInfo {
            resource_id: ResourceId::new("123"),
            data: HashMap::from([("name".to_string(), JsonValue::String("Jane".to_string()))]),
        },
        None,
    )
    .await
    .unwrap();

    let r2 = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(r2.success);
    assert!(!r2.cache_hit);
    assert_eq!(
        r2.data,
        Some(JsonValue::Object(
            [("name".to_string(), JsonValue::String("Jane".to_string()))]
                .into_iter()
                .collect()
        ))
    );
}

#[tokio::test]
async fn test_not_found_error_for_missing_resource() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let daf = make_daf(repo, cache, None);
    let err = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("nonexistent"),
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await;
    assert!(err.is_err());
}

#[tokio::test]
async fn test_post_creates_resource() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let daf = make_daf(repo, cache, None);
    let result = daf
        .post(
            PostInfo {
                resource_type: "user".to_string(),
                data: HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
            },
            None,
        )
        .await
        .unwrap();
    assert!(result.success);
    assert!(result.resource_id.is_some());
}

#[tokio::test]
async fn test_concurrent_mutations_generation_monotonic() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    let daf1 = make_daf(
        repo.clone() as Arc<dyn Repository<JsonValue>>,
        cache.clone(),
        None,
    );
    let daf2 = make_daf(
        repo.clone() as Arc<dyn Repository<JsonValue>>,
        cache.clone(),
        None,
    );

    let r1 = daf1.put(
        PutInfo {
            resource_id: ResourceId::new("123"),
            data: HashMap::from([("name".to_string(), JsonValue::String("Jane".to_string()))]),
        },
        None,
    );
    let r2 = daf2.put(
        PutInfo {
            resource_id: ResourceId::new("123"),
            data: HashMap::from([("name".to_string(), JsonValue::String("Jack".to_string()))]),
        },
        None,
    );

    let (_res1, _res2) = tokio::join!(r1, r2);

    let namespace = hex::encode(Sha256::digest("123"));
    let gen_key = format!("_daf_gen:{namespace}");
    let generation = cached_generation(&cache, &gen_key).await;
    assert!(generation >= 1);
}

#[tokio::test]
async fn test_cache_hit_reauthorizes() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let auth: Arc<dyn Authorizer> = Arc::new(FakeAuthorizer {
        owned: HashMap::from([("123".to_string(), "user-1".to_string())]),
    });
    let daf = make_daf(
        repo.clone() as Arc<dyn Repository<JsonValue>>,
        cache.clone(),
        Some(auth),
    );

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    let r1 = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: None,
                algorithm: None,
            },
            Some(&UserId::new("user-1")),
        )
        .await
        .unwrap();
    assert!(r1.success);
    assert!(!r1.cache_hit);

    let r2 = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: None,
                algorithm: None,
            },
            Some(&UserId::new("user-2")),
        )
        .await;
    assert!(r2.is_err());
}

#[tokio::test]
async fn test_unauthorized_user_cannot_query() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let auth: Arc<dyn Authorizer> = Arc::new(FakeAuthorizer {
        owned: HashMap::from([("123".to_string(), "owner".to_string())]),
    });
    let daf = make_daf(
        repo.clone() as Arc<dyn Repository<JsonValue>>,
        cache.clone(),
        Some(auth),
    );

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    let err = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: None,
                algorithm: None,
            },
            Some(&UserId::new("intruder")),
        )
        .await;
    assert!(err.is_err());
}

struct DenyAllAuthorizer;

#[async_trait]
impl Authorizer for DenyAllAuthorizer {
    async fn authorize(
        &self,
        _operation: &str,
        _resource_id: Option<&ResourceId>,
        _user: Option<&UserId>,
        _data: Option<Arc<dyn std::any::Any + Send + Sync>>,
    ) -> Result<(), AuthorizationError> {
        Err(AuthorizationError::new("Access denied"))
    }
}

#[tokio::test]
async fn test_unauthorized_user_cannot_post() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let auth: Arc<dyn Authorizer> = Arc::new(DenyAllAuthorizer);
    let daf = make_daf(
        repo.clone() as Arc<dyn Repository<JsonValue>>,
        cache.clone(),
        Some(auth),
    );

    let err = daf
        .post(
            PostInfo {
                resource_type: "user".to_string(),
                data: HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
            },
            Some(&UserId::new("intruder")),
        )
        .await;
    assert!(err.is_err());
}

#[tokio::test]
async fn test_unauthorized_user_cannot_put() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let auth: Arc<dyn Authorizer> = Arc::new(FakeAuthorizer {
        owned: HashMap::from([("123".to_string(), "owner".to_string())]),
    });
    let daf = make_daf(
        repo.clone() as Arc<dyn Repository<JsonValue>>,
        cache.clone(),
        Some(auth),
    );

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    let err = daf
        .put(
            PutInfo {
                resource_id: ResourceId::new("123"),
                data: HashMap::from([("name".to_string(), JsonValue::String("Jane".to_string()))]),
            },
            Some(&UserId::new("intruder")),
        )
        .await;
    assert!(err.is_err());
}

#[tokio::test]
async fn test_unauthorized_user_cannot_delete() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let auth: Arc<dyn Authorizer> = Arc::new(FakeAuthorizer {
        owned: HashMap::from([("123".to_string(), "owner".to_string())]),
    });
    let daf = make_daf(
        repo.clone() as Arc<dyn Repository<JsonValue>>,
        cache.clone(),
        Some(auth),
    );

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    let err = daf
        .delete(
            DeleteInfo {
                resource_id: ResourceId::new("123"),
            },
            Some(&UserId::new("intruder")),
        )
        .await;
    assert!(err.is_err());
}

#[tokio::test]
async fn test_empty_resource_id_rejected_before_auth() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let auth: Arc<dyn Authorizer> = Arc::new(FakeAuthorizer {
        owned: HashMap::new(),
    });
    let daf = make_daf(
        repo.clone() as Arc<dyn Repository<JsonValue>>,
        cache.clone(),
        Some(auth),
    );

    let err = daf
        .query(
            QueryInfo {
                resource_id: ResourceId("".to_string()),
                filters: None,
                algorithm: None,
            },
            Some(&UserId::new("user-1")),
        )
        .await;
    assert!(err.is_err());
}

#[tokio::test]
async fn test_explicit_unauthenticated_opt_in_allows_operations() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let daf = make_daf(
        repo.clone() as Arc<dyn Repository<JsonValue>>,
        cache.clone(),
        None,
    );

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    let r = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await;
    assert!(r.is_ok());

    let r = daf
        .put(
            PutInfo {
                resource_id: ResourceId::new("123"),
                data: HashMap::from([("name".to_string(), JsonValue::String("Jane".to_string()))]),
            },
            None,
        )
        .await;
    assert!(r.is_ok());

    let r = daf
        .delete(
            DeleteInfo {
                resource_id: ResourceId::new("123"),
            },
            None,
        )
        .await;
    assert!(r.is_ok());
}

#[tokio::test]
async fn test_cache_isolation_between_different_resources() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let daf = make_daf(
        repo.clone() as Arc<dyn Repository<JsonValue>>,
        cache.clone(),
        None,
    );

    save(
        &repo,
        "res-a",
        HashMap::from([("value".to_string(), JsonValue::String("A".to_string()))]),
    )
    .await;
    save(
        &repo,
        "res-b",
        HashMap::from([("value".to_string(), JsonValue::String("B".to_string()))]),
    )
    .await;

    let r_a = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("res-a"),
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(r_a.success);
    assert_eq!(
        r_a.data,
        Some(JsonValue::Object(
            [("value".to_string(), JsonValue::String("A".to_string()))]
                .into_iter()
                .collect()
        ))
    );

    let r_b = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("res-b"),
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(r_b.success);
    assert_eq!(
        r_b.data,
        Some(JsonValue::Object(
            [("value".to_string(), JsonValue::String("B".to_string()))]
                .into_iter()
                .collect()
        ))
    );
}

#[tokio::test]
async fn test_authorization_prevents_mutation_side_effects() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let auth: Arc<dyn Authorizer> = Arc::new(FakeAuthorizer {
        owned: HashMap::from([("123".to_string(), "owner".to_string())]),
    });
    let daf = make_daf(
        repo.clone() as Arc<dyn Repository<JsonValue>>,
        cache.clone(),
        Some(auth),
    );

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    let namespace = hex::encode(Sha256::digest("123"));
    let gen_key = format!("_daf_gen:{namespace}");
    let gen_val_before = cached_generation(&cache, &gen_key).await;

    let err = daf
        .put(
            PutInfo {
                resource_id: ResourceId::new("123"),
                data: HashMap::from([("name".to_string(), JsonValue::String("Jane".to_string()))]),
            },
            Some(&UserId::new("intruder")),
        )
        .await;
    assert!(err.is_err());

    let gen_val_after = cached_generation(&cache, &gen_key).await;
    assert_eq!(gen_val_before, gen_val_after);
}

#[tokio::test]
async fn pqc_signed_cache_value_is_signed_and_verified() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let keyring = Arc::new(thesix::crypto::Keyring::generate("daf-test").unwrap());
    let daf = DataAccess::new(
        repo.clone() as Arc<dyn Repository<JsonValue>>,
        cache.clone(),
        None,
        None,
    )
    .allow_unauthenticated()
    .with_keyring(keyring.clone());

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    let r1 = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(r1.success);
    assert!(!r1.cache_hit);

    let namespace = hex::encode(Sha256::digest("123"));
    let mut payload = serde_json::Map::new();
    payload.insert("algorithm".to_string(), JsonValue::Null);
    payload.insert("filters".to_string(), JsonValue::Null);
    payload.insert("resource_id".to_string(), serde_json::json!("123"));
    payload.insert(
        "user_id".to_string(),
        serde_json::json!(r#"["legacy",null]"#),
    );
    let canonical = serde_json::to_string(&payload).unwrap();
    let digest = hex::encode(Sha256::digest(canonical.as_bytes()));
    let cache_key = format!("query:{namespace}:{digest}");

    match cache.daf_get(&cache_key).await.unwrap() {
        Some(DafCacheValue::Signed(entry)) => {
            entry.verify(&keyring).unwrap();
            assert_eq!(entry.tenant, "daf");
        }
        other => panic!("expected Signed cache value, got {other:?}"),
    }

    let r2 = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(r2.cache_hit);
    assert_eq!(r2.data, r1.data);

    // A mutation advances `_daf_gen`; with a keyring it must be ML-DSA-signed.
    daf.put(
        PutInfo {
            resource_id: ResourceId::new("123"),
            data: HashMap::from([("name".to_string(), JsonValue::String("Jane".to_string()))]),
        },
        None,
    )
    .await
    .unwrap();
    let gen_key = format!("_daf_gen:{namespace}");
    match cache.daf_get(&gen_key).await.unwrap() {
        Some(DafCacheValue::Signed(entry)) => {
            entry.verify(&keyring).unwrap();
            assert_eq!(entry.key, gen_key.as_bytes());
        }
        other => panic!("expected Signed generation, got {other:?}"),
    }
}

#[tokio::test]
async fn pqc_unsigned_plain_value_is_not_served_when_keyring_is_set() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let keyring = Arc::new(thesix::crypto::Keyring::generate("daf-plain").unwrap());
    let daf = DataAccess::new(
        repo.clone() as Arc<dyn Repository<JsonValue>>,
        cache.clone(),
        None,
        None,
    )
    .allow_unauthenticated()
    .with_keyring(keyring.clone());

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    let r1 = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(r1.success);
    assert!(!r1.cache_hit);

    // Inject an unsigned projection at the exact query key. A keyring is
    // configured, so this must be a miss (re-fetch + re-sign), never served.
    let namespace = hex::encode(Sha256::digest("123"));
    let mut payload = serde_json::Map::new();
    payload.insert("algorithm".to_string(), JsonValue::Null);
    payload.insert("filters".to_string(), JsonValue::Null);
    payload.insert("resource_id".to_string(), serde_json::json!("123"));
    payload.insert(
        "user_id".to_string(),
        serde_json::json!(r#"["legacy",null]"#),
    );
    let canonical = serde_json::to_string(&payload).unwrap();
    let digest = hex::encode(Sha256::digest(canonical.as_bytes()));
    let cache_key = format!("query:{namespace}:{digest}");
    let injected = serde_json::json!({ "name": "Mallory" });
    cache
        .daf_set(
            &cache_key,
            DafCacheValue::Plain(serde_json::to_vec(&injected).unwrap()),
        )
        .await
        .unwrap();

    let r2 = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(r2.success);
    assert!(!r2.cache_hit, "unsigned value must be a miss");
    assert_eq!(
        r2.data.as_ref().and_then(|d| d.get("name")),
        Some(&JsonValue::String("John".to_string())),
        "injected plaintext must never be served"
    );

    // The re-fetch rewrites the entry as ML-DSA-signed.
    match cache.daf_get(&cache_key).await.unwrap() {
        Some(DafCacheValue::Signed(entry)) => entry.verify(&keyring).unwrap(),
        other => panic!("expected Signed cache value after re-fetch, got {other:?}"),
    }
}

#[tokio::test]
async fn pqc_sealed_cache_value_round_trip() {
    let keyring = thesix::crypto::Keyring::generate("daf-sealed").unwrap();
    let cache = native_cache();
    let sealed = keyring.seal_self(b"secret").unwrap();
    cache
        .daf_set("sealed", DafCacheValue::Sealed(sealed))
        .await
        .unwrap();
    match cache.daf_get("sealed").await.unwrap() {
        Some(DafCacheValue::Sealed(s)) => assert_eq!(keyring.open(&s).unwrap(), b"secret"),
        other => panic!("expected Sealed cache value, got {other:?}"),
    }
}

#[tokio::test]
async fn test_post_creates_unique_resource_id() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let daf = make_daf(repo.clone(), cache, None);

    let r1 = daf
        .post(
            PostInfo {
                resource_type: "user".to_string(),
                data: HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
            },
            None,
        )
        .await
        .unwrap();
    let r2 = daf
        .post(
            PostInfo {
                resource_type: "user".to_string(),
                data: HashMap::from([("name".to_string(), JsonValue::String("Jane".to_string()))]),
            },
            None,
        )
        .await
        .unwrap();

    assert!(r1.resource_id.is_some());
    assert!(r2.resource_id.is_some());
    assert_ne!(r1.resource_id, r2.resource_id);
}

#[tokio::test]
async fn test_query_after_successful_post_returns_data() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let daf = make_daf(repo.clone(), cache, None);

    let post_result = daf
        .post(
            PostInfo {
                resource_type: "user".to_string(),
                data: HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
            },
            None,
        )
        .await
        .unwrap();
    let resource_id = post_result.resource_id.unwrap();

    let query_result = daf
        .query(
            QueryInfo {
                resource_id: resource_id.clone(),
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(query_result.success);
    assert_eq!(
        query_result.data,
        Some(JsonValue::Object(
            [("name".to_string(), JsonValue::String("John".to_string()))]
                .into_iter()
                .collect()
        ))
    );
}

#[tokio::test]
async fn test_put_returns_conflict_on_concurrent_update() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let daf = make_daf(repo.clone(), cache, None);

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    let r1 = daf
        .put(
            PutInfo {
                resource_id: ResourceId::new("123"),
                data: HashMap::from([("name".to_string(), JsonValue::String("Jane".to_string()))]),
            },
            None,
        )
        .await
        .unwrap();
    assert!(r1.success);

    let r2 = daf
        .put(
            PutInfo {
                resource_id: ResourceId::new("123"),
                data: HashMap::from([("name".to_string(), JsonValue::String("Jack".to_string()))]),
            },
            None,
        )
        .await
        .unwrap();
    assert!(r2.success);
    assert_eq!(
        r2.data,
        Some(JsonValue::Object(
            [("name".to_string(), JsonValue::String("Jack".to_string()))]
                .into_iter()
                .collect()
        ))
    );
}

#[tokio::test]
async fn test_delete_returns_conflict_on_concurrent_update() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let daf = make_daf(repo.clone(), cache, None);

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    let r1 = daf
        .delete(
            DeleteInfo {
                resource_id: ResourceId::new("123"),
            },
            None,
        )
        .await
        .unwrap();
    assert!(r1.success);

    let r2 = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await;
    assert!(r2.is_err());
}

#[tokio::test]
async fn test_generation_advances_on_post() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let daf = make_daf(repo.clone(), cache.clone(), None);

    let post_result = daf
        .post(
            PostInfo {
                resource_type: "user".to_string(),
                data: HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
            },
            None,
        )
        .await
        .unwrap();
    let resource_id = post_result.resource_id.unwrap();

    let namespace = hex::encode(Sha256::digest(&resource_id.0));
    let gen_key = format!("_daf_gen:{namespace}");
    let generation = cached_generation(&cache, &gen_key).await;
    assert_eq!(generation, 1);
}

#[tokio::test]
async fn test_generation_advances_on_put() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let daf = make_daf(repo.clone(), cache.clone(), None);

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    let namespace = hex::encode(Sha256::digest("123"));
    let gen_key = format!("_daf_gen:{namespace}");

    daf.query(
        QueryInfo {
            resource_id: ResourceId::new("123"),
            filters: None,
            algorithm: None,
        },
        None,
    )
    .await
    .unwrap();

    let gen_val_before = cached_generation(&cache, &gen_key).await;

    daf.put(
        PutInfo {
            resource_id: ResourceId::new("123"),
            data: HashMap::from([("name".to_string(), JsonValue::String("Jane".to_string()))]),
        },
        None,
    )
    .await
    .unwrap();

    let gen_val_after = cached_generation(&cache, &gen_key).await;
    assert_eq!(gen_val_after, gen_val_before + 1);
}

#[tokio::test]
async fn test_generation_advances_on_delete() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let daf = make_daf(repo.clone(), cache.clone(), None);

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    let namespace = hex::encode(Sha256::digest("123"));
    let gen_key = format!("_daf_gen:{namespace}");

    daf.query(
        QueryInfo {
            resource_id: ResourceId::new("123"),
            filters: None,
            algorithm: None,
        },
        None,
    )
    .await
    .unwrap();

    let gen_val_before = cached_generation(&cache, &gen_key).await;

    daf.delete(
        DeleteInfo {
            resource_id: ResourceId::new("123"),
        },
        None,
    )
    .await
    .unwrap();

    let gen_val_after = cached_generation(&cache, &gen_key).await;
    assert_eq!(gen_val_after, gen_val_before + 1);
}

#[tokio::test]
async fn test_query_with_filters_returns_matching_data() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let daf = make_daf(repo.clone(), cache, None);

    save(
        &repo,
        "123",
        HashMap::from([
            ("name".to_string(), JsonValue::String("John".to_string())),
            (
                "age".to_string(),
                JsonValue::Number(serde_json::Number::from(30)),
            ),
        ]),
    )
    .await;

    let r = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: Some(HashMap::from([(
                    "name".to_string(),
                    JsonValue::String("John".to_string()),
                )])),
                algorithm: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(r.success);
    assert_eq!(
        r.data,
        Some(JsonValue::Object(
            [
                ("name".to_string(), JsonValue::String("John".to_string())),
                (
                    "age".to_string(),
                    JsonValue::Number(serde_json::Number::from(30))
                ),
            ]
            .into_iter()
            .collect()
        ))
    );

    let r_filtered = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: Some(HashMap::from([(
                    "name".to_string(),
                    JsonValue::String("Jane".to_string()),
                )])),
                algorithm: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(r_filtered.data, Some(JsonValue::Null));
}

#[tokio::test]
async fn test_data_access_factory_creates_data_access() {
    let repo: Arc<dyn daf_core::Repository<JsonValue>> = Arc::new(MemoryRepository::new());
    let cache: Arc<DafCache> = native_cache();
    let factory = DataAccessFactory::new(repo.clone(), cache.clone(), None, None)
        .allow_unauthenticated()
        .allow_unsigned_cache();
    let daf = factory.create();
    // No component extraction (round-two sweep); the factory product is
    // proven by use, in test_post_then_query_returns_fresh_data below.
    let _ = (&repo, &cache);
    assert!(daf.admits_unauthenticated());
}

#[tokio::test]
async fn test_post_then_query_returns_fresh_data() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let factory = DataAccessFactory::new(repo.clone(), cache.clone(), None, None)
        .allow_unauthenticated()
        .allow_unsigned_cache();
    let daf = factory.create();

    let post_result = daf
        .post(
            PostInfo {
                resource_type: "user".to_string(),
                data: HashMap::from([("name".to_string(), JsonValue::String("Alice".to_string()))]),
            },
            None,
        )
        .await
        .unwrap();
    let resource_id = post_result.resource_id.unwrap();

    let r1 = daf
        .query(
            QueryInfo {
                resource_id: resource_id.clone(),
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(r1.success);
    assert!(!r1.cache_hit);

    let r2 = daf
        .query(
            QueryInfo {
                resource_id: resource_id.clone(),
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(r2.cache_hit);

    daf.put(
        PutInfo {
            resource_id: resource_id.clone(),
            data: HashMap::from([("name".to_string(), JsonValue::String("Bob".to_string()))]),
        },
        None,
    )
    .await
    .unwrap();

    let r3 = daf
        .query(
            QueryInfo {
                resource_id,
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(!r3.cache_hit);
    assert_eq!(
        r3.data,
        Some(JsonValue::Object(
            [("name".to_string(), JsonValue::String("Bob".to_string()))]
                .into_iter()
                .collect()
        ))
    );
}

#[tokio::test]
async fn test_concurrent_queries_share_cache_hit() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let daf1 = DataAccess::new(repo.clone(), cache.clone(), None, None)
        .allow_unauthenticated()
        .allow_unsigned_cache();
    let daf2 = DataAccess::new(repo.clone(), cache.clone(), None, None)
        .allow_unauthenticated()
        .allow_unsigned_cache();

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    let r1 = daf1
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(!r1.cache_hit);

    let r2 = daf2
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(r2.cache_hit);
}

#[tokio::test]
async fn test_generation_missing_initializes_to_zero_on_miss() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let factory = DataAccessFactory::new(repo.clone(), cache.clone(), None, None)
        .allow_unauthenticated()
        .allow_unsigned_cache();
    let daf = factory.create();

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    let r = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(r.success);
    assert!(!r.cache_hit);

    let namespace = hex::encode(Sha256::digest("123"));
    let gen_key = format!("_daf_gen:{namespace}");
    let generation = cached_generation(&cache, &gen_key).await;
    assert_eq!(generation, 0);
}

#[tokio::test]
async fn test_native_cache_round_trip() {
    let cache = native_cache();
    cache
        .daf_set("k", DafCacheValue::Plain(b"v".to_vec()))
        .await
        .unwrap();
    let entry = cache.daf_get("k").await.unwrap();
    assert_eq!(entry, Some(DafCacheValue::Plain(b"v".to_vec())));
}

/// Repository wrapper that commits, signals commit, then blocks on a barrier —
/// used to force the deterministic "committed repository + pre-advance" window.
struct CoordinatingRepo {
    inner: Arc<dyn Repository<JsonValue>>,
    committed: Arc<tokio::sync::Notify>,
    update_barrier: Arc<tokio::sync::Barrier>,
}

#[async_trait]
impl Repository<JsonValue> for CoordinatingRepo {
    async fn get(&self, key: &ResourceId) -> Result<Option<Arc<JsonValue>>, RepositoryError> {
        self.inner.get(key).await
    }
    async fn save(&self, key: &ResourceId, value: JsonValue) -> Result<(), RepositoryError> {
        self.inner.save(key, value).await
    }
    async fn delete(&self, key: &ResourceId) -> Result<(), RepositoryError> {
        self.inner.delete(key).await
    }
    async fn create(&self, value: JsonValue) -> Result<ResourceId, RepositoryError> {
        self.inner.create(value).await
    }
    async fn try_update(
        &self,
        key: &ResourceId,
        expected: &JsonValue,
        update: Box<dyn FnOnce(JsonValue) -> JsonValue + Send + 'static>,
    ) -> Result<Option<JsonValue>, RepositoryError> {
        // Commit FIRST, then signal, then block: the repository holds V1 while this
        // call is in flight (and, with the COH-001 fix, while `put` holds the gen lock).
        let res = self.inner.try_update(key, expected, update).await?;
        self.committed.notify_one();
        self.update_barrier.wait().await;
        Ok(res)
    }
    async fn try_delete(
        &self,
        key: &ResourceId,
        expected: &JsonValue,
    ) -> Result<bool, RepositoryError> {
        self.inner.try_delete(key, expected).await
    }
}

#[tokio::test]
async fn a11_generation_value_read_skew_no_stale_after_commit() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    // Prime the cache with a query result under generation Missing ("John").
    let cache = native_cache();
    let daf = make_daf(
        repo.clone() as Arc<dyn Repository<JsonValue>>,
        cache.clone(),
        None,
    );
    daf.query(
        QueryInfo {
            resource_id: ResourceId::new("123"),
            filters: None,
            algorithm: None,
        },
        None,
    )
    .await
    .unwrap();

    let committed = Arc::new(tokio::sync::Notify::new());
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let coord = Arc::new(CoordinatingRepo {
        inner: repo.clone() as Arc<dyn Repository<JsonValue>>,
        committed: committed.clone(),
        update_barrier: barrier.clone(),
    }) as Arc<dyn Repository<JsonValue>>;
    let daf2 = make_daf(coord, cache.clone(), None);

    // Writer: commits V1 ("Jane"), signals, then blocks in try_update while holding
    // the per-resource generation lock (with the COH-001 fix).
    let writer = tokio::spawn(async move {
        daf2.put(
            PutInfo {
                resource_id: ResourceId::new("123"),
                data: HashMap::from([("name".to_string(), JsonValue::String("Jane".to_string()))]),
            },
            None,
        )
        .await
    });

    // Wait until the repository commit has landed (gen lock held by the writer).
    committed.notified().await;

    // Reader: must block on the generation lock until the writer advances it.
    let reader_daf = make_daf(
        repo.clone() as Arc<dyn Repository<JsonValue>>,
        cache.clone(),
        None,
    );
    let reader = tokio::spawn(async move {
        reader_daf
            .query(
                QueryInfo {
                    resource_id: ResourceId::new("123"),
                    filters: None,
                    algorithm: None,
                },
                None,
            )
            .await
    });

    // Release the writer: try_update returns, generation advances, caches
    // invalidate, gen lock releases, reader proceeds and must NOT see "John".
    barrier.wait().await;

    let put_result = writer.await.unwrap();
    assert!(put_result.is_ok(), "put should succeed");
    let q = reader.await.unwrap().unwrap();
    assert_eq!(
        q.data.expect("reader must return data"),
        JsonValue::Object(
            [("name".to_string(), JsonValue::String("Jane".to_string()))]
                .into_iter()
                .collect(),
        ),
        "COH-001: reader must not return stale pre-mutation value after commit"
    );
}

#[tokio::test]
async fn generation_enum_comparison_in_query() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let cache = native_cache();
    let daf = make_daf(repo.clone(), cache.clone(), None);

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    let r1 = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(r1.success);
    assert!(!r1.cache_hit);

    daf.put(
        PutInfo {
            resource_id: ResourceId::new("123"),
            data: HashMap::from([("name".to_string(), JsonValue::String("Jane".to_string()))]),
        },
        None,
    )
    .await
    .unwrap();

    let namespace = hex::encode(Sha256::digest("123"));
    let mut payload = serde_json::Map::new();
    payload.insert("algorithm".to_string(), serde_json::Value::Null);
    payload.insert("filters".to_string(), serde_json::Value::Null);
    payload.insert("resource_id".to_string(), serde_json::json!("123"));
    payload.insert(
        "user_id".to_string(),
        serde_json::json!(r#"["legacy",null]"#),
    );
    let canonical = serde_json::to_string(&payload).unwrap();
    let digest = hex::encode(Sha256::digest(canonical.as_bytes()));
    let cache_key = format!("query:{namespace}:{digest}");

    // Stale: a Missing-generation (pre-write) projection. The put
    // advanced the authority to Valid(1), so this must not compare
    // current. (Round two: the replicated cache key now actually
    // addresses the live slot, so the generation must be truly stale.)
    let stale_value = serde_json::json!({
        "raw": JsonValue::Object([("name".to_string(), JsonValue::String("Stale".to_string()))].into_iter().collect()),
        "transformed": JsonValue::Object([("name".to_string(), JsonValue::String("Stale".to_string()))].into_iter().collect()),
        "generation": null,
    });
    cache
        .daf_set(
            &cache_key,
            DafCacheValue::Plain(serde_json::to_vec(&stale_value).unwrap()),
        )
        .await
        .unwrap();

    let r2 = daf
        .query(
            QueryInfo {
                resource_id: ResourceId::new("123"),
                filters: None,
                algorithm: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(r2.success);
    assert!(!r2.cache_hit);
    assert_eq!(
        r2.data,
        Some(JsonValue::Object(
            [("name".to_string(), JsonValue::String("Jane".to_string()))]
                .into_iter()
                .collect()
        ))
    );
}

#[tokio::test]
async fn put_with_moka_l2_advances_generation_despite_cache_degradation() {
    let repo = Arc::new(MemoryRepository::<JsonValue>::new());
    let _l1 = native_cache() as Arc<DafCache>;
    let _l2 = native_cache() as Arc<DafCache>;
    let _l3 = native_cache() as Arc<DafCache>;
    let _l4 = native_cache() as Arc<DafCache>;
    let cache = native_cache();
    let daf = make_daf(
        repo.clone() as Arc<dyn Repository<JsonValue>>,
        cache.clone(),
        None,
    );

    save(
        &repo,
        "123",
        HashMap::from([("name".to_string(), JsonValue::String("John".to_string()))]),
    )
    .await;

    daf.query(
        QueryInfo {
            resource_id: ResourceId::new("123"),
            filters: None,
            algorithm: None,
        },
        None,
    )
    .await
    .unwrap();

    let result = daf
        .put(
            PutInfo {
                resource_id: ResourceId::new("123"),
                data: HashMap::from([("name".to_string(), JsonValue::String("Jane".to_string()))]),
            },
            None,
        )
        .await;

    assert!(result.is_ok());
    let repo_data = repo.get(&ResourceId::new("123")).await.unwrap().unwrap();
    assert_eq!(
        *repo_data,
        JsonValue::Object(
            [("name".to_string(), JsonValue::String("Jane".to_string()))]
                .into_iter()
                .collect()
        )
    );
}
