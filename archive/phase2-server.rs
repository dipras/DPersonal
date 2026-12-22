//! Phase 2 (LAN access) draft, not compiled. Local HTTP server that decrypts media on the fly with Range
//! support (video seeking), never writing plaintext to disk.

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde::Deserialize;

use crate::object::ObjectReader;
use crate::state::AppState;

#[derive(Deserialize)]
struct TokenQuery {
    t: String,
}

pub fn router(st: Arc<AppState>) -> Router {
    Router::new()
        .route("/media/{id}", get(media))
        .route("/thumb/{id}", get(thumb))
        .with_state(st)
}

async fn media(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<TokenQuery>,
    headers: HeaderMap,
) -> Response {
    serve(st, id, q.t, headers, false).await
}

async fn thumb(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<TokenQuery>,
    headers: HeaderMap,
) -> Response {
    serve(st, id, q.t, headers, true).await
}

fn plain(status: StatusCode, msg: &'static str) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], msg).into_response()
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Ok(None) = no Range (send all); Err = invalid range (416).
fn parse_range(h: Option<&str>, len: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = h.and_then(|h| h.trim().strip_prefix("bytes=")) else {
        return Ok(None);
    };
    let first = spec.split(',').next().unwrap_or("").trim();
    let Some((a, b)) = first.split_once('-') else { return Ok(None) };
    if len == 0 {
        return Err(());
    }
    if a.is_empty() {
        let n: u64 = b.parse().map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        return Ok(Some((len.saturating_sub(n), len - 1)));
    }
    let s: u64 = a.parse().map_err(|_| ())?;
    let e: u64 = if b.is_empty() { len - 1 } else { b.parse::<u64>().map_err(|_| ())?.min(len - 1) };
    if s >= len || s > e {
        return Err(());
    }
    Ok(Some((s, e)))
}

async fn serve(st: Arc<AppState>, id: String, token: String, headers: HeaderMap, want_thumb: bool) -> Response {
    if !ct_eq(token.as_bytes(), st.token.as_bytes()) {
        return plain(StatusCode::FORBIDDEN, "forbidden");
    }
    let Some(sess) = st.session() else {
        return plain(StatusCode::UNAUTHORIZED, "locked");
    };
    st.touch();

    let found = {
        let idx = sess.index.lock().unwrap();
        idx.items.iter().find(|it| it.id == id).and_then(|it| {
            if want_thumb {
                it.thumb.clone().map(|t| (t, "image/jpeg".to_string()))
            } else {
                Some((it.id.clone(), it.mime.clone()))
            }
        })
    };
    let Some((obj_id, mime)) = found else {
        return plain(StatusCode::NOT_FOUND, "not found");
    };

    let path = sess.vault.object_path(&obj_id);
    let s2 = sess.clone();
    let opened = tokio::task::spawn_blocking(move || ObjectReader::open(&s2.master, &obj_id, &path)).await;
    let mut reader = match opened {
        Ok(Ok(r)) => r,
        _ => return plain(StatusCode::INTERNAL_SERVER_ERROR, "cannot open object"),
    };

    let len = reader.len();
    let range = match parse_range(headers.get(header::RANGE).and_then(|v| v.to_str().ok()), len) {
        Ok(r) => r,
        Err(()) => {
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{len}"))
                .body(Body::empty())
                .unwrap_or_else(|_| plain(StatusCode::INTERNAL_SERVER_ERROR, "error"));
        }
    };
    let (start, end) = range.unwrap_or((0, len.saturating_sub(1)));
    let body_len = if len == 0 { 0 } else { end - start + 1 };

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(4);
    let st2 = st.clone();
    tokio::task::spawn_blocking(move || {
        if len == 0 {
            return;
        }
        let cs = reader.chunk_size();
        let (first, last) = (start / cs, end / cs);
        for i in first..=last {
            // Stop if the vault gets locked mid-stream.
            if !st2.is_current(&sess) {
                return;
            }
            st2.touch();
            match reader.read_chunk(i) {
                Ok(data) => {
                    let base = i * cs;
                    let s = if i == first { (start - base) as usize } else { 0 };
                    let e = if i == last { (end - base) as usize + 1 } else { data.len() };
                    if tx.blocking_send(Ok(Bytes::from(data).slice(s..e))).is_err() {
                        return; // klien menutup koneksi (mis. seek ke posisi lain)
                    }
                }
                Err(err) => {
                    let _ = tx.blocking_send(Err(std::io::Error::other(err.to_string())));
                    return;
                }
            }
        }
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|item| (item, rx)) });

    let mut b = Response::builder()
        .status(if range.is_some() { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK })
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_LENGTH, body_len)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*");
    if range.is_some() {
        b = b.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{len}"));
    }
    b.body(Body::from_stream(stream))
        .unwrap_or_else(|_| plain(StatusCode::INTERNAL_SERVER_ERROR, "error"))
}
