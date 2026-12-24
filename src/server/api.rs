//! What every handler shares: the error type, `no-store` responses and request-body helpers.

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use serde_json::json;

use crate::index::normalize_tag;
use crate::shared::Shared;

pub(super) struct ApiError(pub(super) StatusCode, pub(super) &'static str, pub(super) String);

impl ApiError {
    pub(super) fn new(status: StatusCode, code: &'static str) -> Self {
        Self(status, code, String::new())
    }
    pub(super) fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found")
    }
    pub(super) fn internal(e: impl std::fmt::Display) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        no_store((self.0, Json(json!({ "error": self.1, "message": self.2 }))).into_response())
    }
}

pub(super) type ApiResult<T> = std::result::Result<T, ApiError>;

pub(super) fn no_store(mut r: Response) -> Response {
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

/// A 200 with a JSON body that must not be cached.
pub(super) fn json_response(body: impl Serialize) -> Response {
    no_store(Json(body).into_response())
}

/// `{"ok": true}`
pub(super) fn ok() -> Response {
    json_response(json!({ "ok": true }))
}

/// `{"ok": true}` after a change: tells the desktop window to reload its index.
pub(super) fn ok_json(st: &Shared) -> Response {
    st.bump_index();
    ok()
}

/// Run blocking work (files, crypto) off the async threads; a failure of either kind is a 500.
pub(super) async fn blocking<T: Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(f).await.map_err(ApiError::internal)?.map_err(ApiError::internal)
}

/// A failed edit: 404 when the thing isn't there, else 400 with the reason.
pub(super) fn bad(e: anyhow::Error) -> ApiError {
    let msg = format!("{e:#}");
    if msg.contains("not found") {
        ApiError(StatusCode::NOT_FOUND, "not_found", msg)
    } else {
        ApiError(StatusCode::BAD_REQUEST, "bad_request", msg)
    }
}

/// Tags from a request: normalized, empty ones dropped, no duplicates, order kept.
pub(super) fn tags(list: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in list.iter().filter_map(|t| normalize_tag(t)) {
        if !out.contains(&t) {
            out.push(t);
        }
    }
    out
}
