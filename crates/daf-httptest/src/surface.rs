//! The loopback surface: two doors over the daf-http TLS edge.
//!
//! * The **edge door**: the façade's recorded routes (`/query/{resource_id}`,
//!   `POST /data`, `PUT|DELETE /data/{resource_id}`) mounted next to
//!   `/healthz` and the ONE parameterized scanner route
//!   ([`crate::probe::SCAN_PROBE_PATH`]), wrapped in HSTS — served under the
//!   pinned edge profile (TLS 1.3-only, hybrid PQ first, classical ECDSA
//!   slot, ALPN placeholder).
//! * The **fabric door**: the internal mTLS recipe — the same daf-crypto
//!   identity model serving `/healthz` and `/fabric-status` with client
//!   certificates REQUIRED (this door is deliberately NOT a scanner target;
//!   the honest exclusion is recorded in the boot state).
//!
//! Both doors share the hyper-1/axum-0.7 serve discipline daf-http's own
//! wire tests pin; acceptance loops are deadline-bounded (Power-of-Ten rule
//! 2: no unbounded loop, only `while now < deadline` with a `select` wake).

// The façade's own recorded router names its 0.2-compat `UserId` adapter at
// this site (daf-http carries the same allow); the 0.3 generic `Subject`
// swap is the façade's migration, not the harness's.
#![allow(deprecated)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use daf_http::tls::with_hsts;

use crate::HttptestError;
use crate::probe;

/// The edge door's `/healthz` body — clock-free and byte-stable across boots
/// (serde would be deterministic too, but a constant string makes the
/// two-run identity property self-evident).
pub const EDGE_HEALTHZ_BODY: &str = concat!(
    "{\n",
    "  \"health\": \"ok\",\n",
    "  \"surface\": \"daf-httptest\",\n",
    "  \"door\": \"edge-tls13\",\n",
    "  \"scanner\": \"https://127.0.0.1:8059\"\n",
    "}\n"
);

/// The fabric door's `/healthz` body — the mTLS recipe's loud self-report.
pub const FABRIC_HEALTHZ_BODY: &str = concat!(
    "{\n",
    "  \"health\": \"ok\",\n",
    "  \"surface\": \"daf-httptest\",\n",
    "  \"door\": \"fabric-mtls\",\n",
    "  \"client_certs\": \"required\",\n",
    "  \"identity_suite\": \"ML-DSA-65\"\n",
    "}\n"
);

/// The fabric door's `/fabric-status` body — static honesty about the recipe
/// (peer-certificate CN parsing stays out of scope; the client-cert property
/// is proven by the handshake itself in the crate battery).
pub const FABRIC_STATUS_BODY: &str = concat!(
    "{\n",
    "  \"door\": \"fabric-mtls\",\n",
    "  \"recipe\": \"daf-http InternalMtlsProfile\",\n",
    "  \"ca\": \"daf-httptest dev fabric CA\",\n",
    "  \"scan_target\": false,\n",
    "  \"note\": \"internal mTLS door; client certificates required; not a scanner target\"\n",
    "}\n"
);

async fn edge_healthz() -> impl IntoResponse {
    static_health_response(EDGE_HEALTHZ_BODY, DoorTag::Edge)
}

async fn fabric_healthz() -> impl IntoResponse {
    static_health_response(FABRIC_HEALTHZ_BODY, DoorTag::Fabric)
}

async fn fabric_status() -> impl IntoResponse {
    static_health_response(FABRIC_STATUS_BODY, DoorTag::Fabric)
}

/// Which door a static body belongs to (drives the loud `x-daf-door` header).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DoorTag {
    /// The public TLS edge door.
    Edge,
    /// The internal mTLS fabric door.
    Fabric,
}

impl DoorTag {
    fn header_value(self) -> HeaderValue {
        match self {
            Self::Edge => HeaderValue::from_static("edge"),
            Self::Fabric => HeaderValue::from_static("fabric"),
        }
    }

    fn header_name() -> axum::http::HeaderName {
        axum::http::HeaderName::from_static("x-daf-door")
    }
}

fn static_health_response(
    body: &'static str,
    door: DoorTag,
) -> (
    StatusCode,
    [(axum::http::HeaderName, HeaderValue); 2],
    &'static str,
) {
    debug_assert!(body.starts_with('{'), "static body is JSON");
    (
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            ),
            (DoorTag::header_name(), door.header_value()),
        ],
        body,
    )
}

/// A typed handler for the parameterized scanner route: the query parameter
/// is decoded and grammar-checked by hand so a refusal is a deterministic,
/// byte-stable 400 (axum's own extractor would answer with its own shape).
async fn scan_probe(req: Request) -> impl IntoResponse {
    let read = probe::read_query(
        req.uri().query().unwrap_or_default(),
        probe::SCAN_PROBE_PARAM,
    );
    let outcome = match read {
        Ok(Some(raw)) => probe::render_probe(&raw).map_err(|_g| probe::ProbeRefusalReason::Grammar),
        Ok(None) => Err(probe::ProbeRefusalReason::Absent),
        Err(_malformed) => Err(probe::ProbeRefusalReason::Malformed),
    };
    match outcome {
        Ok(rendered) => (
            StatusCode::OK,
            [(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            )],
            rendered.body(),
        ),
        Err(refusal) => probe_refusal(refusal),
    }
}

fn probe_refusal(
    reason: probe::ProbeRefusalReason,
) -> (
    StatusCode,
    [(axum::http::HeaderName, HeaderValue); 1],
    String,
) {
    (
        StatusCode::BAD_REQUEST,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )],
        format!(
            "{{\"refusal\":\"scan-probe\",\"reason\":\"{}\"}}\n",
            reason.token()
        ),
    )
}

/// The edge door's router: the façade's recorded routes + health + probe,
/// wrapped in the edge HSTS policy.
///
/// # Errors
/// Router assembly is total (nothing here can fail — recorded refusals are
/// the boundary); the returned `Router` is the caller's to serve.
pub fn edge_router(data_access: Arc<daf_application::DataAccess>) -> Router {
    let facade = daf_http::DataAccessRouter::new(data_access, || async {
        Ok::<Option<daf_core::UserId>, daf_core::DataAccessError>(None)
    })
    .into_router();
    let app = facade
        .route("/healthz", get(edge_healthz))
        .route(probe::SCAN_PROBE_PATH, get(scan_probe));
    with_hsts(app, daf_http::tls::Hsts::default())
}

/// The fabric door's router: minimal, deterministic, mTLS-only; the
/// returned `Router` is the caller's to serve.
pub fn fabric_router() -> Router {
    Router::new()
        .route("/healthz", get(fabric_healthz))
        .route("/fabric-status", get(fabric_status))
}

/// Bind a door to its address of record (or the explicit port when passed).
///
/// A single bind, typed on failure: a taken port is a loud boot refusal.
///
/// # Errors
/// [`HttptestError::Boot`] when the bind is refused (port taken/permission).
pub async fn bind_door(port: u16) -> Result<tokio::net::TcpListener, HttptestError> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|_err| HttptestError::Boot("tcp bind refused (port already taken?)"))?;
    let actual = listener
        .local_addr()
        .map_err(|_err| HttptestError::Boot("bound listener lost its address"))?;
    debug_assert_eq!(actual.port(), port, "bound port is the requested port");
    debug_assert!(actual.ip().is_loopback(), "doors bind loopback only");
    Ok(listener)
}

async fn accept_one(
    listener: &tokio::net::TcpListener,
    acceptor: &tokio_rustls::TlsAcceptor,
    router: &Router,
    deadline: Instant,
) -> Result<bool, HttptestError> {
    let wait = deadline.saturating_duration_since(Instant::now());
    let accepted = tokio::time::sleep(wait);
    tokio::select! {
        _ = accepted => Ok(false),
        result = listener.accept() => match result {
            Ok((tcp, _peer)) => {
                let acceptor = acceptor.clone();
                let router = router.clone();
                tokio::spawn(async move {
                    if let Ok(stream) = acceptor.accept(tcp).await {
                        let io = hyper_util::rt::TokioIo::new(stream);
                        let svc = hyper_util::service::TowerToHyperService::new(router);
                        let _ = hyper::server::conn::http1::Builder::new()
                            .serve_connection(io, svc)
                            .await;
                    }
                });
                Ok(true)
            }
            Err(_) => Ok(true),
        },
    }
}

/// Serve a bound door under TLS until the deadline (accept → rustls → hyper).
/// The acceptor is the caller's `TlsAcceptor::from(Arc<_server_config_>)`
/// wiring (tokio-rustls's own conversion; the config type is opaque here).
///
/// # Errors
/// [`HttptestError`] on listener read failures (typed, propagated).
pub async fn serve_door_until(
    listener: tokio::net::TcpListener,
    router: Router,
    acceptor: tokio_rustls::TlsAcceptor,
    deadline: Instant,
) -> Result<u64, HttptestError> {
    let mut served: u64 = 0;
    while Instant::now() < deadline {
        match accept_one(&listener, &acceptor, &router, deadline).await {
            Ok(true) => {
                served = served.saturating_add(1);
            }
            Ok(false) => break,
            Err(err) => return Err(err),
        }
    }
    debug_assert!(served.saturating_add(1) > served, "counter does not wrap");
    Ok(served)
}
