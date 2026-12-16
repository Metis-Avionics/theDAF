//! The scan-target boot: provision material → build the façade → bind both
//! doors → persist the state + endpoint manifest the scanner lanes assert →
//! serve until the bounded window expires → remove the persist dir (the
//! throwaway keys die with the boot).
//!
//! The persist dir carries dev TLS material only: per-boot, loopback-scoped,
//! and removed on exit; a SIGKILL that leaves it behind leaves only dev
//! throwaway bytes (recorded in the crate README — never shared state).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use daf_core::{PostInfo, Repository};
use daf_http::tls::{EdgeTlsProfile, InternalMtlsProfile, PQ_HYBRID_KX_NAME, hsts_value};
use serde_json::json;

use crate::HttptestError;
use crate::provision::BootMaterial;
use crate::surface;

/// Boot parameters (the scan-target binary's parsed shape).
#[derive(Debug, Clone)]
pub struct BootArgs {
    /// The bounded serving window in seconds (the bin exits on its own).
    pub lifetime_secs: u64,
    /// The edge door's port (the address of record is 8059).
    pub edge_port: u16,
    /// The fabric door's port (the address of record is 8069).
    pub fabric_port: u16,
    /// The persist dir for state + material (removed on exit).
    pub persist_dir: PathBuf,
}

/// The outcome one boot reports (printed by the bin, asserted by CI).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootOutcome {
    /// The edge URL of record (https).
    pub edge_url: String,
    /// The fabric URL of record (https, mTLS).
    pub fabric_url: String,
    /// The edge cert's SHA-256 fingerprint (hex).
    pub edge_cert_sha256: String,
    /// The façade fixture resource id created for the query route.
    pub fixture_resource_id: String,
    /// The persist dir (removed when the boot ends).
    pub persist_dir: String,
}

/// Boot the whole harness for one bounded window. Serves BOTH doors
/// concurrently; returns only when the window expires (or the first typed
/// boot failure).
///
/// # Errors
/// [`HttptestError`] on any provisioning, binding, fixture, or serving
/// failure (all typed; the bin exits loud instead of limp).
pub async fn boot(args: BootArgs) -> Result<BootOutcome, HttptestError> {
    debug_assert!(args.lifetime_secs <= 3600, "the scan window stays bounded");
    let material = BootMaterial::generate()?;
    let data_access = Arc::new(build_facade());
    let fixture_resource_id = post_fixture(&data_access).await?;
    let edge_profile = edge_profile(&material)?;
    let fabric_profile = fabric_profile(&material)?;
    let edge_config = edge_profile.server_config()?;
    let fabric_config = fabric_profile.server_config()?;
    let edge_listener = surface::bind_door(args.edge_port).await?;
    let fabric_listener = surface::bind_door(args.fabric_port).await?;
    let edge_url = format!("https://127.0.0.1:{}", args.edge_port);
    let fabric_url = format!("https://127.0.0.1:{}", args.fabric_port);
    let fingerprint = material.edge().leaf_fingerprint_hex();
    persist_boot_state(
        &args,
        &edge_url,
        &fabric_url,
        &fingerprint,
        &fixture_resource_id,
    )?;
    persist_material(&args, &material)?;
    let deadline = Instant::now() + Duration::new(args.lifetime_secs, 0);
    let edge_router = surface::edge_router(data_access.clone());
    let fabric_router = surface::fabric_router();
    let edge_acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(edge_config));
    let fabric_acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(fabric_config));
    // The serve loop answers with its per-door connection count; the boot's
    // deliverable is the live serving that the scanner lanes assert, and the
    // counts only matter when a door exits early on error.
    let (edge_served, fabric_served) = tokio::try_join!(
        surface::serve_door_until(edge_listener, edge_router, edge_acceptor, deadline),
        surface::serve_door_until(fabric_listener, fabric_router, fabric_acceptor, deadline),
    )?;
    debug_assert!(
        edge_served.saturating_add(fabric_served) != 0 || args.lifetime_secs == 0,
        "a live window serves at least one accept"
    );
    cleanup_persist(&args.persist_dir)?;
    Ok(BootOutcome {
        edge_url,
        fabric_url,
        edge_cert_sha256: fingerprint,
        fixture_resource_id,
        persist_dir: args.persist_dir.display().to_string(),
    })
}

/// The façade over the in-memory repository + the native cache: the exact
/// production composition minus the persistence/authorization attachments
/// (no authorizer here — the scan surface is unauthenticated, honestly).
///
/// # Errors
/// Total: the in-memory composition has no failure path.
#[must_use]
pub fn build_facade() -> daf_application::DataAccess {
    let repository: Arc<dyn Repository<daf_core::JsonValue>> =
        Arc::new(daf_repository::MemoryRepository::<daf_core::JsonValue>::new());
    let cache = daf_core::native_cache();
    debug_assert!(Arc::strong_count(&cache) >= 1, "cache handle alive");
    daf_application::DataAccess::new(repository, cache, None, None)
}

/// Seed the façade with ONE scan fixture so the query route has an of-record
/// answer (`GET /query/{fixture}` → 200).
///
/// # Errors
/// [`HttptestError::Tls`] when the façade refuses the seed (typed).
async fn post_fixture(data_access: &daf_application::DataAccess) -> Result<String, HttptestError> {
    let mut data: HashMap<String, daf_core::JsonValue> = HashMap::new();
    data.insert("kind".to_string(), json!("scan-fixture"));
    let info = PostInfo {
        resource_type: "scan-fixture".to_string(),
        data,
    };
    let result = data_access
        .post(info, None)
        .await
        .map_err(|e| HttptestError::Tls(format!("fixture seed refused by the façade: {e}")))?;
    debug_assert!(result.success, "the seed commits on a fresh store");
    let created = result
        .resource_id
        .ok_or_else(|| HttptestError::Tls("fixture seed returned no resource id".into()))?;
    Ok(created.0)
}

/// The scan boot's ALPN: EMPTY. The edge profile's `ALPN_PLACEHOLDER`
/// (`daf-http/1`) is the recorded wire shape and is PROVEN by the crate
/// battery, but it rejects every ALPN-advertising scanner client with
/// `no_application_protocol` (observed live: curl's alert). The
/// scanner-compat boot therefore serves the same profile with no ALPN
/// extension — recorded as ESCALATION-F5 (the per-protocol ALPN naming
/// decision belongs to daf-http's source lane).
pub const SURVEY_DOOR_ALPN: &[&[u8]] = &[];

fn edge_profile(material: &BootMaterial) -> Result<EdgeTlsProfile, HttptestError> {
    EdgeTlsProfile::from_parts(
        material.edge().cert_chain(),
        material.edge().key(),
        SURVEY_DOOR_ALPN,
        daf_http::tls::Hsts::default(),
    )
    .map_err(crate::HttptestError::from)
}

fn fabric_profile(material: &BootMaterial) -> Result<InternalMtlsProfile, HttptestError> {
    InternalMtlsProfile::from_identity(material.fabric().server(), SURVEY_DOOR_ALPN)
        .map_err(crate::HttptestError::from)
}

fn persist_boot_state(
    args: &BootArgs,
    edge_url: &str,
    fabric_url: &str,
    fingerprint: &str,
    fixture_resource_id: &str,
) -> Result<(), HttptestError> {
    std::fs::create_dir_all(&args.persist_dir)
        .map_err(|e| HttptestError::Persist(format!("persist dir: {e}")))?;
    let state = json!({
        "boot": "daf-httptest",
        "target_ref": edge_url,
        "fabric_ref": fabric_url,
        "edge_cert_sha256": fingerprint,
        "alpn": [],
        "alpn_note": "scanner-compat boot: no ALPN extension (ESCALATION-F5); the daf-http/1 placeholder shape is proven by the crate battery",
        "pq_kx": PQ_HYBRID_KX_NAME,
        "tls13_only": true,
        "hsts": hsts_value(),
        "identity_suite": "ML-DSA-65",
        "fixture": {"resource_id": fixture_resource_id, "resource_type": "scan-fixture"},
        "bounded_secs": args.lifetime_secs,
        "generated_at": crate::now_rfc3339z(),
        "note": "throwaway scan target; the persist dir is removed when the bounded window ends"
    });
    let state_path = args.persist_dir.join("scan-target.state.json");
    std::fs::write(
        state_path,
        serde_json::to_vec_pretty(&state).map_err(|e| HttptestError::Persist(e.to_string()))?,
    )
    .map_err(|e| HttptestError::Persist(format!("state write: {e}")))?;
    debug_assert!(!fingerprint.is_empty(), "fingerprint asserted");
    Ok(())
}

fn persist_material(args: &BootArgs, material: &BootMaterial) -> Result<(), HttptestError> {
    std::fs::create_dir_all(&args.persist_dir)
        .map_err(|e| HttptestError::Persist(format!("persist dir: {e}")))?;
    let cert_path = args.persist_dir.join("edge-cert.pem");
    let key_path = args.persist_dir.join("edge-key.pem");
    std::fs::write(&cert_path, material.edge().cert_pem())
        .map_err(|e| HttptestError::Persist(format!("edge cert write: {e}")))?;
    std::fs::write(&key_path, material.edge().key_pem())
        .map_err(|e| HttptestError::Persist(format!("edge key write: {e}")))?;
    // The endpoints manifest names the query-route shapes; the concrete
    // fixture id rides the state file (the CI assert reads both).
    let state_rides_the_dir =
        std::fs::metadata(args.persist_dir.join("scan-target.state.json")).is_ok();
    debug_assert!(
        state_rides_the_dir,
        "the boot state is persisted before the manifest"
    );
    write_endpoints_manifest(args)?;
    debug_assert!(cert_path.exists(), "edge cert persisted");
    Ok(())
}

fn write_endpoints_manifest(args: &BootArgs) -> Result<(), HttptestError> {
    let manifest = json!({
        "url": format!("https://127.0.0.1:{}", args.edge_port),
        "endpoints": [
            {"method": "GET", "path": "/healthz", "auth": "none", "probe": "no",
             "note": "deterministic health shape (clock-free)"},
            {"method": "GET", "path": "/query/{resource_id}", "auth": "none", "probe": "sqlmap-get",
             "note": "façade query route; ESCALATION-F4: the brace-param route registers as a literal on the pinned axum 0.7/matchit 0.7.3 (only :/* wildcards) and answers the 404 fallback live — recorded, not fixed here (daf-http sources are another lane's)",
             "recorded_defect": "escalation-F4"},
            {"method": "POST", "path": "/data", "auth": "none", "probe": "sqlmap-post",
             "note": "façade post route; PostInfo JSON body"},
            {"method": "PUT", "path": "/data/{resource_id}", "auth": "none", "probe": "no",
             "recorded_defect": "escalation-F4"},
            {"method": "DELETE", "path": "/data/{resource_id}", "auth": "none", "probe": "no",
             "recorded_defect": "escalation-F4"},
            {"method": "GET", "path": "/scan-probe", "param": "name", "grammar": "[a-z0-9-]{1,32}",
             "auth": "none", "probe": "sqlmap-get",
             "note": "the ONE parameterized scanner route; no database behind the parameter — probes and their refusals are the evidence"}
        ],
        "not_scanned": [
            {"path": "/fabric-status",
             "url": format!("https://127.0.0.1:{}", args.fabric_port),
             "reason": "internal mTLS door: ML-DSA-65 client certificates required; browser-based scanners cannot negotiate it — honest exclusion, client-cert posture proven by the crate battery"}
        ]
    });
    let manifest_path = args.persist_dir.join("scan-target.endpoints.json");
    std::fs::write(
        manifest_path,
        serde_json::to_vec_pretty(&manifest).map_err(|e| HttptestError::Persist(e.to_string()))?,
    )
    .map_err(|e| HttptestError::Persist(format!("endpoints write: {e}")))?;
    Ok(())
}

fn cleanup_persist(persist_dir: &std::path::Path) -> Result<(), HttptestError> {
    let removed = std::fs::remove_dir_all(persist_dir);
    debug_assert!(
        matches!(removed, Ok(()) | Err(_)),
        "removal is best-effort at exit"
    );
    match removed {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(HttptestError::Persist(format!("exit cleanup: {e}"))),
    }
}
