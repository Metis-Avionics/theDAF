//! Fail-open sweep regressions (2026-12-19): deny-by-default facade,
//! unsigned-cache refusal, empty user, post resource binding, signed
//! query single-use.
#![allow(deprecated)]

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use daf_application::DataAccess;
use daf_core::generic::{SignedPolicyAuthorizer, SignedSubject, Subject};
use daf_core::{
    AuthorizationError, Authorizer, JsonValue, PostInfo, QueryInfo, Repository, ResourceId, UserId,
    daf_policy, native_cache,
};
use daf_repository::MemoryRepository;

fn repo() -> Arc<dyn Repository<JsonValue>> {
    Arc::new(MemoryRepository::<JsonValue>::new())
}

fn post_info() -> PostInfo {
    PostInfo {
        resource_type: "widget".to_string(),
        data: HashMap::from([("name".to_string(), JsonValue::String("w".to_string()))]),
    }
}

#[tokio::test]
async fn no_authorizer_denies_by_default_opt_in_admits() {
    let denied = DataAccess::new(repo(), native_cache(), None, None).allow_unsigned_cache();
    assert!(denied.post(post_info(), None).await.is_err());

    let admitted = DataAccess::new(repo(), native_cache(), None, None)
        .allow_unsigned_cache()
        .allow_unauthenticated();
    assert!(admitted.post(post_info(), None).await.unwrap().success);
}

#[tokio::test]
async fn unsigned_cache_refused_without_keyring_or_opt_in() {
    let daf = DataAccess::new(repo(), native_cache(), None, None).allow_unauthenticated();
    assert!(
        daf.post(post_info(), None).await.is_err(),
        "generation advance must refuse unsigned cache"
    );
}

#[tokio::test]
async fn empty_user_id_refused_even_with_opt_in() {
    let daf = DataAccess::new(repo(), native_cache(), None, None)
        .allow_unsigned_cache()
        .allow_unauthenticated();
    let empty = UserId(String::new()); // bypasses ::new, as serde/FFI could
    assert!(daf.post(post_info(), Some(&empty)).await.is_err());
}

struct TypeGuard;
#[async_trait]
impl Authorizer for TypeGuard {
    async fn authorize(
        &self,
        operation: &str,
        resource_id: Option<&ResourceId>,
        _user: Option<&UserId>,
        _data: Option<Arc<dyn std::any::Any + Send + Sync>>,
    ) -> Result<(), AuthorizationError> {
        // Refuse creation of widgets by TYPE: only possible if post binds
        // the resource type instead of passing None.
        if operation == "post" && resource_id.map(|r| r.0.as_str()) == Some("widget") {
            return Err(AuthorizationError::new("widget creation refused"));
        }
        Ok(())
    }
}

#[tokio::test]
async fn post_authorization_binds_resource_type() {
    let daf = DataAccess::new(
        repo(),
        native_cache(),
        None,
        Some(Arc::new(TypeGuard) as Arc<dyn Authorizer>),
    )
    .allow_unsigned_cache();
    assert!(daf.post(post_info(), None).await.is_err());
}

daf_policy! {
    policy struct SignedQueryPolicy;
    query { "probe-1" => Tenant }
}

#[tokio::test]
async fn signed_query_admits_once_replay_refused() {
    let repository = Arc::new(MemoryRepository::<JsonValue>::new());
    repository
        .save(
            &ResourceId::new("probe-1"),
            serde_json::json!({"name": "probe"}),
        )
        .await
        .unwrap();
    let keyring = Arc::new(daf_crypto::Keyring::generate("failopen-app").unwrap());
    let authorizer: Arc<dyn Authorizer> = Arc::new(
        SignedPolicyAuthorizer::<SignedQueryPolicy>::new(keyring.clone()),
    );
    let daf = DataAccess::new(
        repository as Arc<dyn Repository<JsonValue>>,
        native_cache(),
        None,
        Some(authorizer),
    )
    .allow_unsigned_cache();

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let signed = SignedSubject::sign(
        &keyring,
        Subject::new("caller", "tenant-a"),
        now + 600,
        [7; 16],
    )
    .unwrap();
    let info = || QueryInfo {
        resource_id: ResourceId::new("probe-1"),
        filters: None,
        algorithm: None,
    };
    daf.query_signed(info(), &signed, &keyring, now)
        .await
        .expect("first signed query admitted");
    assert!(
        daf.query_signed(info(), &signed, &keyring, now)
            .await
            .is_err(),
        "replayed signed query refused (cache hit re-authorizes)"
    );
    // Expired credential refused before cache scope is derived.
    let expired = SignedSubject::sign(
        &keyring,
        Subject::new("caller", "tenant-a"),
        now - 1,
        [8; 16],
    )
    .unwrap();
    assert!(
        daf.query_signed(info(), &expired, &keyring, now)
            .await
            .is_err()
    );
}

// ── Round two: cache-key framing collisions ──

async fn seeded() -> (DataAccess, ResourceId) {
    let daf = DataAccess::new(repo(), native_cache(), None, None)
        .allow_unsigned_cache()
        .allow_unauthenticated();
    let posted = daf.post(post_info(), None).await.unwrap();
    (daf, posted.resource_id.unwrap())
}

fn query_info(resource_id: &ResourceId, algorithm: Option<String>) -> QueryInfo {
    QueryInfo {
        resource_id: resource_id.clone(),
        filters: None,
        algorithm,
    }
}

#[tokio::test]
async fn cache_key_algorithm_none_and_empty_do_not_collide() {
    let (daf, id) = seeded().await;
    daf.query(query_info(&id, None), None).await.unwrap();
    // Some("") is an unknown algorithm: a miss + refusal, never the
    // None-algorithm projection served as a hit.
    assert!(
        daf.query(query_info(&id, Some(String::new())), None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn anonymous_and_named_anonymous_do_not_share_projection() {
    let (daf, id) = seeded().await;
    let anon = daf.query(query_info(&id, None), None).await.unwrap();
    assert!(!anon.cache_hit);
    let named = UserId::new("anonymous");
    let named_result = daf
        .query(query_info(&id, None), Some(&named))
        .await
        .unwrap();
    assert!(
        !named_result.cache_hit,
        "user 'anonymous' must not hit the anonymous projection slot"
    );
    let anon_again = daf.query(query_info(&id, None), None).await.unwrap();
    assert!(anon_again.cache_hit);
}

#[tokio::test]
async fn signed_and_crafted_legacy_identities_do_not_share_projection() {
    let repository = Arc::new(MemoryRepository::<JsonValue>::new());
    repository
        .save(
            &ResourceId::new("probe-2"),
            serde_json::json!({"name": "probe"}),
        )
        .await
        .unwrap();
    let keyring = Arc::new(daf_crypto::Keyring::generate("failopen2-app").unwrap());
    let daf = DataAccess::new(
        repository as Arc<dyn Repository<JsonValue>>,
        native_cache(),
        None,
        None,
    )
    .allow_unsigned_cache()
    .allow_unauthenticated();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let signed = SignedSubject::sign(
        &keyring,
        Subject::new("caller", "tenant-a"),
        now + 600,
        [21; 16],
    )
    .unwrap();
    let info = || QueryInfo {
        resource_id: ResourceId::new("probe-2"),
        filters: None,
        algorithm: None,
    };
    daf.query_signed(info(), &signed, &keyring, now)
        .await
        .unwrap();
    // A legacy user id crafted to mimic the signed lane's old framing
    // must not land in the signed projection slot.
    let crafted = UserId::new(r#"["tenant-a","caller"]"#);
    let legacy = daf.query(info(), Some(&crafted)).await.unwrap();
    assert!(!legacy.cache_hit, "crafted legacy id hit signed slot");
}
