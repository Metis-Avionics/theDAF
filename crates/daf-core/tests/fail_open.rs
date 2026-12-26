//! Fail-open sweep regressions (2026-12-19): signed-subject freshness and
//! replay, duplicate-row strictness, empty-identity/tenant refusal, and
//! unknown-field tolerance at the JSON boundary.

#![allow(deprecated)]
use std::sync::Arc;

use daf_core::generic::{
    AdmissionMode, MutationContext, PolicyTable, ResourcePolicy, SignedPolicyAuthorizer,
    SignedSubject, StaticPolicyAuthorizer, Subject,
};
use daf_core::{Authorizer, QueryInfo, ResourceId};

#[derive(Clone)]
struct DupPolicy;
impl PolicyTable for DupPolicy {
    fn policies() -> &'static [ResourcePolicy] {
        // Duplicate rows, weaker first: strictest must win.
        &[
            ResourcePolicy {
                resource: "echo",
                query: Some(AdmissionMode::Public),
                mutation: Some(AdmissionMode::Public),
            },
            ResourcePolicy {
                resource: "echo",
                query: Some(AdmissionMode::Tenant),
                mutation: Some(AdmissionMode::GlobalAdmin),
            },
        ]
    }
}

fn keyring(id: &str) -> Arc<daf_crypto::Keyring> {
    Arc::new(daf_crypto::Keyring::generate(id).unwrap())
}

#[test]
fn duplicate_policy_rows_resolve_to_strictest() {
    let auth = StaticPolicyAuthorizer::<DupPolicy>::new();
    let anon = Subject::new("", "");
    assert!(auth.authorize_query(&anon, "echo").is_err());
    assert!(auth.authorize_mutation(&anon, "echo").is_err());
    let tenant = Subject::new("caller", "tenant-a");
    auth.authorize_query(&tenant, "echo").unwrap();
    assert!(auth.authorize_mutation(&tenant, "echo").is_err());
}

#[test]
fn global_admin_with_empty_identity_is_refused() {
    let mut subject = Subject::new("", "tenant-a");
    subject.is_global_admin = true;
    assert!(
        AdmissionMode::GlobalAdmin
            .authorize(&subject, "write")
            .is_err()
    );
}

#[test]
fn empty_tenant_never_belongs() {
    let subject = Subject::new("caller", "");
    assert!(!subject.belongs_to_tenant(""));
    assert!(!subject.belongs_to_tenant("tenant-a"));
}

#[test]
fn signed_subject_expiry_and_window_are_enforced() {
    let keys = keyring("failopen-expiry");
    let signed =
        SignedSubject::sign(&keys, Subject::new("caller", "tenant-a"), 2_000, [1; 16]).unwrap();
    signed.verify(&keys, 1_999).unwrap();
    assert!(signed.verify(&keys, 2_000).is_err(), "exact expiry instant");
    assert!(signed.verify(&keys, 9_999).is_err(), "long expired");
    // Window over 24h is refused even before expiry.
    let long =
        SignedSubject::sign(&keys, Subject::new("caller", "tenant-a"), 200_000, [2; 16]).unwrap();
    assert!(long.verify(&keys, 1_000).is_err(), "over-long window");
}

#[test]
fn signed_subject_sign_refuses_empty_identity_zero_nonce_zero_expiry() {
    let keys = keyring("failopen-sign");
    assert!(SignedSubject::sign(&keys, Subject::new("", "t"), 2_000, [1; 16]).is_err());
    assert!(SignedSubject::sign(&keys, Subject::new("c", "t"), 2_000, [0; 16]).is_err());
    assert!(SignedSubject::sign(&keys, Subject::new("c", "t"), 0, [1; 16]).is_err());
}

#[test]
fn signed_subject_expiry_nonce_and_label_tamper_refused() {
    let keys = keyring("failopen-tamper");
    let signed =
        SignedSubject::sign(&keys, Subject::new("caller", "tenant-a"), 2_000, [4; 16]).unwrap();
    let mut expiry = signed.clone();
    expiry.expires_at_unix = 3_000;
    assert!(expiry.verify(&keys, 1_000).is_err(), "expiry tamper");
    let mut nonce = signed.clone();
    nonce.nonce = [8; 16];
    assert!(nonce.verify(&keys, 1_000).is_err(), "nonce tamper");
    let mut zero_nonce = signed.clone();
    zero_nonce.nonce = [0; 16];
    assert!(zero_nonce.verify(&keys, 1_000).is_err(), "zero nonce");
    let mut key_label = signed.clone();
    key_label.signed.key = b"someone-else".to_vec();
    assert!(key_label.verify(&keys, 1_000).is_err(), "key label tamper");
    let mut generation = signed.clone();
    generation.signed.generation = 3_000;
    assert!(
        generation.verify(&keys, 1_000).is_err(),
        "generation label tamper"
    );
    let mut tenant = signed;
    tenant.signed.tenant = "tenant-b".to_string();
    assert!(tenant.verify(&keys, 1_000).is_err(), "tenant label tamper");
}

#[test]
fn signed_subject_replay_refused_and_clone_shares_replay_state() {
    let keys = keyring("failopen-replay");
    let auth = StaticPolicyAuthorizer::<DupPolicy>::with_keyring(keys.clone());
    let signed =
        SignedSubject::sign(&keys, Subject::new("caller", "tenant-a"), 2_000, [5; 16]).unwrap();
    auth.authorize_query_signed(&signed, "echo", 1_000).unwrap();
    assert!(
        auth.authorize_query_signed(&signed, "echo", 1_000).is_err(),
        "replay on same authorizer"
    );
    let cloned = auth.clone();
    assert!(
        cloned
            .authorize_query_signed(&signed, "echo", 1_000)
            .is_err(),
        "clone must not reset replay state"
    );
}

#[tokio::test]
async fn signed_authorizer_unknown_operation_and_missing_resource_refused() {
    let keys = keyring("failopen-op");
    let auth = SignedPolicyAuthorizer::<DupPolicy>::new(keys.clone());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let signed = SignedSubject::sign(
        &keys,
        Subject::new("caller", "tenant-a"),
        now + 600,
        [6; 16],
    )
    .unwrap();
    // Unknown operation must not fold into the mutation lane.
    assert!(
        auth.authorize(
            "purge",
            Some(&ResourceId::new("echo")),
            None,
            Some(Arc::new(signed.clone())),
        )
        .await
        .is_err()
    );
    // Missing / empty resource refused, never defaulted to "".
    assert!(
        auth.authorize("query", None, None, Some(Arc::new(signed.clone())))
            .await
            .is_err()
    );
    assert!(
        auth.authorize(
            "query",
            Some(&ResourceId::new("")),
            None,
            Some(Arc::new(signed)),
        )
        .await
        .is_err()
    );
}

#[test]
#[should_panic(expected = "must not collide")]
fn mutation_context_duplicate_capability_panics() {
    let mut ctx = MutationContext::default();
    ctx.insert("cap", Arc::new(1_u8));
    ctx.insert("cap", Arc::new(2_u8));
}

#[test]
#[should_panic(expected = "capabilities are named")]
fn mutation_context_empty_capability_panics() {
    let mut ctx = MutationContext::default();
    ctx.insert("", Arc::new(1_u8));
}

#[test]
fn unknown_json_fields_are_refused() {
    let subject: Result<Subject, _> = serde_json::from_str(
        r#"{"identity_id":"c","tenant_id":"t","roles":[],"is_global_admin":false,"admin":true}"#,
    );
    assert!(subject.is_err(), "subject unknown field");
    let query: Result<QueryInfo, _> =
        serde_json::from_str(r#"{"resource_id":"r","filters":null,"algorithm":null,"x":1}"#);
    assert!(query.is_err(), "query unknown field");
}

#[test]
#[should_panic(expected = "capacity")]
fn moka_zero_capacity_panics() {
    let _ = daf_core::MokaCache::<Vec<u8>>::new(0);
}

// ── Round two (2026-12-19 rerun): fix interactions + remaining lanes ──

#[test]
fn signed_subject_empty_tenant_refused_at_sign_and_verify() {
    let keys = keyring("failopen2-tenant");
    assert!(
        SignedSubject::sign(&keys, Subject::new("caller", ""), 2_000, [11; 16]).is_err(),
        "empty tenant must not mint"
    );
    let mut signed =
        SignedSubject::sign(&keys, Subject::new("caller", "tenant-a"), 2_000, [12; 16]).unwrap();
    signed.subject.tenant_id = String::new();
    assert!(signed.verify(&keys, 1_000).is_err(), "empty tenant verify");
}

#[test]
fn legacy_bridge_refuses_empty_identity() {
    let empty = daf_core::UserId(String::new());
    assert!(
        daf_core::generic::types::subject_from_legacy_user(&empty, "tenant-a").is_err(),
        "empty legacy identity must not become a subject"
    );
    let named = daf_core::UserId::new("caller");
    assert!(daf_core::generic::types::subject_from_legacy_user(&named, "tenant-a").is_ok());
}

#[test]
fn empty_resource_refused_by_static_policy() {
    let auth = StaticPolicyAuthorizer::<DupPolicy>::new();
    let tenant = Subject::new("caller", "tenant-a");
    assert!(auth.authorize_query(&tenant, "").is_err());
    assert!(auth.authorize_mutation(&tenant, "").is_err());
}

#[test]
fn signed_subject_replay_refused_across_authorizer_instances() {
    // A freshly constructed authorizer must not reset replay state:
    // single-use is a property of the credential, not the instance.
    let keys = keyring("failopen2-replay-instances");
    let signed =
        SignedSubject::sign(&keys, Subject::new("caller", "tenant-a"), 2_000, [13; 16]).unwrap();
    let first = StaticPolicyAuthorizer::<DupPolicy>::with_keyring(keys.clone());
    first
        .authorize_query_signed(&signed, "echo", 1_000)
        .unwrap();
    let second = StaticPolicyAuthorizer::<DupPolicy>::with_keyring(keys);
    assert!(
        second
            .authorize_query_signed(&signed, "echo", 1_000)
            .is_err(),
        "new authorizer instance re-admitted a spent credential"
    );
}

#[tokio::test]
async fn empty_cache_key_refused_at_every_verb() {
    use daf_core::{DafCacheExt, DafCacheValue, native_cache};
    let cache = native_cache();
    assert!(cache.daf_get("").await.is_err());
    assert!(
        cache
            .daf_set("", DafCacheValue::Plain(b"x".to_vec()))
            .await
            .is_err()
    );
    assert!(cache.daf_remove("").await.is_err());
    assert!(cache.daf_invalidate("").await.is_err());
    assert!(cache.daf_bump_generation("").await.is_err());
    assert!(cache.daf_generation("").await.is_err());
}

#[tokio::test]
async fn idempotency_replay_is_namespaced_by_resource() {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use daf_core::DataAccessError;
    use daf_core::generic::{
        DataAccess as GenericDataAccess, Idempotency, MutationAccess, MutationDomain, MutationInfo,
    };

    #[derive(Default)]
    struct Store(Mutex<HashMap<String, serde_json::Value>>);
    #[async_trait::async_trait]
    impl Idempotency for Store {
        async fn replay(&self, key: &str) -> Result<Option<serde_json::Value>, DataAccessError> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }
        async fn record(
            &self,
            key: &str,
            result: &serde_json::Value,
            _ttl: Option<std::time::Duration>,
        ) -> Result<(), DataAccessError> {
            self.0
                .lock()
                .unwrap()
                .insert(key.to_string(), result.clone());
            Ok(())
        }
    }

    macro_rules! domain {
        ($name:ident, $resource:literal, $out:literal) => {
            #[derive(Default)]
            struct $name;
            #[async_trait::async_trait]
            impl MutationDomain<()> for $name {
                const RESOURCE: &'static str = $resource;
                type Input = serde_json::Value;
                type Output = serde_json::Value;
                fn idempotency_key(&self, _s: &Subject, _i: &Self::Input) -> Option<String> {
                    // Both domains derive the SAME key on purpose.
                    Some("shared-key".to_string())
                }
                async fn run(
                    &self,
                    _pool: Option<&()>,
                    _input: Self::Input,
                    _subject: &Subject,
                    _context: &MutationContext,
                ) -> Result<Self::Output, DataAccessError> {
                    Ok(serde_json::json!($out))
                }
            }
        };
    }
    domain!(Alpha, "alpha", "alpha-result");
    domain!(Beta, "beta", "beta-result");

    let store: Arc<dyn Idempotency> = Arc::new(Store::default());
    let subject = Subject::new("caller", "tenant-a");
    let alpha = MutationAccess::new(Alpha, None).with_idempotency(store.clone());
    let beta = MutationAccess::new(Beta, None).with_idempotency(store);
    let info = |resource: &str| MutationInfo {
        resource: resource.to_string(),
        arguments: serde_json::json!({}),
    };
    let first = alpha
        .execute_mutation(&info("alpha"), &subject, &MutationContext::new())
        .await
        .unwrap();
    assert_eq!(first, serde_json::json!("alpha-result"));
    // Same store, same derived key, different resource: must RUN, not
    // replay alpha's result.
    let second = beta
        .execute_mutation(&info("beta"), &subject, &MutationContext::new())
        .await
        .unwrap();
    assert_eq!(second, serde_json::json!("beta-result"));
    // And alpha's own replay still replays.
    let replayed = alpha
        .execute_mutation(&info("alpha"), &subject, &MutationContext::new())
        .await
        .unwrap();
    assert_eq!(replayed, serde_json::json!("alpha-result"));
}
