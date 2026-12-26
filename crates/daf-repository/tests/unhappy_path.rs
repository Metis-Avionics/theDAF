//! Unhappy-path proofs for the in-memory repository CAS edges: missing keys
//! and stale expectations refuse without side effects.

use daf_core::{Repository, ResourceId};
use daf_repository::MemoryRepository;

#[tokio::test]
async fn cas_edges_refuse_missing_and_stale_without_side_effects() {
    let repo = MemoryRepository::<String>::new();
    let missing = ResourceId::new("missing");
    assert_eq!(repo.get(&missing).await.unwrap(), None, "get missing");
    assert_eq!(
        repo.try_update(
            &missing,
            &"old".to_string(),
            Box::new(|_| "new".to_string())
        )
        .await
        .unwrap(),
        None,
        "try_update missing"
    );
    assert!(
        !repo.try_delete(&missing, &"old".to_string()).await.unwrap(),
        "try_delete missing"
    );
    // Deleting a missing key is an idempotent no-op, not an error.
    repo.delete(&missing).await.unwrap();

    let id = repo.create("v1".to_string()).await.unwrap();
    // Stale expectation: neither update nor delete lands.
    assert_eq!(
        repo.try_update(&id, &"stale".to_string(), Box::new(|_| "v2".to_string()))
            .await
            .unwrap(),
        None,
        "try_update with stale expectation"
    );
    assert!(
        !repo.try_delete(&id, &"stale".to_string()).await.unwrap(),
        "try_delete with stale expectation"
    );
    assert_eq!(
        repo.get(&id).await.unwrap().map(|v| (*v).clone()),
        Some("v1".to_string()),
        "refused CAS left the value untouched"
    );
    // Matching expectation still works after the refusals.
    assert_eq!(
        repo.try_update(&id, &"v1".to_string(), Box::new(|_| "v2".to_string()))
            .await
            .unwrap(),
        Some("v2".to_string())
    );
}
