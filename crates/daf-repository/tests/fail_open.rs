//! Fail-open sweep regressions (2026-12-19): empty resource ids refused
//! typed at every repository verb, in every profile.

use daf_core::{Repository, ResourceId};
use daf_repository::MemoryRepository;

#[tokio::test]
async fn empty_resource_id_refused_at_every_verb() {
    let repo = MemoryRepository::<String>::new();
    let empty = ResourceId::new("");
    assert!(repo.get(&empty).await.is_err(), "get");
    assert!(repo.save(&empty, "v".to_string()).await.is_err(), "save");
    assert!(repo.delete(&empty).await.is_err(), "delete");
    assert!(
        repo.try_update(&empty, &"old".to_string(), Box::new(|_| "new".to_string()))
            .await
            .is_err(),
        "try_update"
    );
    assert!(
        repo.try_delete(&empty, &"old".to_string()).await.is_err(),
        "try_delete"
    );
}
