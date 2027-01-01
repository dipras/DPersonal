//! Phone access: HTTPS server on the LAN (self-signed cert; plain HTTP for tunnels), JSON API + the web app (web/dist, embedded).
//!
//! Auth: the library's network password (set in Settings; no password = server can't start) gives a
//! `dp_session` cookie; the master password unlocks `/api/p` for that session. Failed attempts are
//! rate limited. Private media is decrypted chunk by chunk and streamed; responses are `no-store`.
//!
//! Layout: `lifecycle` starts and stops it, `router` below wires the routes, and the handlers live in
//! `auth`, `library`, `media` and `uploads` (shared plumbing in `api`).

mod api;
mod auth;
mod library;
mod lifecycle;
mod media;
mod uploads;

#[cfg(test)]
mod tests;

pub use lifecycle::{ca_url, is_running, last_error, port_needs_permission, allow_low_ports, pwa_url, set_enabled, start, stop, tailscale_url, url, write_private};

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::Router;

use crate::ca;
use crate::config::Config;
use crate::shared::{Session, Shared};
use crate::upload::{self, Uploads};

#[derive(rust_embed::RustEmbed)]
#[folder = "web/dist/"]
struct Assets;

/// State shared by every request. The login logic on it is in `auth`.
pub struct Web {
    st: Arc<Shared>,
    https: bool,
    /// Login token → its state. Tokens die when the public password changes (see `revoke_all`).
    sessions: Mutex<HashMap<String, Tok>>,
    fails: Mutex<VecDeque<Instant>>,
    uploads: Uploads,
}

#[derive(Clone)]
struct Tok {
    gen: u64,
    /// Private vault unlocked on this device.
    private: Option<Weak<Session>>,
}

/// Log every phone out (library password changed).
pub fn revoke_all(st: &Shared) {
    st.web_gen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

/// Request header set by the router for /api/p/* (never trusted from the client).
const SPACE: &str = "x-dp-space";

/// Same routes twice: /api/* = public library, /api/p/* = private vault.
fn space_routes(prefix: &str) -> Router<Arc<Web>> {
    let r = |p: &str| format!("{prefix}{p}");
    use library::*;
    use media::*;
    use uploads::*;
    Router::new()
        // browse
        .route(&r("/library"), get(library))
        .route(&r("/items"), get(items))
        // bytes
        .route(&r("/thumb/{id}"), get(thumb))
        .route(&r("/media/{id}"), get(media))
        .route(&r("/hls/{id}/{q}/{file}"), get(hls))
        .route(&r("/subs/{id}"), get(subs_list))
        .route(&r("/subs/{id}/{sub}"), get(subs_vtt))
        // edit (needs the master password on the device)
        .route(&r("/albums"), post(album_create))
        .route(&r("/albums/{id}"), patch(album_patch).delete(album_delete))
        .route(&r("/items/move"), post(items_move))
        .route(&r("/items/tags"), post(items_tags))
        .route(&r("/items/delete"), post(items_delete))
        .route(&r("/items/position"), post(items_position))
        // upload
        .route(&r("/uploads"), post(upload_create))
        .route(&r("/uploads/{id}"), get(upload_status).delete(upload_cancel))
        .route(&r("/uploads/{id}/finish"), post(upload_finish))
        .route(&r("/uploads/{id}/{index}"), put(upload_chunk).layer(DefaultBodyLimit::max(upload::CHUNK as usize + 4096)))
}

async fn mark_public(mut req: axum::extract::Request) -> axum::extract::Request {
    req.headers_mut().remove(SPACE);
    req
}

async fn mark_private(mut req: axum::extract::Request) -> axum::extract::Request {
    req.headers_mut().insert(SPACE, HeaderValue::from_static("private"));
    req
}

pub fn router(st: Arc<Shared>) -> Router {
    let https = st.config.lock().unwrap().server_https;
    let web = Arc::new(Web { st, https, sessions: Mutex::new(HashMap::new()), fails: Mutex::new(VecDeque::new()), uploads: Uploads::default() });
    use auth::{lock, login, logout, status, unlock};
    Router::new()
        .route("/ca.crt", get(ca_download))
        .route("/api/status", get(status))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/unlock", post(unlock))
        .route("/api/lock", post(lock))
        .merge(space_routes("/api").route_layer(axum::middleware::map_request(mark_public)))
        .merge(space_routes("/api/p").route_layer(axum::middleware::map_request(mark_private)))
        .fallback(get(asset))
        .with_state(web)
        .layer(axum::middleware::map_response(security_headers))
}

const CA_MIME: &str = "application/x-x509-ca-cert";
const CA_DISPOSITION: &str = "attachment; filename=\"DPersonal-CA.crt\"";

/// The local CA's certificate (public) for the phone to install; only while "Install as app" is on.
async fn ca_download(State(web): State<Arc<Web>>) -> Response {
    let on = web.st.config.lock().unwrap().server_pwa;
    match ca::ca_pem(&Config::dir()).filter(|_| on) {
        Some(pem) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, CA_MIME), (header::CONTENT_DISPOSITION, CA_DISPOSITION), (header::CACHE_CONTROL, "no-store")],
            pem,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn security_headers(mut res: Response) -> Response {
    let h = res.headers_mut();
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'self'; img-src 'self' data: blob:; media-src 'self' blob:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'"),
    );
    res
}

/// The web app (embedded `web/dist`); unknown paths get `index.html` so client-side routes survive a reload.
async fn asset(uri: axum::http::Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let (file, path) = match Assets::get(path).filter(|_| !path.is_empty()) {
        Some(f) => (f, path),
        None => match Assets::get("index.html") {
            Some(f) => (f, "index.html"),
            None => return (StatusCode::NOT_FOUND, "Web app not built").into_response(),
        },
    };
    let mime = file.metadata.mimetype().to_string();
    let cache = if path.starts_with("assets/") { "public, max-age=31536000, immutable" } else { "no-store" };
    (StatusCode::OK, [(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, cache.to_string())], file.data.into_owned()).into_response()
}
