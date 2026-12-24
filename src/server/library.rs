//! Browsing the library, and editing it (albums, tags, moves, deletes, resume positions).

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use super::api::{bad, json_response, ok_json, tags, ApiError, ApiResult};
use super::Web;
use crate::index::{Index, Kind};

/// Can Android Chrome show it?
pub(super) fn playable(mime: &str) -> bool {
    matches!(
        mime,
        "image/jpeg" | "image/png" | "image/gif" | "image/webp" | "image/bmp" | "image/avif" | "video/mp4" | "video/webm" | "video/quicktime"
            | "video/x-matroska"
    )
}

/// Album cover thumbnail: the chosen cover item, else the newest item with a thumbnail.
fn cover_thumb(idx: &Index, album: Option<&str>, cover: Option<&str>) -> Option<String> {
    if let Some(t) = cover.and_then(|c| idx.items.iter().find(|i| i.id == c)).and_then(|i| i.thumb.clone()) {
        return Some(t);
    }
    idx.items.iter().filter(|i| i.album.as_deref() == album && i.thumb.is_some()).max_by_key(|i| i.added).and_then(|i| i.thumb.clone())
}

pub(super) fn library_json(idx: &Index) -> Value {
    let count = |album: Option<&str>| {
        let mut n = (0u64, 0u64, 0u64, 0u64); // count, photos, videos, updated
        for i in idx.items.iter().filter(|i| i.album.as_deref() == album) {
            n.0 += 1;
            if i.kind == Kind::Image {
                n.1 += 1;
            } else {
                n.2 += 1;
            }
            n.3 = n.3.max(i.added);
        }
        n
    };
    let albums: Vec<Value> = idx
        .albums
        .iter()
        .map(|a| {
            let (c, p, v, u) = count(Some(&a.id));
            json!({
                "id": a.id, "name": a.name, "tags": a.tags, "cover": cover_thumb(idx, Some(&a.id), a.cover.as_deref()),
                "count": c, "photos": p, "videos": v, "created": a.created, "updated": u,
            })
        })
        .collect();
    let (c, p, v, _) = count(None);
    // Tag → number of albums and Unsorted items with it, sorted by name.
    let mut tags: std::collections::BTreeMap<&str, u64> = Default::default();
    let unsorted = idx.items.iter().filter(|i| i.album.is_none()).flat_map(|i| &i.tags);
    for t in idx.albums.iter().flat_map(|a| &a.tags).chain(unsorted) {
        *tags.entry(t).or_default() += 1;
    }
    json!({
        "albums": albums,
        "unsorted": { "count": c, "photos": p, "videos": v, "cover": cover_thumb(idx, None, None) },
        "tags": tags.keys().collect::<Vec<_>>(),
        "tag_counts": tags,
    })
}

pub(super) async fn library(State(web): State<Arc<Web>>, headers: HeaderMap) -> ApiResult<Response> {
    let sess = web.session(&headers)?;
    let body = library_json(&sess.index.lock().unwrap());
    Ok(json_response(body))
}

#[derive(Deserialize)]
pub(super) struct ItemsQuery {
    album: String,
}

pub(super) async fn items(State(web): State<Arc<Web>>, headers: HeaderMap, Query(q): Query<ItemsQuery>) -> ApiResult<Response> {
    let sess = web.session(&headers)?;
    // What the owner watched is not for friends.
    let owner = web.owner(&headers).is_ok();
    let idx = sess.index.lock().unwrap();
    let mut list: Vec<_> = idx
        .items
        .iter()
        .filter(|i| match q.album.as_str() {
            "all" => true,
            "unsorted" => i.album.is_none(),
            id => i.album.as_deref() == Some(id),
        })
        .collect();
    list.sort_by(|a, b| b.modified.cmp(&a.modified).then(b.added.cmp(&a.added)));
    let body: Vec<Value> = list
        .iter()
        .map(|i| {
            let mut v = json!({
                "id": i.id, "name": i.name, "kind": i.kind, "mime": i.mime, "size": i.size, "added": i.added,
                "modified": i.modified, "thumb": i.thumb, "album": i.album, "tags": i.tags, "direct": playable(&i.mime),
                // Converted on the laptop, a video the phone can't take as it is plays too.
                "playable": playable(&i.mime) || (i.kind == Kind::Video && i.media.as_ref().is_some_and(|m| m.known() && m.dur > 0.0)),
            });
            if let Some(m) = i.media.as_ref().filter(|m| m.known()) {
                v["media"] = json!({ "w": m.w, "h": m.h, "dur": m.dur, "vcodec": m.vcodec, "acodec": m.acodec, "label": m.label() });
            }
            if let Some(s) = i.media.as_ref().and_then(|m| m.strip.as_ref()) {
                v["strip"] = json!(s);
            }
            if owner {
                v["resume"] = json!(i.resume.map(|r| r.pos));
            }
            v
        })
        .collect();
    Ok(json_response(body))
}

#[derive(Deserialize)]
pub(super) struct NameReq {
    name: String,
}

pub(super) async fn album_create(State(web): State<Arc<Web>>, headers: HeaderMap, Json(req): Json<NameReq>) -> ApiResult<Response> {
    let sess = web.editor(&headers)?;
    let id = sess.create_album(&req.name).map_err(bad)?;
    web.st.bump_index();
    Ok(json_response(json!({ "id": id })))
}

#[derive(Deserialize)]
pub(super) struct AlbumPatch {
    name: Option<String>,
    tags: Option<Vec<String>>,
    cover: Option<String>,
}

pub(super) async fn album_patch(State(web): State<Arc<Web>>, headers: HeaderMap, Path(id): Path<String>, Json(req): Json<AlbumPatch>) -> ApiResult<Response> {
    let sess = web.editor(&headers)?;
    if sess.index.lock().unwrap().album(&id).is_none() {
        return Err(ApiError::not_found());
    }
    if let Some(n) = &req.name {
        sess.rename_album(&id, n).map_err(bad)?;
    }
    if let Some(t) = &req.tags {
        sess.set_album_tags(&id, tags(t)).map_err(bad)?;
    }
    if let Some(c) = &req.cover {
        if sess.find(c).is_none_or(|i| i.album.as_deref() != Some(id.as_str())) {
            return Err(ApiError(StatusCode::BAD_REQUEST, "bad_request", "The cover must be in this album".into()));
        }
        sess.set_album_cover(&id, c).map_err(bad)?;
    }
    Ok(ok_json(&web.st))
}

pub(super) async fn album_delete(State(web): State<Arc<Web>>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Response> {
    let sess = web.editor(&headers)?;
    if sess.index.lock().unwrap().album(&id).is_none() {
        return Err(ApiError::not_found());
    }
    sess.delete_album(&id).map_err(bad)?;
    Ok(ok_json(&web.st))
}

#[derive(Deserialize)]
pub(super) struct MoveReq {
    ids: Vec<String>,
    album: Option<String>,
}

pub(super) async fn items_move(State(web): State<Arc<Web>>, headers: HeaderMap, Json(req): Json<MoveReq>) -> ApiResult<Response> {
    let sess = web.editor(&headers)?;
    sess.move_items(&req.ids, req.album.as_deref()).map_err(bad)?;
    Ok(ok_json(&web.st))
}

#[derive(Deserialize)]
pub(super) struct TagsReq {
    ids: Vec<String>,
    #[serde(default)]
    add: Vec<String>,
    #[serde(default)]
    remove: Vec<String>,
}

pub(super) async fn items_tags(State(web): State<Arc<Web>>, headers: HeaderMap, Json(req): Json<TagsReq>) -> ApiResult<Response> {
    let sess = web.editor(&headers)?;
    // Own tags only apply to Unsorted media.
    let ids: Vec<String> = {
        let idx = sess.index.lock().unwrap();
        req.ids.iter().filter(|id| idx.items.iter().any(|i| &i.id == *id && i.album.is_none())).cloned().collect()
    };
    sess.tag_items(&ids, &tags(&req.add), &tags(&req.remove)).map_err(bad)?;
    Ok(ok_json(&web.st))
}

#[derive(Deserialize)]
pub(super) struct IdsReq {
    ids: Vec<String>,
}

pub(super) async fn items_delete(State(web): State<Arc<Web>>, headers: HeaderMap, Json(req): Json<IdsReq>) -> ApiResult<Response> {
    let sess = web.editor(&headers)?;
    let st = web.st.clone();
    tokio::task::spawn_blocking(move || sess.delete_items(&req.ids)).await.map_err(ApiError::internal)?.map_err(bad)?;
    Ok(ok_json(&st))
}

#[derive(Deserialize)]
pub(super) struct PositionReq {
    id: String,
    pos: f64,
    dur: f64,
}

pub(super) async fn items_position(State(web): State<Arc<Web>>, headers: HeaderMap, Json(req): Json<PositionReq>) -> ApiResult<Response> {
    let sess = web.editor(&headers)?;
    sess.set_position(&req.id, req.pos, req.dur).map_err(bad)?;
    Ok(ok_json(&web.st))
}
