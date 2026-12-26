//! The in-memory repository.
//!
//! A `HashMap` behind a shared `RwLock`, satisfying
//! `daf_core::Repository` exactly as SQL would — including the try_update /
//! try_delete compare-and-swap edges.
use std::collections::HashMap;
use std::sync::Arc;

use daf_core::Repository;
use daf_core::{RepositoryError, ResourceId};

#[derive(Debug, Clone, Default)]
/// The in-memory `Repository`: a shared `RwLock` map for tests and for
/// embedders that need the facade semantics without a database.
pub struct MemoryRepository<T> {
    store: Arc<tokio::sync::RwLock<HashMap<String, T>>>,
}

impl<T: Clone + Send + Sync + 'static + serde::Serialize + std::fmt::Debug + PartialEq>
    MemoryRepository<T>
{
    /// An empty store; entries live as long as a clone of this handle does.
    pub fn new() -> Self {
        Self {
            store: Arc::new(tokio::sync::RwLock::new(HashMap::new())),
        }
    }
}

#[async_trait::async_trait]
impl<T: Clone + Send + Sync + 'static + serde::Serialize + std::fmt::Debug + PartialEq>
    Repository<T> for MemoryRepository<T>
{
    async fn get(&self, key: &ResourceId) -> Result<Option<Arc<T>>, RepositoryError> {
        if key.0.is_empty() {
            return Err(RepositoryError::new("resource_id must not be empty"));
        }
        let store = self.store.read().await;
        let value = store.get(&key.0).cloned();
        Ok(value.map(Arc::new))
    }

    async fn save(&self, key: &ResourceId, value: T) -> Result<(), RepositoryError> {
        if key.0.is_empty() {
            return Err(RepositoryError::new("resource_id must not be empty"));
        }
        let mut store = self.store.write().await;
        store.insert(key.0.clone(), value);
        Ok(())
    }

    async fn delete(&self, key: &ResourceId) -> Result<(), RepositoryError> {
        if key.0.is_empty() {
            return Err(RepositoryError::new("resource_id must not be empty"));
        }
        let mut store = self.store.write().await;
        store.remove(&key.0);
        Ok(())
    }

    async fn create(&self, value: T) -> Result<ResourceId, RepositoryError> {
        let mut store = self.store.write().await;
        // Never overwrite on an id collision: regenerate until fresh.
        loop {
            let resource_id = ResourceId::new(::ulid::Ulid::generate().to_string());
            if !store.contains_key(&resource_id.0) {
                store.insert(resource_id.0.clone(), value);
                return Ok(resource_id);
            }
        }
    }

    async fn try_update(
        &self,
        key: &ResourceId,
        expected: &T,
        update: Box<dyn FnOnce(T) -> T + Send + 'static>,
    ) -> Result<Option<T>, RepositoryError> {
        if key.0.is_empty() {
            return Err(RepositoryError::new("resource_id must not be empty"));
        }
        let mut store = self.store.write().await;
        let current = match store.get(&key.0) {
            Some(v) => v,
            None => return Ok(None),
        };

        if !Self::values_equal(current, expected) {
            return Ok(None);
        }

        let new_value = update(current.clone());
        store.insert(key.0.clone(), new_value.clone());
        Ok(Some(new_value))
    }

    async fn try_delete(&self, key: &ResourceId, expected: &T) -> Result<bool, RepositoryError> {
        if key.0.is_empty() {
            return Err(RepositoryError::new("resource_id must not be empty"));
        }
        let mut store = self.store.write().await;
        let current = match store.get(&key.0) {
            Some(v) => v,
            None => return Ok(false),
        };

        if !Self::values_equal(current, expected) {
            return Ok(false);
        }

        store.remove(&key.0);
        Ok(true)
    }
}

impl<T: Clone + Send + Sync + 'static + serde::Serialize + std::fmt::Debug + PartialEq>
    MemoryRepository<T>
{
    fn values_equal(a: &T, b: &T) -> bool {
        a == b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> MemoryRepository<String> {
        MemoryRepository::new()
    }

    #[tokio::test]
    async fn save_get_overwrite_and_absent() {
        let repo = repo();
        let key = ResourceId::new("a");
        assert_eq!(repo.get(&key).await.unwrap(), None);
        repo.save(&key, "one".to_string()).await.unwrap();
        assert_eq!(
            repo.get(&key).await.unwrap().as_deref(),
            Some(&"one".to_string())
        );
        repo.save(&key, "two".to_string()).await.unwrap();
        assert_eq!(
            repo.get(&key).await.unwrap().as_deref(),
            Some(&"two".to_string())
        );
    }

    #[tokio::test]
    async fn delete_present_and_absent_both_succeed() {
        let repo = repo();
        let key = ResourceId::new("a");
        repo.delete(&key).await.unwrap();
        repo.save(&key, "one".to_string()).await.unwrap();
        repo.delete(&key).await.unwrap();
        assert_eq!(repo.get(&key).await.unwrap(), None);
    }

    #[tokio::test]
    async fn create_allocates_distinct_retrievable_ids() {
        let repo = repo();
        let first = repo.create("one".to_string()).await.unwrap();
        let second = repo.create("two".to_string()).await.unwrap();
        assert_ne!(first, second);
        assert!(!first.0.is_empty());
        assert_eq!(
            repo.get(&first).await.unwrap().as_deref(),
            Some(&"one".to_string())
        );
        assert_eq!(
            repo.get(&second).await.unwrap().as_deref(),
            Some(&"two".to_string())
        );
    }

    #[tokio::test]
    async fn try_update_applies_only_on_expected_value() {
        let repo = repo();
        let key = ResourceId::new("a");
        repo.save(&key, "one".to_string()).await.unwrap();
        // Lost race: stored value moved on, nothing is written.
        let lost = repo
            .try_update(&key, &"stale".to_string(), Box::new(|_| "bad".to_string()))
            .await
            .unwrap();
        assert_eq!(lost, None);
        assert_eq!(
            repo.get(&key).await.unwrap().as_deref(),
            Some(&"one".to_string())
        );
        // Won race: update sees the current value.
        let won = repo
            .try_update(&key, &"one".to_string(), Box::new(|v| format!("{v}+")))
            .await
            .unwrap();
        assert_eq!(won.as_deref(), Some("one+"));
        assert_eq!(
            repo.get(&key).await.unwrap().as_deref(),
            Some(&"one+".to_string())
        );
        // Absent key: no creation through the CAS edge.
        let absent = repo
            .try_update(
                &ResourceId::new("missing"),
                &"x".to_string(),
                Box::new(|_| "y".to_string()),
            )
            .await
            .unwrap();
        assert_eq!(absent, None);
    }

    #[tokio::test]
    async fn try_delete_requires_expected_value() {
        let repo = repo();
        let key = ResourceId::new("a");
        assert!(!repo.try_delete(&key, &"one".to_string()).await.unwrap());
        repo.save(&key, "one".to_string()).await.unwrap();
        assert!(!repo.try_delete(&key, &"stale".to_string()).await.unwrap());
        assert_eq!(
            repo.get(&key).await.unwrap().as_deref(),
            Some(&"one".to_string())
        );
        assert!(repo.try_delete(&key, &"one".to_string()).await.unwrap());
        assert_eq!(repo.get(&key).await.unwrap(), None);
    }

    #[tokio::test]
    async fn clones_share_the_store() {
        let repo = repo();
        let clone = repo.clone();
        let key = ResourceId::new("a");
        clone.save(&key, "one".to_string()).await.unwrap();
        assert_eq!(
            repo.get(&key).await.unwrap().as_deref(),
            Some(&"one".to_string())
        );
    }
}
