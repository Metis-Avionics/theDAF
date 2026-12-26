//! `DataAccessFactory` behaviour tests (legacy adapter surface).
#![allow(deprecated)]
use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use daf_application::DataAccessFactory;
use daf_core::{
    Algorithm, AlgorithmError, AlgorithmStats, Authorizer, DafCache, JsonValue, PostInfo,
    Repository, ResourceId, UserId, native_cache,
};
use daf_repository::MemoryRepository;

struct NoopAuthorizer;

#[async_trait]
impl Authorizer for NoopAuthorizer {
    async fn authorize(
        &self,
        _operation: &str,
        _resource_id: Option<&ResourceId>,
        _user: Option<&UserId>,
        _data: Option<Arc<dyn std::any::Any + Send + Sync>>,
    ) -> Result<(), daf_core::AuthorizationError> {
        Ok(())
    }
}

struct CountingAlgorithm;

#[async_trait]
impl Algorithm for CountingAlgorithm {
    async fn execute(
        &self,
        _input: Arc<dyn std::any::Any + Send + Sync>,
    ) -> Result<Arc<dyn std::any::Any + Send + Sync>, AlgorithmError> {
        Ok(Arc::new(1_i64))
    }

    async fn get_stats(&self) -> Result<AlgorithmStats, AlgorithmError> {
        Ok(AlgorithmStats::new(1, 0, 1))
    }
}

#[tokio::test]
async fn test_factory_stores_dependencies() {
    let repo: Arc<dyn Repository<JsonValue>> = Arc::new(MemoryRepository::new());
    let cache: Arc<DafCache> = native_cache();
    let mut algorithms: HashMap<String, Arc<dyn Algorithm>> = HashMap::new();
    algorithms.insert("counting".to_string(), Arc::new(CountingAlgorithm));
    let authorizer: Arc<dyn Authorizer> = Arc::new(NoopAuthorizer);

    let factory = DataAccessFactory::new(repo, cache, Some(algorithms), Some(authorizer))
        .allow_unsigned_cache();
    let daf = factory.create();

    // Dependencies are proven wired behaviorally: there is deliberately
    // no `get_components` extraction to assert pointer identity through
    // (round-two sweep — extraction bypassed authorizer + generation).
    let result = daf
        .post(
            PostInfo {
                resource_type: "widget".to_string(),
                data: HashMap::new(),
            },
            None,
        )
        .await
        .unwrap();
    assert!(result.success);
}

#[tokio::test]
async fn test_factory_create_returns_usable_data_access() {
    let repo: Arc<dyn Repository<JsonValue>> = Arc::new(MemoryRepository::new());
    let cache: Arc<DafCache> = native_cache();

    let factory = DataAccessFactory::new(repo, cache, None, None)
        .allow_unauthenticated()
        .allow_unsigned_cache();
    let daf = factory.create();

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
