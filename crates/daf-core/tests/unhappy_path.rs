//! Unhappy-path proofs for daf-core boundaries: the signed-subject matrix
//! (unsigned / foreign / tampered / non-allowlisted), canonical-bytes
//! injectivity (field-boundary shifting), and the striped lock registry
//! under contention.
#![allow(deprecated)] // proves the 0.2 Authorizer adapter refuses too

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use daf_core::generic::{SignedPolicyAuthorizer, SignedSubject, StaticPolicyAuthorizer, Subject};
use daf_core::{Authorizer, LockRegistry, ResourceId, daf_policy};

daf_policy! {
    policy struct UnhappyPolicy;
    query { "echo" => Tenant }
    mutation { "write" => GlobalAdmin }
}

fn keyring(id: &str) -> Arc<daf_crypto::Keyring> {
    Arc::new(daf_crypto::Keyring::generate(id).unwrap())
}

#[test]
fn signed_subject_tamper_matrix_fails_closed() {
    let keys = keyring("unhappy-subject");
    let subject = Subject::new("caller", "tenant-a").with_role("reader");
    let signed = SignedSubject::sign(&keys, subject, 2_000, [3; 16]).unwrap();
    signed.verify(&keys, 1_000).unwrap();

    let mut identity = signed.clone();
    identity.subject.identity_id = "admin".to_string();
    assert!(identity.verify(&keys, 1_000).is_err(), "identity tamper");

    let mut tenant = signed.clone();
    tenant.subject.tenant_id = "tenant-b".to_string();
    assert!(tenant.verify(&keys, 1_000).is_err(), "tenant tamper");

    let mut roles = signed.clone();
    roles.subject.roles.push("admin".to_string());
    assert!(
        roles.verify(&keys, 1_000).is_err(),
        "role escalation tamper"
    );

    let mut admin = signed.clone();
    admin.subject.is_global_admin = true;
    assert!(
        admin.verify(&keys, 1_000).is_err(),
        "global-admin flag tamper"
    );

    let mut signature = signed.clone();
    signature.signed.signature.clear();
    assert!(signature.verify(&keys, 1_000).is_err(), "unsigned subject");

    let foreign = keyring("unhappy-foreign");
    assert!(signed.verify(&foreign, 1_000).is_err(), "foreign keyring");
}

#[tokio::test]
async fn signed_authorizer_refuses_unsigned_wrong_type_and_unlisted() {
    let keys = keyring("unhappy-authorizer");
    let authorizer = SignedPolicyAuthorizer::<UnhappyPolicy>::new(keys.clone());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let signed = SignedSubject::sign(
        &keys,
        Subject::new("caller", "tenant-a"),
        now + 600,
        [5; 16],
    )
    .unwrap();

    // Allowlisted + signed: admitted.
    authorizer
        .authorize(
            "query",
            Some(&ResourceId::new("echo")),
            None,
            Some(Arc::new(signed.clone())),
        )
        .await
        .unwrap();

    // Unsigned: no signed subject in the data slot at all.
    assert!(
        authorizer
            .authorize("query", Some(&ResourceId::new("echo")), None, None)
            .await
            .is_err(),
        "missing signed subject"
    );

    // Wrong type in the slot (a bare identity string is not a signature).
    assert!(
        authorizer
            .authorize(
                "query",
                Some(&ResourceId::new("echo")),
                None,
                Some(Arc::new("caller".to_string())),
            )
            .await
            .is_err(),
        "wrong-type data slot"
    );

    // Signed but the resource is not on the allowlist.
    assert!(
        authorizer
            .authorize(
                "query",
                Some(&ResourceId::new("secret")),
                None,
                Some(Arc::new(signed.clone())),
            )
            .await
            .is_err(),
        "non-allowlisted resource"
    );

    // Signed tenant subject attempting the global-admin mutation.
    assert!(
        authorizer
            .authorize(
                "mutation",
                Some(&ResourceId::new("write")),
                None,
                Some(Arc::new(signed)),
            )
            .await
            .is_err(),
        "mutation without global-admin"
    );

    // The static authorizer without a keyring cannot verify signed subjects:
    // it must refuse, never fall back to trusting the parsed subject.
    let keyless = StaticPolicyAuthorizer::<UnhappyPolicy>::new();
    let signed =
        SignedSubject::sign(&keys, Subject::new("caller", "tenant-a"), 2_000, [6; 16]).unwrap();
    assert!(
        keyless
            .authorize_query_signed(&signed, "echo", 1_000)
            .is_err(),
        "keyless signed verification fails closed"
    );
}

#[tokio::test]
async fn lock_registry_serializes_the_same_resource_under_contention() {
    // Bounded concurrency proof (the loom models cover the pool/breaker
    // state machines; the registry is a thin tokio-Mutex stripe, so the
    // honest gate here is a contention invariant, not a loom model).
    let registry = Arc::new(LockRegistry::new());
    let inside = Arc::new(AtomicUsize::new(0));
    let max_inside = Arc::new(AtomicUsize::new(0));
    let completed = Arc::new(AtomicUsize::new(0));

    let mut tasks = Vec::new();
    for _ in 0..32 {
        let registry = registry.clone();
        let inside = inside.clone();
        let max_inside = max_inside.clone();
        let completed = completed.clone();
        tasks.push(tokio::spawn(async move {
            let _guard = registry.acquire("same-resource").await;
            let now = inside.fetch_add(1, Ordering::SeqCst) + 1;
            max_inside.fetch_max(now, Ordering::SeqCst);
            tokio::task::yield_now().await;
            inside.fetch_sub(1, Ordering::SeqCst);
            completed.fetch_add(1, Ordering::SeqCst);
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    assert_eq!(completed.load(Ordering::SeqCst), 32, "every waiter ran");
    assert_eq!(
        max_inside.load(Ordering::SeqCst),
        1,
        "the same resource never had two holders"
    );
}

mod prop {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn subject_canonical_bytes_are_injective_over_fields(
            identity_a in ".{0,32}",
            tenant_a in ".{0,32}",
            identity_b in ".{0,32}",
            tenant_b in ".{0,32}",
            roles_a in proptest::collection::vec(".{0,16}", 0..4),
            roles_b in proptest::collection::vec(".{0,16}", 0..4),
            admin_a in any::<bool>(),
            admin_b in any::<bool>(),
        ) {
            // Length-prefixed canonical bytes: shifting bytes across a field
            // boundary (identity|tenant, role|role) can never produce the
            // same signed bytes for a different subject.
            let a = Subject {
                identity_id: identity_a,
                tenant_id: tenant_a,
                roles: roles_a,
                is_global_admin: admin_a,
            };
            let b = Subject {
                identity_id: identity_b,
                tenant_id: tenant_b,
                roles: roles_b,
                is_global_admin: admin_b,
            };
            if a != b {
                prop_assert_ne!(a.signed_canonical(), b.signed_canonical());
            }
        }
    }
}
