//! The surface mitred consumes: since the F-1 full move (2026-12-31) these
//! names are daf-six's own definitions, and daf-core re-exports them — the
//! identity assertions below pin that the two crates name the SAME types.

use daf_six::{
    CacheError, DafCache, DafCacheExt, DafCacheValue, Generation, MokaCache, cache_context,
    native_cache,
};

#[test]
fn facade_types_are_daf_core_types() {
    // daf-core re-exports daf-six's very types, not shapes of its own.
    let generation: daf_core::Generation = daf_six::Generation::default();
    assert_eq!(generation, Generation::Missing);

    let err: daf_core::CacheError = daf_six::CacheError::new("facade");
    assert_eq!(err.to_string(), "cache error: facade");

    fn takes_native_cache(_cache: &DafCache) {}
    takes_native_cache(&native_cache());
}

#[test]
fn the_cache_error_mapping_applies_through_the_facade() {
    // The From<thesix::CacheError> mapping lives in daf-six (the orphan rule
    // homes it with the error's definition) and therefore applies verbatim
    // to daf-core's re-export of the error.
    let mapped: CacheError = thesix::CacheError::Miss.into();
    assert_eq!(mapped.to_string(), "cache error: cache miss");
}

#[tokio::test]
async fn facade_surface_round_trips_through_daf_six() {
    let cache = native_cache();

    // daf_set / daf_get over the re-exported extension trait, plus the miss
    // sentinel mapping (`thesix::CacheError::Miss` -> `Ok(None)`).
    cache
        .daf_set("facade", DafCacheValue::Plain(b"v".to_vec()))
        .await
        .unwrap();
    assert_eq!(
        cache.daf_get("facade").await.unwrap(),
        Some(DafCacheValue::Plain(b"v".to_vec()))
    );
    assert_eq!(cache.daf_get("absent").await.unwrap(), None);

    // The generation control plane is daf-six's `Generation` wrapper.
    let g = cache.daf_bump_generation("facade").await.unwrap();
    assert!(matches!(g, Generation::Valid(_)));
    assert_eq!(cache.daf_generation("facade").await.unwrap(), g);

    // remove/invalidate complete the extension trait without the banned
    // delete_prefix/shake/clear surface.
    cache.daf_invalidate("facade").await.unwrap();
    cache.daf_remove("facade").await.unwrap();
    assert_eq!(cache.daf_get("facade").await.unwrap(), None);

    // The internal context is the service principal with a framed tenant.
    let ctx = cache_context();
    assert_eq!(ctx.identity().principal, "daf-service");
    assert_eq!(ctx.identity().tenant, "daf");
}

#[tokio::test]
async fn moka_cache_is_the_user_selected_tier() {
    use thesix::CacheTier;

    let moka = MokaCache::<DafCacheValue>::new(64);
    assert_eq!(moka.name(), "daf-moka");
    assert!(matches!(moka.backend(), thesix::BackendKind::Moka));
    assert!(matches!(moka.tier_id(), thesix::TierId::L1));
    assert_eq!(moka.capacity(), Some(64));
}
