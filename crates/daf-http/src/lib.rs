#![allow(deprecated)] // pre-existing: UserId remains the 0.2 compat adapter
#![allow(clippy::assertions_on_constants)]
//! daf-http — transport adapters for the Data Access Factory: the axum
//! router over [`daf_application::DataAccess`] plus the TLS 1.3-only
//! termination profiles (`tls`: edge + internal mTLS, hybrid post-quantum).

pub mod tls;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::response::{IntoResponse, Response};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post, put},
};

use daf_application::DataAccess;
use daf_core::{
    DataAccessError, DeleteInfo, MutationResult, PostInfo, PutInfo, QueryInfo, QueryResult,
    ResourceId, UserId,
};

type CurrentUserFn = Arc<
    dyn Fn() -> Pin<Box<dyn Future<Output = Result<Option<UserId>, DataAccessError>> + Send>>
        + Send
        + Sync,
>;

struct AppState {
    data_access: Arc<DataAccess>,
    get_current_user: CurrentUserFn,
}

#[derive(Debug)]
/// The axum error projection: maps `DataAccessError` classes onto HTTP codes.
pub struct AppError(DataAccessError);

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        if let DataAccessError::Authorization(_) = &self.0 {
            debug_assert!(
                !matches!(self.0, DataAccessError::NotFound(_)),
                "NotFound must return 404"
            );
            return (StatusCode::FORBIDDEN, "Forbidden").into_response();
        }
        if let DataAccessError::NotFound(_) = &self.0 {
            return (StatusCode::NOT_FOUND, "Not Found").into_response();
        }
        if let DataAccessError::Validation(_) = &self.0 {
            return (StatusCode::BAD_REQUEST, "Bad Request").into_response();
        }
        // Internal error detail never crosses to the client.
        (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
    }
}

impl<E> From<E> for AppError
where
    E: Into<DataAccessError>,
{
    fn from(err: E) -> Self {
        Self(err.into())
    }
}

/// The facade's HTTP router (query + CRUD), held for mounting.
pub struct DataAccessRouter {
    router: Router,
}

impl DataAccessRouter {
    /// Builds the facade's HTTP router, resolving the caller's identity with
    /// `get_current_user` per request.
    pub fn new<F, Fut>(data_access: Arc<DataAccess>, get_current_user: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Option<UserId>, DataAccessError>> + Send + 'static,
    {
        // The unauthenticated opt-in is a trusted-local-embedding
        // decision; mounting it on a network router would turn it into
        // anonymous network CRUD. Refuse loudly at construction: attach
        // an authorizer instead.
        assert!(
            !data_access.admits_unauthenticated(),
            "DataAccessRouter refuses a facade that admits unauthenticated operations"
        );
        debug_assert!(
            Arc::strong_count(&data_access) >= 1,
            "router holds the facade"
        );
        let state = Arc::new(AppState {
            data_access,
            get_current_user: Arc::new(move || Box::pin(get_current_user())),
        });

        // axum 0.7 path params are `:name`; the 0.8 `{name}` form registers
        // a literal segment, leaving query/put/delete unreachable (404 for
        // every real id) — caught by tests/router_unhappy.rs.
        let router = Router::new()
            .route("/query/:resource_id", get(query_handler))
            .route("/data", post(post_handler))
            .route(
                "/data/:resource_id",
                put(put_handler).delete(delete_handler),
            )
            .with_state(state);

        Self { router }
    }

    /// The built `axum::Router`, ready to mount.
    pub fn into_router(self) -> Router {
        self.router
    }
}

async fn query_handler(
    State(state): State<Arc<AppState>>,
    Path(resource_id): Path<String>,
) -> Result<Json<QueryResult>, AppError> {
    debug_assert!(Arc::strong_count(&state) >= 1, "handler holds shared state");
    let user = (state.get_current_user)().await?;
    let info = QueryInfo {
        resource_id: ResourceId::new(resource_id),
        filters: None,
        algorithm: None,
    };
    let result = state.data_access.query(info, user.as_ref()).await?;
    Ok(Json(result))
}

async fn post_handler(
    State(state): State<Arc<AppState>>,
    Json(info): Json<PostInfo>,
) -> Result<Json<MutationResult>, AppError> {
    debug_assert!(Arc::strong_count(&state) >= 1, "handler holds shared state");
    let user = (state.get_current_user)().await?;
    let result = state.data_access.post(info, user.as_ref()).await?;
    Ok(Json(result))
}

async fn put_handler(
    State(state): State<Arc<AppState>>,
    Path(resource_id): Path<String>,
    Json(mut info): Json<PutInfo>,
) -> Result<Json<MutationResult>, AppError> {
    debug_assert!(Arc::strong_count(&state) >= 1, "handler holds shared state");
    let user = (state.get_current_user)().await?;
    info.resource_id = ResourceId::new(resource_id);
    let result = state.data_access.put(info, user.as_ref()).await?;
    Ok(Json(result))
}

async fn delete_handler(
    State(state): State<Arc<AppState>>,
    Path(resource_id): Path<String>,
) -> Result<Json<MutationResult>, AppError> {
    debug_assert!(Arc::strong_count(&state) >= 1, "handler holds shared state");
    let user = (state.get_current_user)().await?;
    let info = DeleteInfo {
        resource_id: ResourceId::new(resource_id),
    };
    let result = state.data_access.delete(info, user.as_ref()).await?;
    Ok(Json(result))
}
