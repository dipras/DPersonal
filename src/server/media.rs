//! Bytes out of the library: thumbnails, original files (range requests), phone-quality HLS and subtitles.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

use super::api::{blocking, json_response, no_store, ApiError, ApiResult};
use super::Web;
use crate::index::Kind;
use crate::object::{self, ObjectReader};
use crate::shared::{Session, Shared};
use crate::subs;
use crate::transcode;

pub(super) async fn thumb(State(web): State<Arc<Web>>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Response> {
    let sess = web.session(&headers)?;
    // Only thumbnails and filmstrips of media items.
    let known = |i: &crate::index::Item| i.thumb.as_deref() == Some(id.as_str()) || i.media.as_ref().and_then(|m| m.strip.as_deref()) == Some(id.as_str());
    if !sess.index.lock().unwrap().items.iter().any(known) {
        return Err(ApiError::not_found());
    }
    let bytes = blocking(move || object::read_all(sess.key(), &id, &sess.vault.object_path(&id))).await?;
    Ok(no_store((StatusCode::OK, [(header::CONTENT_TYPE, "image/jpeg")], bytes).into_response()))
}

/// "bytes=a-b" / "bytes=a-" / "bytes=-n" → inclusive range.
pub(super) fn parse_range(h: &str, len: u64) -> Option<(u64, u64)> {
    let spec = h.trim().strip_prefix("bytes=")?.split(',').next()?.trim();
    let (a, b) = spec.split_once('-')?;
    let (start, end) = if a.is_empty() {
        let n: u64 = b.parse().ok()?;
        (len.saturating_sub(n), len.checked_sub(1)?)
    } else {
        let s: u64 = a.parse().ok()?;
        let e = if b.is_empty() { len.checked_sub(1)? } else { b.parse::<u64>().ok()?.min(len.checked_sub(1)?) };
        (s, e)
    };
    (start <= end && end < len).then_some((start, end))
}

pub(super) async fn media(State(web): State<Arc<Web>>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Response> {
    let sess = web.session(&headers)?;
    let item = sess.find(&id).ok_or_else(ApiError::not_found)?;
    let path = sess.vault.object_path(&item.id);
    let (master_sess, oid) = (sess.clone(), item.id.clone());
    let mut reader = blocking(move || ObjectReader::open(master_sess.key(), &oid, &path)).await?;
    let len = reader.len();
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok()).map(|h| parse_range(h, len));
    let (status, start, end) = match range {
        None => (StatusCode::OK, 0, len.saturating_sub(1)),
        Some(Some((s, e))) => (StatusCode::PARTIAL_CONTENT, s, e),
        Some(None) => {
            let mut r = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
            r.headers_mut().insert(header::CONTENT_RANGE, HeaderValue::from_str(&format!("bytes */{len}")).unwrap());
            return Ok(r);
        }
    };
    let body_len = if len == 0 { 0 } else { end - start + 1 };

    // Decrypt on a blocking thread, a chunk at a time; stops when the client goes away or the vault locks.
    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<Bytes>>(4);
    let st = web.st.clone();
    tokio::task::spawn_blocking(move || {
        if len == 0 {
            return;
        }
        let cs = reader.chunk_size();
        let mut pos = start;
        while pos <= end {
            if !st.is_current(&sess) {
                break;
            }
            let i = pos / cs;
            let chunk = match reader.read_chunk(i) {
                Ok(c) => c,
                Err(e) => {
                    let _ = tx.blocking_send(Err(std::io::Error::other(e.to_string())));
                    break;
                }
            };
            let from = (pos - i * cs) as usize;
            let to = ((end + 1).min((i + 1) * cs) - i * cs) as usize;
            if tx.blocking_send(Ok(Bytes::copy_from_slice(&chunk[from..to]))).is_err() {
                break;
            }
            pos = (i + 1) * cs;
        }
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|x| (x, rx)) });
    let mut r = Response::new(Body::from_stream(stream));
    *r.status_mut() = status;
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_str(&item.mime).unwrap_or(HeaderValue::from_static("application/octet-stream")));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(body_len));
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if status == StatusCode::PARTIAL_CONTENT {
        h.insert(header::CONTENT_RANGE, HeaderValue::from_str(&format!("bytes {start}-{end}/{len}")).unwrap());
    }
    Ok(no_store(r))
}

// ------------------------------------------------------------------ phone quality (HLS)

/// `hls/<item>/<quality>/index.m3u8` and `hls/<item>/<quality>/<n>.ts`: the video converted to a size the
/// connection can take, made when first asked for and kept (see transcode.rs).
pub(super) async fn hls(State(web): State<Arc<Web>>, headers: HeaderMap, Path((id, q, file)): Path<(String, u32, String)>) -> ApiResult<Response> {
    let sess = web.session(&headers)?;
    let not_found = ApiError::not_found;
    if !transcode::QUALITIES.contains(&q) {
        return Err(not_found());
    }
    let item = sess.find(&id).filter(|i| i.kind == Kind::Video).ok_or_else(not_found)?;
    // The length comes from the background look at the file (probe.rs); until then the original plays.
    let m = item.media.filter(|m| m.known() && m.dur > 0.0).ok_or(ApiError::new(StatusCode::NOT_FOUND, "not_probed"))?;

    if file == "index.m3u8" {
        let mut r = Response::new(Body::from(transcode::playlist(m.dur)));
        r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/vnd.apple.mpegurl"));
        return Ok(no_store(r));
    }
    let n: u32 = file.strip_suffix(".ts").and_then(|n| n.parse().ok()).filter(|n| *n < transcode::segment_count(m.dur)).ok_or_else(not_found)?;
    // The encoder filters the picture as stored, before a phone video is turned upright.
    let (w, h) = if matches!(m.rot, 90 | 270) { (m.h, m.w) } else { (m.w, m.h) };
    let src = transcode::Source { id: id.clone(), w, h, fps: m.fps };
    let started = std::time::Instant::now();
    loop {
        let (st, s, i) = (web.st.clone(), sess.clone(), id.clone());
        if let Some(bytes) = tokio::task::spawn_blocking(move || st.transcoder.read(&s, &i, q, n)).await.map_err(ApiError::internal)? {
            let mut r = Response::new(Body::from(bytes));
            r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp2t"));
            return Ok(no_store(r));
        }
        if !web.st.is_current(&sess) {
            return Err(ApiError::new(StatusCode::UNAUTHORIZED, "private_locked"));
        }
        transcode::ensure(&web.st, &sess, &src, q, n);
        if web.st.transcoder.failed(&sess, &id, q) {
            return Err(ApiError::new(StatusCode::BAD_GATEWAY, "transcode_failed"));
        }
        if started.elapsed() > Duration::from_secs(120) {
            return Err(ApiError::new(StatusCode::GATEWAY_TIMEOUT, "transcode_timeout"));
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

// ------------------------------------------------------------------ subtitles

/// Sets the flag when the request goes away, so reading a large file stops too.
struct StopOnDrop(Arc<std::sync::atomic::AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Run `f` on the item's file on a blocking thread.
pub(super) async fn with_file<T: Send + 'static>(
    st: &Arc<Shared>,
    sess: &Arc<Session>,
    id: &str,
    f: impl FnOnce(subs::ObjectFile<Box<dyn Fn() -> bool + Send>>, &std::sync::atomic::AtomicBool) -> Result<T> + Send + 'static,
) -> ApiResult<T> {
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let _guard = StopOnDrop(stop.clone());
    let (st, sess, id) = (st.clone(), sess.clone(), id.to_string());
    blocking(move || {
        let reader = ObjectReader::open(sess.key(), &id, &sess.vault.object_path(&id))?;
        f(subs::ObjectFile::new(reader, stop.clone(), Box::new(move || st.is_current(&sess))), &stop)
    })
    .await
}

/// Subtitle files of a video, then the text tracks inside it.
pub(super) async fn subs_list(State(web): State<Arc<Web>>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Response> {
    let sess = web.session(&headers)?;
    let item = sess.find(&id).ok_or_else(ApiError::not_found)?;
    let mut list: Vec<Value> =
        item.subs.iter().map(|s| json!({ "id": s.id, "label": subs::file_label(&item.name, &s.name), "lang": "", "file": true })).collect();
    let mut silent = None;
    if subs::has_tracks(&item.mime) {
        // An unreadable header: the added files still work.
        if let Ok(info) = with_file(&web.st, &sess, &item.id, |f, _| subs::info(f)).await {
            list.extend(info.subs.iter().map(|t| json!({ "id": format!("t{}", t.number), "label": t.label, "lang": t.lang, "file": false })));
            silent = info.silent;
        }
    }
    Ok(json_response(json!({ "subs": list, "silent": silent })))
}

/// One subtitle as WebVTT.
pub(super) async fn subs_vtt(State(web): State<Arc<Web>>, headers: HeaderMap, Path((id, sub)): Path<(String, String)>) -> ApiResult<Response> {
    let sess = web.session(&headers)?;
    let missing = ApiError::not_found;
    let item = sess.find(&id).ok_or_else(missing)?;
    let vtt = if let Some(s) = item.subs.into_iter().find(|s| s.id == sub) {
        let sess = sess.clone();
        blocking(move || object::read_all(sess.key(), &s.id, &sess.vault.object_path(&s.id)).map(|b| subs::to_vtt(&s.name, &b))).await?
    } else {
        let track: u64 = sub.strip_prefix('t').and_then(|n| n.parse().ok()).filter(|_| subs::has_tracks(&item.mime)).ok_or_else(missing)?;
        // Held while reading, so asking twice doesn't read the file twice.
        let mut cache = sess.subs.lock().await;
        let tracks = match cache.get(&item.id) {
            Some(t) => t.clone(),
            None => {
                let t = Arc::new(with_file(&web.st, &sess, &item.id, subs::extract).await?);
                if cache.len() >= 16 {
                    cache.clear();
                }
                cache.insert(item.id.clone(), t.clone());
                t
            }
        };
        drop(cache);
        tracks.get(&track).cloned().ok_or_else(missing)?
    };
    Ok(no_store(([(header::CONTENT_TYPE, "text/vtt; charset=utf-8")], vtt).into_response()))
}
