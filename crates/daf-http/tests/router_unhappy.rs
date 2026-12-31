//! Unhappy-path proofs for the axum router (`DataAccessRouter`): the HTTP
//! boundary had TLS proofs but no route proofs. Unauthenticated, malformed,
//! wrong-method, unknown-route and arbitrary-body inputs must fail closed
//! with a 4xx — never a 500, never a panic, never a silent success.
#![allow(deprecated)] // the router surface is the 0.2 adapter (UserId)

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use daf_application::DataAccess;
use daf_core::{
    AuthorizationError, Authorizer, DataAccessError, InternalError, JsonValue, Repository,
    ResourceId, UserId, native_cache,
};
use daf_http::DataAccessRouter;
use daf_repository::MemoryRepository;
use tower::ServiceExt;

/// Denies anonymous callers; admits any named user. The router must project
/// the denial as 403, not leak it as a 500.
struct RequireUser;

#[async_trait::async_trait]
impl Authorizer for RequireUser {
    async fn authorize(
        &self,
        _operation: &str,
        _resource_id: Option<&ResourceId>,
        user: Option<&UserId>,
        _data: Option<Arc<dyn std::any::Any + Send + Sync>>,
    ) -> Result<(), AuthorizationError> {
        if user.is_none() {
            return Err(AuthorizationError::new("unauthenticated"));
        }
        Ok(())
    }
}

fn data_access() -> Arc<DataAccess> {
    let repo: Arc<dyn Repository<JsonValue>> = Arc::new(MemoryRepository::new());
    Arc::new(
        DataAccess::new(repo, native_cache(), None, Some(Arc::new(RequireUser)))
            .allow_unsigned_cache(),
    )
}

fn router_as(daf: Arc<DataAccess>, user: Option<&'static str>) -> axum::Router {
    DataAccessRouter::new(daf, move || async move {
        Ok::<Option<UserId>, DataAccessError>(user.map(UserId::new))
    })
    .into_router()
}

async fn status(app: axum::Router, request: Request<Body>) -> StatusCode {
    app.oneshot(request)
        .await
        .expect("router responds")
        .status()
}

fn json_request(method: Method, uri: &str, body: impl Into<Body>) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.into())
        .expect("request builds")
}

async fn create_widget(daf: Arc<DataAccess>) -> String {
    let app = router_as(daf, Some("alice"));
    let response = app
        .oneshot(json_request(
            Method::POST,
            "/data",
            r#"{"resource_type":"widget","data":{"name":"probe"}}"#,
        ))
        .await
        .expect("router responds");
    assert_eq!(response.status(), StatusCode::OK, "authenticated post");
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .expect("body reads");
    let value: serde_json::Value = serde_json::from_slice(&bytes).expect("json body");
    value["resource_id"]
        .as_str()
        .expect("mutation names the created resource")
        .to_string()
}

#[tokio::test]
async fn unauthenticated_requests_are_forbidden_on_every_route() {
    let daf = data_access();
    let id = create_widget(daf.clone()).await;
    let anon = || router_as(daf.clone(), None);

    assert_eq!(
        status(
            anon(),
            json_request(Method::GET, &format!("/query/{id}"), "")
        )
        .await,
        StatusCode::FORBIDDEN,
        "anonymous query"
    );
    assert_eq!(
        status(
            anon(),
            json_request(
                Method::POST,
                "/data",
                r#"{"resource_type":"widget","data":{}}"#
            )
        )
        .await,
        StatusCode::FORBIDDEN,
        "anonymous post"
    );
    assert_eq!(
        status(
            anon(),
            json_request(
                Method::PUT,
                &format!("/data/{id}"),
                format!(r#"{{"resource_id":"{id}","data":{{"name":"x"}}}}"#)
            )
        )
        .await,
        StatusCode::FORBIDDEN,
        "anonymous put"
    );
    assert_eq!(
        status(
            anon(),
            json_request(Method::DELETE, &format!("/data/{id}"), "")
        )
        .await,
        StatusCode::FORBIDDEN,
        "anonymous delete"
    );
    // The denied delete did not delete: the owner still reads the widget.
    assert_eq!(
        status(
            router_as(daf, Some("alice")),
            json_request(Method::GET, &format!("/query/{id}"), "")
        )
        .await,
        StatusCode::OK,
        "denied mutations have no side effect"
    );
}

#[tokio::test]
async fn malformed_json_and_wrong_shapes_are_client_errors_never_500() {
    let daf = data_access();
    let app = || router_as(daf.clone(), Some("alice"));
    for (label, body) in [
        ("not json", "this is not json"),
        ("truncated", r#"{"resource_type":"widget","data":"#),
        ("array root", r#"[1,2,3]"#),
        ("missing fields", r#"{}"#),
        ("wrong field type", r#"{"resource_type":7,"data":{}}"#),
        (
            "data not object",
            r#"{"resource_type":"widget","data":[1]}"#,
        ),
        ("empty body", ""),
    ] {
        let code = status(app(), json_request(Method::POST, "/data", body)).await;
        assert!(code.is_client_error(), "{label}: expected 4xx, got {code}");
    }
    // Empty resource_type is a validation refusal (400), not a panic/500.
    assert_eq!(
        status(
            app(),
            json_request(Method::POST, "/data", r#"{"resource_type":"","data":{}}"#)
        )
        .await,
        StatusCode::BAD_REQUEST,
        "empty resource_type"
    );
    // JSON content-type is required by the extractor: text/plain is refused.
    let plain = Request::builder()
        .method(Method::POST)
        .uri("/data")
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from(r#"{"resource_type":"widget","data":{}}"#))
        .expect("request builds");
    assert!(
        status(app(), plain).await.is_client_error(),
        "wrong content-type"
    );
}

#[tokio::test]
async fn unknown_routes_wrong_methods_and_missing_resources_are_4xx() {
    let daf = data_access();
    let app = || router_as(daf.clone(), Some("alice"));
    assert_eq!(
        status(app(), json_request(Method::GET, "/nope", "")).await,
        StatusCode::NOT_FOUND,
        "unknown route"
    );
    assert_eq!(
        status(app(), json_request(Method::GET, "/query/", "")).await,
        StatusCode::NOT_FOUND,
        "empty resource segment does not route"
    );
    assert_eq!(
        status(app(), json_request(Method::PATCH, "/data", "{}")).await,
        StatusCode::METHOD_NOT_ALLOWED,
        "wrong method on /data"
    );
    assert_eq!(
        status(app(), json_request(Method::POST, "/query/abc", "{}")).await,
        StatusCode::METHOD_NOT_ALLOWED,
        "wrong method on /query"
    );
    assert_eq!(
        status(app(), json_request(Method::GET, "/query/missing-id", "")).await,
        StatusCode::NOT_FOUND,
        "missing resource"
    );
    assert_eq!(
        status(
            app(),
            json_request(
                Method::PUT,
                "/data/missing-id",
                r#"{"resource_id":"missing-id","data":{}}"#
            )
        )
        .await,
        StatusCode::NOT_FOUND,
        "put to missing resource"
    );
    assert_eq!(
        status(app(), json_request(Method::DELETE, "/data/missing-id", "")).await,
        StatusCode::NOT_FOUND,
        "delete of missing resource"
    );
}

#[tokio::test]
async fn identity_resolution_failure_projects_by_error_class() {
    let daf = data_access();
    let forbidden = DataAccessRouter::new(daf.clone(), || async {
        Err::<Option<UserId>, DataAccessError>(AuthorizationError::new("no session").into())
    })
    .into_router();
    assert_eq!(
        status(forbidden, json_request(Method::GET, "/query/x", "")).await,
        StatusCode::FORBIDDEN,
        "authorization-class identity failure"
    );
    let broken = DataAccessRouter::new(daf, || async {
        Err::<Option<UserId>, DataAccessError>(DataAccessError::Internal(InternalError::new(
            "idp down",
        )))
    })
    .into_router();
    assert_eq!(
        status(broken, json_request(Method::GET, "/query/x", "")).await,
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal-class identity failure is the one honest 500"
    );
}

// ── bounded fuzz: arbitrary bodies/paths never reach a 500 or a panic ───────

mod prop {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn arbitrary_post_bodies_never_produce_a_500(
            body in proptest::collection::vec(any::<u8>(), 0..512),
        ) {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            let code = runtime.block_on(async {
                let app = router_as(data_access(), Some("alice"));
                status(app, json_request(Method::POST, "/data", Body::from(body))).await
            });
            // A body that happens to be a valid PostInfo may create (200);
            // everything else is a client error. A 500 is never acceptable.
            prop_assert!(
                code == StatusCode::OK || code.is_client_error(),
                "arbitrary body produced {code}"
            );
        }

        #[test]
        fn arbitrary_query_paths_never_produce_a_500(
            segment in "[A-Za-z0-9._~!$&'()*+,;=:@%-]{1,64}",
        ) {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            let code = runtime.block_on(async {
                let app = router_as(data_access(), Some("alice"));
                status(
                    app,
                    json_request(Method::GET, &format!("/query/{segment}"), ""),
                )
                .await
            });
            prop_assert!(code.is_client_error(), "path {segment:?} produced {code}");
        }
    }
}
