//! The façade surface mitred consumes: daf-six carries no definitions of its
//! own — every name here is daf-core's, and the behavior flows through.

use daf_six::{
    CacheError, DafCache, DafCacheExt, DafCacheValue, Generation, MokaCache, cache_context,
    native_cache,
};

#[test]
fn facade_types_are_daf_core_types() {
    // daf-six re-exports daf-core's very types, not shapes of its own.
    let generation: daf_core::Generation = daf_six::Generation::default();
    assert_eq!(generation, Generation::Missing);

    let err: daf_core::CacheError = daf_six::CacheError::new("facade");
    assert_eq!(err.to_string(), "cache error: facade");

    fn takes_native_cache(_cache: &DafCache) {}
    takes_native_cache(&native_cache());
}

#[test]
fn the_cache_error_mapping_applies_through_the_facade() {
    // The From<thesix::CacheError> mapping lives in daf-core and therefore
    // applies verbatim to the re-exported error.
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

    // The generation control plane is daf-core's `Generation` wrapper.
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

#[tokio::test]
async fn facade_absent_keys_and_repeated_invalidation_are_safe() {
    let cache = native_cache();
    // Absent-key operations are typed/empty results, never panics.
    assert_eq!(cache.daf_get("absent-unhappy").await.unwrap(), None);
    cache.daf_remove("absent-unhappy").await.unwrap();
    cache.daf_invalidate("absent-unhappy").await.unwrap();
    cache.daf_invalidate("absent-unhappy").await.unwrap();

    // Generation is monotone across bumps and survives invalidation of the
    // value (invalidation must not rewind the control plane).
    let g1 = cache.daf_bump_generation("unhappy-gen").await.unwrap();
    cache
        .daf_set("unhappy-gen", DafCacheValue::Plain(b"v".to_vec()))
        .await
        .unwrap();
    cache.daf_invalidate("unhappy-gen").await.unwrap();
    let g2 = cache.daf_bump_generation("unhappy-gen").await.unwrap();
    assert_ne!(g1, g2, "generation advanced");
    assert_eq!(cache.daf_generation("unhappy-gen").await.unwrap(), g2);

    // Overwrite replaces; remove then get is a miss, not a stale read.
    cache
        .daf_set("unhappy-gen", DafCacheValue::Plain(b"new".to_vec()))
        .await
        .unwrap();
    cache.daf_remove("unhappy-gen").await.unwrap();
    assert_eq!(cache.daf_get("unhappy-gen").await.unwrap(), None);
}
