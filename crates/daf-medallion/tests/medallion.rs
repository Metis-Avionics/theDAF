//! End-to-end: bronze → silver → gold → daf-six ladder projection.

use daf_medallion::{
    BronzeStore, DEFAULT_MIN_COMPLETENESS, MedallionCache, MedallionError, to_gold, to_silver,
};
use serde_json::json;

fn gold_fixture() -> Vec<daf_medallion::GoldRecord> {
    let mut store = BronzeStore::new("acme").unwrap();
    store
        .ingest(
            "scanner",
            "ext-1",
            "2026-12-25T10:00:01Z",
            json!({
                "entity": "web-server-01",
                "kind": "observation",
                "observed_at": "2026-12-25T10:00:00Z",
                "attributes": {"port": 443},
                "framework_refs": {"attack": ["T1190"], "cwe": ["CWE-79"]}
            }),
            None,
        )
        .unwrap();
    let (silver, quarantine) = to_silver(&store).unwrap();
    assert!(quarantine.is_empty());
    let (gold, held) = to_gold(&silver, "acme", DEFAULT_MIN_COMPLETENESS).unwrap();
    assert!(held.is_empty());
    gold
}

#[tokio::test]
async fn gold_publishes_and_fetches_over_daf_six() {
    let gold = gold_fixture();
    let cache = MedallionCache::new();
    assert_eq!(cache.publish_gold(&gold).await.unwrap(), 1);
    let fetched = cache
        .fetch_gold("acme", &gold[0].gold_id)
        .await
        .unwrap()
        .expect("gold record on the ladder");
    assert_eq!(fetched, gold[0]);
    assert!(fetched.report_ready);
}

#[tokio::test]
async fn gold_fetch_miss_and_cross_tenant_are_clean() {
    let gold = gold_fixture();
    let cache = MedallionCache::new();
    cache.publish_gold(&gold).await.unwrap();
    // Unknown id: miss, not error.
    assert_eq!(cache.fetch_gold("acme", "gld_missing").await.unwrap(), None);
    // Same id under another tenant: framed key misses; no cross-tenant read.
    assert_eq!(
        cache.fetch_gold("other", &gold[0].gold_id).await.unwrap(),
        None
    );
}

#[tokio::test]
async fn publish_refuses_empty_tenant_or_id() {
    let mut gold = gold_fixture();
    gold[0].tenant = String::new();
    let cache = MedallionCache::new();
    assert!(matches!(
        cache.publish_gold(&gold).await,
        Err(MedallionError::GoldCache(_))
    ));
}
