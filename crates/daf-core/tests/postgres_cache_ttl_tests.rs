//! TTL enforcement tests for the DAF-provided `thesix::CacheTier`s (issue #73).
//!
//! Before the fix, both `PostgresCache::set` and `MokaCache::set` named their
//! TTL parameter `_ttl` and discarded it: an entry written with a TTL was
//! returned forever. These tests pin the documented semantics for both tiers:
//!
//! * `None` — never expires.
//! * `Some(d)`, `d > 0` — expires `d` after the `set`.
//! * `Some(Duration::ZERO)` — already elapsed; an immediate miss.
//!
//! The `PostgresCache` tests are integration tests: they run only when
//! `DAF_TEST_POSTGRES_URL` names a reachable database (e.g.
//! `postgres://postgres@127.0.0.1:54329/postgres`). When it is unset they
//! print a visible skip notice and return — they never silently pass as if
//! they had run. The `MokaCache` tests need no database and always run.
//!
//! Regression discipline: `postgres_cache_ttl_expiry` and
//! `moka_cache_ttl_expiry` fail against the pre-fix implementation (the entry
//! is still returned after the TTL elapses) and pass after it.

use std::time::Duration;

use daf_core::{MokaCache, PostgresCache};
use thesix::CacheTier;

/// Returns the configured test database URL, or prints why the Postgres
/// tests are not running in this environment.
fn postgres_url() -> Option<String> {
    match std::env::var("DAF_TEST_POSTGRES_URL") {
        Ok(url) if !url.is_empty() => Some(url),
        _ => {
            eprintln!(
                "SKIPPING PostgresCache TTL tests: DAF_TEST_POSTGRES_URL is not set. \
                 These tests require a reachable PostgreSQL and do not pass vacuously."
            );
            None
        }
    }
}

/// A per-test table name, so parallel tests never share rows.
fn test_table(test: &str) -> String {
    format!("daf_ttl_test_{test}_{}", std::process::id())
}

async fn postgres_cache(test: &str) -> Option<(sqlx::PgPool, PostgresCache<Vec<u8>>, String)> {
    let url = postgres_url()?;
    let pool = sqlx::PgPool::connect(&url)
        .await
        .expect("DAF_TEST_POSTGRES_URL must name a reachable database");
    let table = test_table(test);
    let drop = format!("DROP TABLE IF EXISTS \"{table}\"");
    sqlx::query(&drop).execute(&pool).await.ok();
    let cache = PostgresCache::<Vec<u8>>::new(pool.clone(), table.clone())
        .await
        .expect("cache constructs");
    Some((pool, cache, table))
}

#[tokio::test]
async fn postgres_cache_ttl_expiry() {
    let Some((pool, cache, table)) = postgres_cache("expiry").await else {
        return;
    };
    let key = thesix::KeyRef(b"ttl-key".as_slice());

    cache
        .set(
            &key,
            b"short-lived".to_vec(),
            Some(Duration::from_millis(100)),
        )
        .await
        .expect("set succeeds");
    assert_eq!(
        cache.get(&key).await.expect("get succeeds"),
        Some(b"short-lived".to_vec()),
        "the entry must be visible before its TTL elapses"
    );
    assert!(
        cache.contains(&key).await.expect("contains succeeds"),
        "contains must agree before expiry"
    );

    tokio::time::sleep(Duration::from_millis(300)).await;

    assert_eq!(
        cache.get(&key).await.expect("get succeeds"),
        None,
        "an entry past its TTL must be a miss (pre-fix it was returned forever)"
    );
    assert!(
        !cache.contains(&key).await.expect("contains succeeds"),
        "contains must report an expired entry as absent"
    );

    let drop = format!("DROP TABLE IF EXISTS \"{table}\"");
    sqlx::query(&drop).execute(&pool).await.ok();
}

#[tokio::test]
async fn postgres_cache_no_ttl_never_expires() {
    let Some((pool, cache, table)) = postgres_cache("no_ttl").await else {
        return;
    };
    let key = thesix::KeyRef(b"forever-key".as_slice());

    cache
        .set(&key, b"kept".to_vec(), None)
        .await
        .expect("set succeeds");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        cache.get(&key).await.expect("get succeeds"),
        Some(b"kept".to_vec()),
        "a None TTL must never expire"
    );
    assert!(cache.contains(&key).await.expect("contains succeeds"));

    let drop = format!("DROP TABLE IF EXISTS \"{table}\"");
    sqlx::query(&drop).execute(&pool).await.ok();
}

#[tokio::test]
async fn postgres_cache_zero_ttl_is_an_immediate_miss() {
    let Some((pool, cache, table)) = postgres_cache("zero_ttl").await else {
        return;
    };
    let key = thesix::KeyRef(b"zero-key".as_slice());

    cache
        .set(&key, b"gone".to_vec(), Some(Duration::ZERO))
        .await
        .expect("set succeeds");
    assert_eq!(
        cache.get(&key).await.expect("get succeeds"),
        None,
        "a zero TTL is already elapsed: the entry must be a miss immediately"
    );
    assert!(
        !cache.contains(&key).await.expect("contains succeeds"),
        "contains must agree for a zero TTL"
    );

    let drop = format!("DROP TABLE IF EXISTS \"{table}\"");
    sqlx::query(&drop).execute(&pool).await.ok();
}

#[tokio::test]
async fn postgres_cache_migrates_a_pre_ttl_table() {
    let Some(url) = postgres_url() else { return };
    let pool = sqlx::PgPool::connect(&url)
        .await
        .expect("DAF_TEST_POSTGRES_URL must name a reachable database");
    let table = test_table("migration");
    let drop = format!("DROP TABLE IF EXISTS \"{table}\"");
    sqlx::query(&drop).execute(&pool).await.ok();

    // A table in the pre-fix shape: no `expires_at` column, one live row.
    let create_old =
        format!("CREATE TABLE \"{table}\" (key BYTEA PRIMARY KEY, value BYTEA NOT NULL)");
    sqlx::query(&create_old).execute(&pool).await.unwrap();
    let insert_old = format!("INSERT INTO \"{table}\" (key, value) VALUES ($1, $2)");
    sqlx::query(&insert_old)
        .bind(b"legacy-key".as_slice())
        .bind(b"legacy-value".to_vec())
        .execute(&pool)
        .await
        .unwrap();

    // Construction must migrate the table in place...
    let cache = PostgresCache::<Vec<u8>>::new(pool.clone(), table.clone())
        .await
        .expect("cache constructs over a pre-TTL table");

    // ...and the legacy row must still be served: its `expires_at` is NULL,
    // which the migration defines as "never expires" — the pre-fix behaviour
    // for data written before TTL existed.
    let legacy = thesix::KeyRef(b"legacy-key".as_slice());
    assert_eq!(
        cache.get(&legacy).await.expect("get succeeds"),
        Some(b"legacy-value".to_vec()),
        "a pre-migration row must survive the migration and remain readable"
    );

    // TTL writes work against the migrated table.
    let fresh = thesix::KeyRef(b"fresh-key".as_slice());
    cache
        .set(&fresh, b"fresh".to_vec(), Some(Duration::from_millis(100)))
        .await
        .expect("set succeeds on migrated table");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        cache.get(&fresh).await.expect("get succeeds"),
        None,
        "TTL must be enforced on a migrated table"
    );

    sqlx::query(&drop).execute(&pool).await.ok();
}

#[tokio::test]
async fn moka_cache_ttl_expiry() {
    let cache = MokaCache::<Vec<u8>>::new(16);
    let key = thesix::KeyRef(b"ttl-key".as_slice());

    cache
        .set(
            &key,
            b"short-lived".to_vec(),
            Some(Duration::from_millis(100)),
        )
        .await
        .expect("set succeeds");
    assert_eq!(
        cache.get(&key).await.expect("get succeeds"),
        Some(b"short-lived".to_vec())
    );
    assert!(cache.contains(&key).await.expect("contains succeeds"));

    tokio::time::sleep(Duration::from_millis(300)).await;

    assert_eq!(
        cache.get(&key).await.expect("get succeeds"),
        None,
        "an entry past its TTL must be a miss (pre-fix it was returned forever)"
    );
    assert!(
        !cache.contains(&key).await.expect("contains succeeds"),
        "contains must report an expired entry as absent"
    );
}

#[tokio::test]
async fn moka_cache_no_ttl_never_expires() {
    let cache = MokaCache::<Vec<u8>>::new(16);
    let key = thesix::KeyRef(b"forever-key".as_slice());

    cache
        .set(&key, b"kept".to_vec(), None)
        .await
        .expect("set succeeds");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        cache.get(&key).await.expect("get succeeds"),
        Some(b"kept".to_vec()),
        "a None TTL must never expire"
    );
    assert!(cache.contains(&key).await.expect("contains succeeds"));
}

#[tokio::test]
async fn moka_cache_zero_ttl_is_an_immediate_miss() {
    let cache = MokaCache::<Vec<u8>>::new(16);
    let key = thesix::KeyRef(b"zero-key".as_slice());

    cache
        .set(&key, b"gone".to_vec(), Some(Duration::ZERO))
        .await
        .expect("set succeeds");
    assert_eq!(
        cache.get(&key).await.expect("get succeeds"),
        None,
        "a zero TTL is already elapsed: the entry must be a miss immediately"
    );
    assert!(!cache.contains(&key).await.expect("contains succeeds"));
}
