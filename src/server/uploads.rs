//! Chunked uploads from the phone.

use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;

use super::api::{json_response, no_store, ok, ApiError, ApiResult};
use super::Web;
use crate::shared::Session;
use crate::upload;

#[derive(Deserialize)]
pub(super) struct UploadReq {
    name: String,
    size: u64,
    #[serde(default)]
    modified: u64,
    album: Option<String>,
}

pub(super) async fn upload_create(State(web): State<Arc<Web>>, headers: HeaderMap, Json(req): Json<UploadReq>) -> ApiResult<Response> {
    let sess = web.upload_session(&headers)?;
    let album = req.album.filter(|a| sess.index.lock().unwrap().album(a).is_some());
    match web.uploads.create(&sess, &req.name, req.size, req.modified, album) {
        Ok(id) => Ok(json_response(json!({ "id": id, "chunk_size": upload::CHUNK }))),
        Err(e) => {
            let msg = format!("{e:#}");
            let code = match msg.as_str() {
                "bad_type" => "bad_type",
                "no_space" => "no_space",
                _ => "bad_request",
            };
            let text = match code {
                "bad_type" => "Not a photo, video, ZIP, RAR or 7z".to_string(),
                "no_space" => "Not enough space on the laptop".to_string(),
                _ => msg.trim_start_matches("bad_request: ").to_string(),
            };
            Err(ApiError(StatusCode::BAD_REQUEST, code, text))
        }
    }
}

fn find_upload(web: &Web, sess: &Arc<Session>, id: &str) -> ApiResult<Arc<Mutex<upload::Upload>>> {
    web.uploads.get(id, sess).ok_or_else(ApiError::not_found)
}

pub(super) async fn upload_chunk(State(web): State<Arc<Web>>, headers: HeaderMap, Path((id, index)): Path<(String, u64)>, body: Bytes) -> ApiResult<Response> {
    let sess = web.upload_session(&headers)?;
    let up = find_upload(&web, &sess, &id)?;
    let (received, chunks) = tokio::task::spawn_blocking(move || upload::put_chunk(&up, index, &body))
        .await
        .map_err(ApiError::internal)?
        .map_err(|e| ApiError(StatusCode::BAD_REQUEST, "bad_request", format!("{e:#}").trim_start_matches("bad_request: ").to_string()))?;
    Ok(json_response(json!({ "received": received, "chunks": chunks })))
}

pub(super) async fn upload_finish(State(web): State<Arc<Web>>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Response> {
    let sess = web.upload_session(&headers)?;
    let up = find_upload(&web, &sess, &id)?;
    upload::finish(web.st.clone(), up).map_err(|e| ApiError(StatusCode::BAD_REQUEST, "incomplete", format!("{e:#}")))?;
    Ok(no_store((StatusCode::ACCEPTED, Json(json!({ "ok": true }))).into_response()))
}

pub(super) async fn upload_status(State(web): State<Arc<Web>>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Response> {
    let sess = web.session(&headers)?;
    let up = find_upload(&web, &sess, &id)?;
    let u = up.lock().unwrap();
    let body = json!({
        "state": u.state.as_str(), "received": u.received, "chunks": u.chunks, "progress": u.progress,
        "imported": u.imported, "duplicates": u.duplicates, "errors": u.errors, "message": u.message,
    });
    Ok(json_response(body))
}

pub(super) async fn upload_cancel(State(web): State<Arc<Web>>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Response> {
    let sess = web.session(&headers)?;
    if !web.uploads.cancel(&id, &sess) {
        return Err(ApiError::not_found());
    }
    Ok(ok())
}
