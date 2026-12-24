//! Phone access: HTTPS server on the LAN (self-signed cert; plain HTTP for tunnels), JSON API + the web app (web/dist, embedded).
//!
//! Auth: the library's network password (set in Settings; no password = server can't start) gives a
//! `dp_session` cookie; the master password unlocks `/api/p` for that session. Failed attempts are
//! rate limited. Private media is decrypted chunk by chunk and streamed; responses are `no-store`.

use std::collections::{HashMap, VecDeque};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, UdpSocket};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::ca;
use crate::config::{Bind, Config};
use crate::crypto;
use crate::index::{normalize_tag, Index, Kind};
use crate::upload::{self, Uploads};
use crate::object::{self, ObjectReader};
use crate::shared::{Session, Shared};
use crate::subs;
use crate::transcode;

const MAX_FAILS_PER_MIN: usize = 5;

#[derive(rust_embed::RustEmbed)]
#[folder = "web/dist/"]
struct Assets;

// ------------------------------------------------------------------ lifecycle

struct Running {
    bind: Bind,
    port: u16,
    https: bool,
    /// `<pc>.local`, when the certificate comes from the local CA ("Install as app").
    pwa_host: Option<String>,
    /// Set to end the address watcher of this run.
    watch_stop: Arc<std::sync::atomic::AtomicBool>,
    /// Answers `<pc>.local` for Android (see `mdns`).
    mdns: Option<crate::mdns::Responder>,
    stop: tokio::sync::oneshot::Sender<()>,
    thread: std::thread::JoinHandle<()>,
}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);
/// The local CA is in use: /ca.crt is also served over plain HTTP (the phone doesn't trust anything yet).
/// Separate from RUNNING because `stop` holds that lock while it waits for the server thread.
static PWA_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Starting and stopping happen one at a time (the address watcher restarts the server on its own thread).
static LIFECYCLE: Mutex<()> = Mutex::new(());
static LAST_ERROR: Mutex<String> = Mutex::new(String::new());

pub fn is_running() -> bool {
    RUNNING.lock().unwrap().as_ref().is_some_and(|r| !r.thread.is_finished())
}

pub fn last_error() -> String {
    LAST_ERROR.lock().unwrap().clone()
}

/// `https://<lan-ip>:<port>` while running (`localhost` if only this computer can connect).
pub fn url() -> Option<String> {
    let (bind, base) = running_at()?;
    let host = if bind == Bind::Localhost { None } else { local_ip() };
    Some(base(&host.unwrap_or_else(|| "localhost".into())))
}

/// `https://<pc>.local:<port>` while running with the local CA: the address to install the app from.
pub fn pwa_url() -> Option<String> {
    let host = RUNNING.lock().unwrap().as_ref().filter(|r| !r.thread.is_finished())?.pwa_host.clone()?;
    let (_, base) = running_at()?;
    Some(base(&host))
}

/// Where the phone downloads the CA certificate: plain HTTP on the LAN address, which works before it trusts anything.
pub fn ca_url() -> Option<String> {
    pwa_url()?;
    // The port stays in the address even if it is 443: plain HTTP goes to the same port as HTTPS.
    let port = RUNNING.lock().unwrap().as_ref()?.port;
    Some(format!("http://{}:{port}/ca.crt", local_ip().unwrap_or_else(|| "localhost".into())))
}

/// Same for devices in this computer's Tailscale network, if it is in one.
pub fn tailscale_url() -> Option<String> {
    let (bind, base) = running_at()?;
    let ip = tailscale_ip().filter(|_| bind != Bind::Localhost)?;
    Some(base(&ip))
}

/// What the running server listens on, and the address for a host name.
fn running_at() -> Option<(Bind, impl Fn(&str) -> String)> {
    let r = RUNNING.lock().unwrap();
    let r = r.as_ref().filter(|r| !r.thread.is_finished())?;
    let (scheme, port) = (if r.https { "https" } else { "http" }, r.port);
    // The default port of the scheme is left out: `https://pc.local`, not `https://pc.local:443`.
    let suffix = if (r.https && port == 443) || (!r.https && port == 80) { String::new() } else { format!(":{port}") };
    Some((r.bind, move |host: &str| format!("{scheme}://{host}{suffix}")))
}

/// IP of the default network interface (no packet is sent).
pub fn local_ip() -> Option<String> {
    source_ip("10.254.254.254:1").map(|ip| ip.to_string())
}

/// This computer's Tailscale IP: the one used to reach Tailscale's own 100.100.100.100, if it is in their range.
/// Some providers use that range too, but then it is the default interface's.
fn tailscale_ip() -> Option<String> {
    let ip = source_ip("100.100.100.100:1").filter(is_tailscale)?.to_string();
    (Some(&ip) != local_ip().as_ref()).then_some(ip)
}

/// 100.64.0.0/10
fn is_tailscale(ip: &Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && b & 0xc0 == 64
}

fn source_ip(to: &str) -> Option<Ipv4Addr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect(to).ok()?;
    match s.local_addr().ok()? {
        SocketAddr::V4(a) => Some(*a.ip()),
        SocketAddr::V6(_) => None,
    }
}

pub fn start(st: &Arc<Shared>) -> Result<()> {
    let _guard = LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
    restart(st)
}

fn restart(st: &Arc<Shared>) -> Result<()> {
    stop_running();
    let res = start_inner(st);
    *LAST_ERROR.lock().unwrap() = res.as_ref().err().map(|e| format!("{e:#}")).unwrap_or_default();
    res
}

/// Switch phone access on or off and remember it (settings and tray).
pub fn set_enabled(st: &Arc<Shared>, on: bool) {
    st.config.lock().unwrap().server_enabled = on;
    let _ = st.save_config();
    if on {
        let _ = start(st); // the error shows in Settings
    } else {
        stop();
    }
}

fn listen(bind: Bind, port: u16) -> Result<TcpListener> {
    use socket2::{Domain, Socket, Type};
    let addr = match bind {
        Bind::Localhost => SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        Bind::Ipv4 => SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)),
        Bind::Ipv6 => SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)),
    };
    let open = || -> std::io::Result<TcpListener> {
        let s = Socket::new(Domain::for_address(addr), Type::STREAM, None)?;
        if addr.is_ipv6() {
            s.set_only_v6(false)?; // Windows leaves IPv4 out by default
        }
        #[cfg(unix)]
        s.set_reuse_address(true)?;
        s.bind(&addr.into())?;
        s.listen(1024)?;
        s.set_nonblocking(true)?;
        Ok(s.into())
    };
    open().map_err(|e| match e.kind() {
        std::io::ErrorKind::AddrInUse => anyhow!("port {port} is in use"),
        _ => anyhow!("can't listen on {addr}: {e}"),
    })
}

fn start_inner(st: &Arc<Shared>) -> Result<()> {
    if !st.library().has_password() {
        anyhow::bail!("Set a network password first.");
    }
    let (bind, port, https, pwa) = {
        let c = st.config.lock().unwrap();
        (c.server_bind, c.server_port, c.server_https, c.server_pwa)
    };
    let mut pwa_host = None;
    let mut lan_at_start = None;
    let tls = if https {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        if pwa {
            let host = ca::hostname().ok_or_else(|| anyhow!("This PC's name can't be used as a network name."))?;
            let mut names = vec![format!("{host}.local"), host.clone(), "localhost".to_string(), "127.0.0.1".to_string()];
            lan_at_start = local_ip();
            names.extend(lan_at_start.clone()); // fallback where `.local` names don't resolve
            pwa_host = Some(format!("{host}.local"));
            Some(ca::server_cert(&Config::dir(), &names)?)
        } else {
            Some(load_or_create_cert()?)
        }
    } else {
        None
    };
    let listener = listen(bind, port)?;
    // On 443 the address is typed without a port, and a browser starts with plain http (port 80): send it to https.
    // Without a listener there, Windows' firewall drops the connection and the page loads forever. Best effort.
    let plain80 = if https && port == 443 { listen(bind, 80).ok() } else { None };
    upload::clear_staging(&st.vault().root);
    upload::clear_staging(&st.library().root);
    let app = router(st.clone());
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let thread = std::thread::Builder::new().name("server".into()).spawn(move || {
        let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
            Ok(rt) => rt,
            Err(e) => return *LAST_ERROR.lock().unwrap() = e.to_string(),
        };
        rt.block_on(async move {
            if let Some(l) = plain80 {
                tokio::spawn(http_to_https(l));
            }
            let serve = async {
                let Some((cert, key)) = tls else {
                    return axum_server::from_tcp(listener)?.serve(app.into_make_service()).await;
                };
                let config = axum_server::tls_rustls::RustlsConfig::from_pem(cert, key).await?;
                let acceptor = axum_server::tls_rustls::RustlsAcceptor::new(config).acceptor(HttpRedirect { port });
                axum_server::from_tcp(listener)?.acceptor(acceptor).serve(app.into_make_service()).await
            };
            tokio::select! {
                r = serve => if let Err(e) = r { *LAST_ERROR.lock().unwrap() = e.to_string(); },
                _ = rx => {}
            }
        });
        rt.shutdown_timeout(Duration::from_secs(1));
    })?;
    PWA_ON.store(pwa_host.is_some(), std::sync::atomic::Ordering::SeqCst);
    let watch_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    if pwa_host.is_some() {
        spawn_address_watch(st.clone(), lan_at_start, watch_stop.clone());
    }
    // Not fatal if port 5353 can't be opened: the LAN address still works.
    let mdns = pwa_host.as_deref().and_then(|h| crate::mdns::Responder::start(h, crate::mdns::MDNS_PORT, || local_ip().and_then(|s| s.parse().ok())).ok());
    *RUNNING.lock().unwrap() = Some(Running { bind, port, https, pwa_host, watch_stop, mdns, stop: tx, thread });
    Ok(())
}

/// The LAN address changed to another one (no address at all, e.g. Wi-Fi off, is not a change).
fn ip_changed(at_start: Option<&str>, now: Option<&str>) -> bool {
    now.is_some() && now != at_start
}

/// With the local CA the certificate names the LAN address. When it changes, issue the certificate again
/// and restart, so the address keeps working without the phone doing anything (its copy of the CA stays valid).
fn spawn_address_watch(st: Arc<Shared>, at_start: Option<String>, stop: Arc<std::sync::atomic::AtomicBool>) {
    use std::sync::atomic::Ordering::SeqCst;
    let _ = std::thread::Builder::new().name("address-watch".into()).spawn(move || loop {
        for _ in 0..5 {
            std::thread::sleep(Duration::from_secs(1));
            if stop.load(SeqCst) {
                return;
            }
        }
        if ip_changed(at_start.as_deref(), local_ip().as_deref()) {
            let _guard = LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
            if !stop.load(SeqCst) {
                let _ = restart(&st); // an error shows in Settings
                st.notify();
            }
            return;
        }
    });
}

/// Plain `http://` on the HTTPS port (Chrome does that for typed IPs): answer with a redirect to https.
#[derive(Clone)]
struct HttpRedirect {
    port: u16,
}

impl<S: Send + 'static> axum_server::accept::Accept<tokio::net::TcpStream, S> for HttpRedirect {
    type Stream = tokio::net::TcpStream;
    type Service = S;
    type Future = std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<(tokio::net::TcpStream, S)>> + Send>>;

    fn accept(&self, stream: tokio::net::TcpStream, service: S) -> Self::Future {
        let port = self.port;
        Box::pin(async move {
            let mut first = [0u8; 1];
            let n = tokio::time::timeout(Duration::from_secs(10), stream.peek(&mut first)).await.map_err(std::io::Error::other)??;
            if n == 1 && first[0] == 0x16 {
                return Ok((stream, service)); // TLS handshake
            }
            let _ = tokio::time::timeout(Duration::from_secs(5), redirect(stream, port)).await;
            Err(std::io::Error::other("plain http, redirected"))
        })
    }
}

/// Port 80: everything is answered with a redirect to https on 443 (and the CA certificate, for a phone that doesn't trust anything yet).
async fn http_to_https(listener: TcpListener) {
    let Ok(listener) = tokio::net::TcpListener::from_std(listener) else { return };
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                tokio::spawn(async move {
                    let _ = tokio::time::timeout(Duration::from_secs(5), redirect(stream, 443)).await;
                });
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
        }
    }
}

async fn redirect(mut stream: tokio::net::TcpStream, port: u16) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    while buf.len() < 8192 && !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let head = String::from_utf8_lossy(&buf);
    let path = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .filter(|p| p.starts_with('/') && p.chars().all(|c| c.is_ascii_graphic()))
        .unwrap_or("/")
        .to_string();
    if path == "/ca.crt" && PWA_ON.load(std::sync::atomic::Ordering::SeqCst) {
        if let Some(pem) = ca::ca_pem(&Config::dir()) {
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {CA_MIME}\r\nContent-Disposition: {CA_DISPOSITION}\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", pem.len());
            stream.write_all(head.as_bytes()).await?;
            stream.write_all(&pem).await?;
            return stream.shutdown().await;
        }
    }
    let host = head
        .lines()
        .find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("host")).map(|(_, v)| v.trim().to_string()))
        .map(|h| h.rsplit_once(':').map(|(a, _)| a.to_string()).unwrap_or(h))
        .filter(|h| !h.is_empty() && h.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'))
        .or_else(local_ip)
        .unwrap_or_else(|| "localhost".into());
    let port = if port == 443 { String::new() } else { format!(":{port}") };
    let res = format!("HTTP/1.1 301 Moved Permanently\r\nLocation: https://{host}{port}{path}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    stream.write_all(res.as_bytes()).await?;
    stream.shutdown().await
}

pub fn stop() {
    let _guard = LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
    stop_running();
}

fn stop_running() {
    PWA_ON.store(false, std::sync::atomic::Ordering::SeqCst);
    if let Some(r) = RUNNING.lock().unwrap().take() {
        r.watch_stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(m) = r.mdns {
            m.stop();
        }
        let _ = r.stop.send(());
        let _ = r.thread.join();
    }
}

/// Write a file only this user can read.
pub fn write_private(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    std::io::Write::write_all(&mut o.open(path)?, data)
}

/// Self-signed certificate, kept next to config.json.
fn load_or_create_cert() -> Result<(Vec<u8>, Vec<u8>)> {
    let dir = Config::dir();
    let (cp, kp) = (dir.join("server-cert.pem"), dir.join("server-key.pem"));
    if let (Ok(c), Ok(k)) = (std::fs::read(&cp), std::fs::read(&kp)) {
        return Ok((c, k));
    }
    let ck = rcgen::generate_simple_self_signed(vec!["dpersonal.local".to_string(), "localhost".to_string()])?;
    let (c, k) = (ck.cert.pem().into_bytes(), ck.signing_key.serialize_pem().into_bytes());
    std::fs::create_dir_all(&dir)?;
    std::fs::write(&cp, &c)?;
    write_private(&kp, &k)?;
    Ok((c, k))
}

// ------------------------------------------------------------------ state & auth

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
    Router::new()
        .route(&r("/library"), get(library))
        .route(&r("/items"), get(items))
        .route(&r("/thumb/{id}"), get(thumb))
        .route(&r("/media/{id}"), get(media))
        .route(&r("/hls/{id}/{q}/{file}"), get(hls))
        .route(&r("/subs/{id}"), get(subs_list))
        .route(&r("/subs/{id}/{sub}"), get(subs_vtt))
        .route(&r("/albums"), post(album_create))
        .route(&r("/albums/{id}"), patch(album_patch).delete(album_delete))
        .route(&r("/items/move"), post(items_move))
        .route(&r("/items/tags"), post(items_tags))
        .route(&r("/items/delete"), post(items_delete))
        .route(&r("/items/position"), post(items_position))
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

struct ApiError(StatusCode, &'static str, String);

impl ApiError {
    fn new(status: StatusCode, code: &'static str) -> Self {
        Self(status, code, String::new())
    }
    fn internal(e: impl std::fmt::Display) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut r = (self.0, Json(json!({ "error": self.1, "message": self.2 }))).into_response();
        r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        r
    }
}

type ApiResult<T> = std::result::Result<T, ApiError>;

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}

const COOKIE_TLS: &str = "dp_session";
/// Its own name: a browser that still has the `Secure` one refuses to replace it over plain HTTP.
const COOKIE_PLAIN: &str = "dp_session_http";

fn set_cookie(name: &str, value: &str, max_age: Option<u64>) -> HeaderValue {
    let secure = if name == COOKIE_TLS { " Secure;" } else { "" };
    let age = max_age.map(|a| format!("; Max-Age={a}")).unwrap_or_default();
    HeaderValue::from_str(&format!("{name}={value}; Path=/; HttpOnly;{secure} SameSite=Strict{age}")).unwrap()
}

impl Web {
    /// The login cookie for this request. Browsers drop `Secure` cookies on plain HTTP; a tunnel that adds HTTPS says so.
    fn cookie_name(&self, headers: &HeaderMap) -> &'static str {
        let tunnel = || headers.get("x-forwarded-proto").is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"https"));
        if self.https || tunnel() { COOKIE_TLS } else { COOKIE_PLAIN }
    }

    fn tok(&self, headers: &HeaderMap) -> ApiResult<(String, Tok)> {
        let locked = || ApiError::new(StatusCode::UNAUTHORIZED, "locked");
        let token = cookie(headers, self.cookie_name(headers)).ok_or_else(locked)?;
        let tok = self.sessions.lock().unwrap().get(&token).cloned().ok_or_else(locked)?;
        if tok.gen != self.st.web_gen.load(std::sync::atomic::Ordering::SeqCst) {
            self.sessions.lock().unwrap().remove(&token);
            return Err(locked());
        }
        Ok((token, tok))
    }

    /// The private vault this device unlocked, if still unlocked.
    fn private_of(&self, tok: &Tok) -> Option<Arc<Session>> {
        tok.private.as_ref().and_then(Weak::upgrade).filter(|s| self.st.is_current(s))
    }

    /// The library or vault the request is for (by route), after login.
    fn session(&self, headers: &HeaderMap) -> ApiResult<Arc<Session>> {
        let (_, tok) = self.tok(headers)?;
        if headers.get(SPACE).is_some() {
            let s = self.private_of(&tok).ok_or(ApiError::new(StatusCode::UNAUTHORIZED, "private_locked"))?;
            self.st.touch();
            return Ok(s);
        }
        self.st.public().ok_or(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "no_library"))
    }

    /// Where an upload goes. Like edits, it needs the master password on this device.
    fn upload_session(&self, headers: &HeaderMap) -> ApiResult<Arc<Session>> {
        let sess = self.session(headers)?;
        self.owner(headers)?;
        Ok(sess)
    }

    /// Uploads, edits and deletes: only with the private vault unlocked on this device.
    fn owner(&self, headers: &HeaderMap) -> ApiResult<()> {
        let (_, tok) = self.tok(headers)?;
        match self.private_of(&tok) {
            Some(_) => {
                self.st.touch(); // no auto-lock in the middle of a long upload
                Ok(())
            }
            None => Err(ApiError(StatusCode::FORBIDDEN, "read_only", "Enter the master password first.".into())),
        }
    }

    /// Wrong passwords: 5 a minute.
    fn check_rate(&self) -> ApiResult<()> {
        let mut fails = self.fails.lock().unwrap();
        while fails.front().is_some_and(|t| t.elapsed() > Duration::from_secs(60)) {
            fails.pop_front();
        }
        if fails.len() >= MAX_FAILS_PER_MIN {
            return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "rate_limited", "Too many attempts. Wait a minute.".into()));
        }
        Ok(())
    }

    fn failed(&self) -> ApiError {
        self.fails.lock().unwrap().push_back(Instant::now());
        ApiError::new(StatusCode::UNAUTHORIZED, "bad_password")
    }
}

// ------------------------------------------------------------------ auth endpoints

#[derive(Deserialize)]
struct StatusQuery {
    /// "1": a video is playing there, so hold off auto-lock.
    active: Option<String>,
}

async fn status(State(web): State<Arc<Web>>, headers: HeaderMap, Query(q): Query<StatusQuery>) -> Response {
    let tok = web.tok(&headers).ok();
    if q.active.is_some() && tok.as_ref().is_some_and(|(_, t)| web.private_of(t).is_some()) {
        web.st.touch();
    }
    let body = json!({
        "authed": tok.is_some(),
        "private": tok.as_ref().is_some_and(|(_, t)| web.private_of(t).is_some()),
        "library": web.st.public().is_some(),
    });
    no_store(Json(body).into_response())
}

#[derive(Deserialize)]
struct LoginReq {
    password: String,
}

/// Public password → a token for the library.
async fn login(State(web): State<Arc<Web>>, headers: HeaderMap, Json(req): Json<LoginReq>) -> ApiResult<Response> {
    let password = Zeroizing::new(req.password);
    web.check_rate()?;
    if web.st.public().is_none() {
        return Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "no_library"));
    }
    let lib = web.st.library();
    if !lib.has_password() {
        return Err(ApiError(StatusCode::SERVICE_UNAVAILABLE, "no_password", "Network access isn't set up on the laptop.".into()));
    }
    let ok = tokio::task::spawn_blocking(move || lib.verify(&password).is_ok()).await.map_err(ApiError::internal)?;
    if !ok {
        return Err(web.failed());
    }
    let token = hex::encode(crypto::random::<32>());
    {
        let gen = web.st.web_gen.load(std::sync::atomic::Ordering::SeqCst);
        let mut map = web.sessions.lock().unwrap();
        map.retain(|_, t| t.gen == gen);
        map.insert(token.clone(), Tok { gen, private: None });
    }
    let mut res = Json(json!({ "ok": true })).into_response();
    res.headers_mut().insert(header::SET_COOKIE, set_cookie(web.cookie_name(&headers), &token, None));
    Ok(no_store(res))
}

async fn logout(State(web): State<Arc<Web>>, headers: HeaderMap) -> Response {
    if let Some(t) = cookie(&headers, web.cookie_name(&headers)) {
        web.sessions.lock().unwrap().remove(&t);
    }
    let mut res = Json(json!({ "ok": true })).into_response();
    res.headers_mut().insert(header::SET_COOKIE, set_cookie(web.cookie_name(&headers), "", Some(0)));
    no_store(res)
}

/// Master password → this device may open the private vault (unlocking it if needed).
async fn unlock(State(web): State<Arc<Web>>, headers: HeaderMap, Json(req): Json<LoginReq>) -> ApiResult<Response> {
    let (token, _) = web.tok(&headers)?;
    let password = Zeroizing::new(req.password);
    web.check_rate()?;
    let st = web.st.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<Arc<Session>> {
        let vault = st.vault();
        if !vault.exists() {
            return Err(anyhow!("no vault"));
        }
        match st.private() {
            Some(s) => {
                vault.verify(&password)?;
                Ok(s)
            }
            None => {
                let (master, index) = vault.unlock(&password)?;
                st.set_session(Session { vault, master, index: Mutex::new(index), subs: Default::default() });
                st.private().ok_or_else(|| anyhow!("locked"))
            }
        }
    })
    .await
    .map_err(ApiError::internal)?;
    // No vault and a wrong password look the same.
    let sess = res.map_err(|_| web.failed())?;
    if let Some(t) = web.sessions.lock().unwrap().get_mut(&token) {
        t.private = Some(Arc::downgrade(&sess));
    }
    web.st.touch();
    Ok(no_store(Json(json!({ "ok": true })).into_response()))
}

/// Leave private on this device (the vault itself stays as it is on the laptop).
async fn lock(State(web): State<Arc<Web>>, headers: HeaderMap) -> ApiResult<Response> {
    let (token, _) = web.tok(&headers)?;
    if let Some(t) = web.sessions.lock().unwrap().get_mut(&token) {
        t.private = None;
    }
    Ok(no_store(Json(json!({ "ok": true })).into_response()))
}
// ------------------------------------------------------------------ library

fn no_store(mut r: Response) -> Response {
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

/// Can Android Chrome show it?
pub fn playable(mime: &str) -> bool {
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

pub fn library_json(idx: &Index) -> Value {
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

async fn library(State(web): State<Arc<Web>>, headers: HeaderMap) -> ApiResult<Response> {
    let sess = web.session(&headers)?;
    let body = library_json(&sess.index.lock().unwrap());
    Ok(no_store(Json(body).into_response()))
}

#[derive(Deserialize)]
struct ItemsQuery {
    album: String,
}

async fn items(State(web): State<Arc<Web>>, headers: HeaderMap, Query(q): Query<ItemsQuery>) -> ApiResult<Response> {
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
    Ok(no_store(Json(body).into_response()))
}

async fn thumb(State(web): State<Arc<Web>>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Response> {
    let sess = web.session(&headers)?;
    // Only thumbnails and filmstrips of media items.
    let known = |i: &crate::index::Item| i.thumb.as_deref() == Some(id.as_str()) || i.media.as_ref().and_then(|m| m.strip.as_deref()) == Some(id.as_str());
    if !sess.index.lock().unwrap().items.iter().any(known) {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "not_found"));
    }
    let bytes = tokio::task::spawn_blocking(move || object::read_all(sess.key(), &id, &sess.vault.object_path(&id)))
        .await
        .map_err(ApiError::internal)?
        .map_err(ApiError::internal)?;
    let mut r = (StatusCode::OK, [(header::CONTENT_TYPE, "image/jpeg")], bytes).into_response();
    r = no_store(r);
    Ok(r)
}

/// "bytes=a-b" / "bytes=a-" / "bytes=-n" → inclusive range.
fn parse_range(h: &str, len: u64) -> Option<(u64, u64)> {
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

async fn media(State(web): State<Arc<Web>>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Response> {
    let sess = web.session(&headers)?;
    let item = sess.find(&id).ok_or(ApiError::new(StatusCode::NOT_FOUND, "not_found"))?;
    let path = sess.vault.object_path(&item.id);
    let (master_sess, oid) = (sess.clone(), item.id.clone());
    let mut reader = tokio::task::spawn_blocking(move || ObjectReader::open(master_sess.key(), &oid, &path))
        .await
        .map_err(ApiError::internal)?
        .map_err(ApiError::internal)?;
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
async fn hls(State(web): State<Arc<Web>>, headers: HeaderMap, Path((id, q, file)): Path<(String, u32, String)>) -> ApiResult<Response> {
    let sess = web.session(&headers)?;
    let not_found = || ApiError::new(StatusCode::NOT_FOUND, "not_found");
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
async fn with_file<T: Send + 'static>(
    st: &Arc<Shared>,
    sess: &Arc<Session>,
    id: &str,
    f: impl FnOnce(subs::ObjectFile<Box<dyn Fn() -> bool + Send>>, &std::sync::atomic::AtomicBool) -> Result<T> + Send + 'static,
) -> ApiResult<T> {
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let _guard = StopOnDrop(stop.clone());
    let (st, sess, id) = (st.clone(), sess.clone(), id.to_string());
    tokio::task::spawn_blocking(move || {
        let reader = ObjectReader::open(sess.key(), &id, &sess.vault.object_path(&id))?;
        f(subs::ObjectFile::new(reader, stop.clone(), Box::new(move || st.is_current(&sess))), &stop)
    })
    .await
    .map_err(ApiError::internal)?
    .map_err(ApiError::internal)
}

/// Subtitle files of a video, then the text tracks inside it.
async fn subs_list(State(web): State<Arc<Web>>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Response> {
    let sess = web.session(&headers)?;
    let item = sess.find(&id).ok_or(ApiError::new(StatusCode::NOT_FOUND, "not_found"))?;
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
    Ok(no_store(Json(json!({ "subs": list, "silent": silent })).into_response()))
}

/// One subtitle as WebVTT.
async fn subs_vtt(State(web): State<Arc<Web>>, headers: HeaderMap, Path((id, sub)): Path<(String, String)>) -> ApiResult<Response> {
    let sess = web.session(&headers)?;
    let missing = || ApiError::new(StatusCode::NOT_FOUND, "not_found");
    let item = sess.find(&id).ok_or_else(missing)?;
    let vtt = if let Some(s) = item.subs.into_iter().find(|s| s.id == sub) {
        let sess = sess.clone();
        tokio::task::spawn_blocking(move || object::read_all(sess.key(), &s.id, &sess.vault.object_path(&s.id)).map(|b| subs::to_vtt(&s.name, &b)))
            .await
            .map_err(ApiError::internal)?
            .map_err(ApiError::internal)?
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

// ------------------------------------------------------------------ editing

fn bad(e: anyhow::Error) -> ApiError {
    let msg = format!("{e:#}");
    if msg.contains("not found") {
        ApiError(StatusCode::NOT_FOUND, "not_found", msg)
    } else {
        ApiError(StatusCode::BAD_REQUEST, "bad_request", msg)
    }
}

fn ok_json(st: &Shared) -> Response {
    st.bump_index();
    no_store(Json(json!({ "ok": true })).into_response())
}

fn tags(list: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in list.iter().filter_map(|t| normalize_tag(t)) {
        if !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

#[derive(Deserialize)]
struct NameReq {
    name: String,
}

async fn album_create(State(web): State<Arc<Web>>, headers: HeaderMap, Json(req): Json<NameReq>) -> ApiResult<Response> {
    web.owner(&headers)?;
    let sess = web.session(&headers)?;
    let id = sess.create_album(&req.name).map_err(bad)?;
    web.st.bump_index();
    Ok(no_store(Json(json!({ "id": id })).into_response()))
}

#[derive(Deserialize)]
struct AlbumPatch {
    name: Option<String>,
    tags: Option<Vec<String>>,
    cover: Option<String>,
}

async fn album_patch(State(web): State<Arc<Web>>, headers: HeaderMap, Path(id): Path<String>, Json(req): Json<AlbumPatch>) -> ApiResult<Response> {
    web.owner(&headers)?;
    let sess = web.session(&headers)?;
    if sess.index.lock().unwrap().album(&id).is_none() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "not_found"));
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

async fn album_delete(State(web): State<Arc<Web>>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Response> {
    web.owner(&headers)?;
    let sess = web.session(&headers)?;
    if sess.index.lock().unwrap().album(&id).is_none() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "not_found"));
    }
    sess.delete_album(&id).map_err(bad)?;
    Ok(ok_json(&web.st))
}

#[derive(Deserialize)]
struct MoveReq {
    ids: Vec<String>,
    album: Option<String>,
}

async fn items_move(State(web): State<Arc<Web>>, headers: HeaderMap, Json(req): Json<MoveReq>) -> ApiResult<Response> {
    web.owner(&headers)?;
    let sess = web.session(&headers)?;
    sess.move_items(&req.ids, req.album.as_deref()).map_err(bad)?;
    Ok(ok_json(&web.st))
}

#[derive(Deserialize)]
struct TagsReq {
    ids: Vec<String>,
    #[serde(default)]
    add: Vec<String>,
    #[serde(default)]
    remove: Vec<String>,
}

async fn items_tags(State(web): State<Arc<Web>>, headers: HeaderMap, Json(req): Json<TagsReq>) -> ApiResult<Response> {
    web.owner(&headers)?;
    let sess = web.session(&headers)?;
    // Own tags only apply to Unsorted media.
    let ids: Vec<String> = {
        let idx = sess.index.lock().unwrap();
        req.ids.iter().filter(|id| idx.items.iter().any(|i| &i.id == *id && i.album.is_none())).cloned().collect()
    };
    sess.tag_items(&ids, &tags(&req.add), &tags(&req.remove)).map_err(bad)?;
    Ok(ok_json(&web.st))
}

#[derive(Deserialize)]
struct IdsReq {
    ids: Vec<String>,
}

async fn items_delete(State(web): State<Arc<Web>>, headers: HeaderMap, Json(req): Json<IdsReq>) -> ApiResult<Response> {
    web.owner(&headers)?;
    let sess = web.session(&headers)?;
    let st = web.st.clone();
    tokio::task::spawn_blocking(move || sess.delete_items(&req.ids)).await.map_err(ApiError::internal)?.map_err(bad)?;
    Ok(ok_json(&st))
}

#[derive(Deserialize)]
struct PositionReq {
    id: String,
    pos: f64,
    dur: f64,
}

async fn items_position(State(web): State<Arc<Web>>, headers: HeaderMap, Json(req): Json<PositionReq>) -> ApiResult<Response> {
    web.owner(&headers)?;
    let sess = web.session(&headers)?;
    sess.set_position(&req.id, req.pos, req.dur).map_err(bad)?;
    Ok(ok_json(&web.st))
}

// ------------------------------------------------------------------ upload

#[derive(Deserialize)]
struct UploadReq {
    name: String,
    size: u64,
    #[serde(default)]
    modified: u64,
    album: Option<String>,
}

async fn upload_create(State(web): State<Arc<Web>>, headers: HeaderMap, Json(req): Json<UploadReq>) -> ApiResult<Response> {
    let sess = web.upload_session(&headers)?;
    let album = req.album.filter(|a| sess.index.lock().unwrap().album(a).is_some());
    match web.uploads.create(&sess, &req.name, req.size, req.modified, album) {
        Ok(id) => Ok(no_store(Json(json!({ "id": id, "chunk_size": upload::CHUNK })).into_response())),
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
    web.uploads.get(id, sess).ok_or(ApiError::new(StatusCode::NOT_FOUND, "not_found"))
}

async fn upload_chunk(State(web): State<Arc<Web>>, headers: HeaderMap, Path((id, index)): Path<(String, u64)>, body: Bytes) -> ApiResult<Response> {
    let sess = web.upload_session(&headers)?;
    let up = find_upload(&web, &sess, &id)?;
    let (received, chunks) = tokio::task::spawn_blocking(move || upload::put_chunk(&up, index, &body))
        .await
        .map_err(ApiError::internal)?
        .map_err(|e| ApiError(StatusCode::BAD_REQUEST, "bad_request", format!("{e:#}").trim_start_matches("bad_request: ").to_string()))?;
    Ok(no_store(Json(json!({ "received": received, "chunks": chunks })).into_response()))
}

async fn upload_finish(State(web): State<Arc<Web>>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Response> {
    let sess = web.upload_session(&headers)?;
    let up = find_upload(&web, &sess, &id)?;
    upload::finish(web.st.clone(), up).map_err(|e| ApiError(StatusCode::BAD_REQUEST, "incomplete", format!("{e:#}")))?;
    Ok(no_store((StatusCode::ACCEPTED, Json(json!({ "ok": true }))).into_response()))
}

async fn upload_status(State(web): State<Arc<Web>>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Response> {
    let sess = web.session(&headers)?;
    let up = find_upload(&web, &sess, &id)?;
    let u = up.lock().unwrap();
    let body = json!({
        "state": u.state.as_str(), "received": u.received, "chunks": u.chunks, "progress": u.progress,
        "imported": u.imported, "duplicates": u.duplicates, "errors": u.errors, "message": u.message,
    });
    Ok(no_store(Json(body).into_response()))
}

async fn upload_cancel(State(web): State<Arc<Web>>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Response> {
    let sess = web.session(&headers)?;
    if !web.uploads.cancel(&id, &sess) {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "not_found"));
    }
    Ok(no_store(Json(json!({ "ok": true })).into_response()))
}

// ------------------------------------------------------------------ web app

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Item;
    use axum::http::Request;
    use tower::ServiceExt;

    async fn call(app: &Router, method: &str, uri: &str, cookies: &str, body: Option<Value>, range: Option<&str>) -> (StatusCode, HeaderMap, Bytes) {
        let mut b = Request::builder().method(method).uri(uri);
        if !cookies.is_empty() {
            b = b.header(header::COOKIE, cookies);
        }
        if let Some(r) = range {
            b = b.header(header::RANGE, r);
        }
        let req = match body {
            Some(v) => b.header(header::CONTENT_TYPE, "application/json").body(Body::from(v.to_string())).unwrap(),
            None => b.body(Body::empty()).unwrap(),
        };
        let res = app.clone().oneshot(req).await.unwrap();
        let (parts, body) = res.into_parts();
        (parts.status, parts.headers, axum::body::to_bytes(body, usize::MAX).await.unwrap())
    }

    fn cookie_from(h: &HeaderMap) -> String {
        h.get(header::SET_COOKIE).unwrap().to_str().unwrap().split(";").next().unwrap().to_string()
    }

    fn err_of(b: &Bytes) -> Value {
        serde_json::from_slice::<Value>(b).unwrap()["error"].clone()
    }

    /// Library + private vault inside it.
    fn setup(tag: &str) -> (std::path::PathBuf, Arc<Shared>, Router) {
        let dir = std::env::temp_dir().join(format!("dpv-{tag}-{}", crypto::random_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let st = Arc::new(Shared::for_test(&dir));
        crate::library::setup(&st, &dir.join("lib"), false).unwrap();
        st.library().set_password("public-pass").unwrap();
        st.vault().create("private-pass").unwrap();
        let app = router(st.clone());
        (dir, st, app)
    }

    /// A video in a session: the bytes as an object, and an index entry that knows its size and length.
    fn add_sample(sess: &Session, path: &std::path::Path, secs: f32) -> String {
        let data = std::fs::read(path).unwrap();
        let id = crypto::random_id();
        object::encrypt_to(sess.key(), &id, data.as_slice(), data.len() as u64, &sess.vault.object_path(&id)).unwrap();
        sess.index.lock().unwrap().items.push(Item {
            id: id.clone(), name: "clip.mp4".into(), folder: String::new(), album: None, tags: Vec::new(),
            kind: Kind::Video, mime: "video/mp4".into(), size: data.len() as u64, added: 1, modified: 1, sha256: id.clone(),
            thumb: None, subs: Vec::new(), resume: None,
            media: Some(crate::index::MediaInfo { w: 640, h: 360, dur: secs, fps: 25.0, vcodec: "mpeg4".into(), ..Default::default() }),
        });
        id
    }

    fn is_ts(b: &[u8]) -> bool {
        !b.is_empty() && b.len() % 188 == 0 && b[0] == 0x47
    }

    /// Phone quality end to end with the real libmpv: playlist, a segment from the middle (a seek), one from the
    /// start, and the same for the private vault. Skipped without libmpv.
    #[tokio::test]
    async fn hls_converts_on_demand_and_seeks() {
        let (dir, st, app) = setup("hls");
        let video = dir.join("sample.mp4");
        if !crate::player::tests::sample_mp4(&video, 20) {
            eprintln!("libmpv not found, skipping");
            return;
        }
        let friend = login_cookies(&app).await;
        let public = st.public().unwrap();
        let id = add_sample(&public, &video, 20.0);

        let (s, h, b) = call(&app, "GET", &format!("/api/hls/{id}/480/index.m3u8"), &friend, None, None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(h.get(header::CONTENT_TYPE).unwrap(), "application/vnd.apple.mpegurl");
        let list = String::from_utf8(b.to_vec()).unwrap();
        assert_eq!(list.matches(".ts").count(), 4, "{list}");
        // Not a size we offer, not a video we know.
        assert_eq!(call(&app, "GET", &format!("/api/hls/{id}/999/index.m3u8"), &friend, None, None).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&app, "GET", &format!("/api/hls/{id}/480/9.ts"), &friend, None, None).await.0, StatusCode::NOT_FOUND);

        // Straight to the third segment, as after a seek: only it and what follows get made.
        let (s, h, b) = call(&app, "GET", &format!("/api/hls/{id}/480/2.ts"), &friend, None, None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(h.get(header::CONTENT_TYPE).unwrap(), "video/mp2t");
        assert!(is_ts(&b), "{} bytes", b.len());
        assert!(!st.transcoder.has(&public, &id, 480, 0), "nothing before the seek point");
        // Then back to the start: a new job from there.
        let (s, _, b) = call(&app, "GET", &format!("/api/hls/{id}/480/0.ts"), &friend, None, None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(is_ts(&b));
        // The last one is shorter but whole.
        let (s, _, b) = call(&app, "GET", &format!("/api/hls/{id}/480/3.ts"), &friend, None, None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(is_ts(&b));
        // Asked again: served from the cache, same bytes.
        let (_, _, again) = call(&app, "GET", &format!("/api/hls/{id}/480/3.ts"), &friend, None, None).await;
        assert_eq!(again, b);
        // Once the jobs have stopped, the encoder's plain output folders are gone.
        st.transcoder.cancel_all();
        let tmp = st.transcoder.dir().join("tmp");
        for _ in 0..100 {
            if std::fs::read_dir(&tmp).map(|mut d| d.next().is_none()).unwrap_or(true) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(std::fs::read_dir(&tmp).map(|mut d| d.next().is_none()).unwrap_or(true), "no plain leftovers");

        // Private: the same, only the vault's holder gets it, and what is kept is encrypted.
        let me = login_cookies(&app).await;
        unlock(&app, &me).await;
        let private = st.private().unwrap();
        let pid = add_sample(&private, &video, 20.0);
        assert_eq!(call(&app, "GET", &format!("/api/p/hls/{pid}/480/index.m3u8"), &friend, None, None).await.0, StatusCode::UNAUTHORIZED);
        let (s, _, b) = call(&app, "GET", &format!("/api/p/hls/{pid}/480/1.ts"), &me, None, None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(is_ts(&b));
        let stored = std::fs::read(st.transcoder.dir().join("priv").join(&pid).join("480").join("1.seg")).unwrap();
        assert!(!stored.windows(188).any(|w| w == &b[..188]), "private segments are encrypted at rest");
        st.transcoder.cancel_all();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// By hand, with your own video: `DPV_REAL=<file> DPV_REAL_DUR=<secs> DPV_OUT=<folder> cargo test hls_real_video -- --ignored --nocapture`.
    /// Probes it like the app does, then fetches the first two segments at 720 and saves them for ffprobe.
    #[tokio::test]
    #[ignore]
    async fn hls_real_video() {
        let (dir, st, app) = setup("hls-real");
        let file = std::path::PathBuf::from(std::env::var("DPV_REAL").unwrap());
        let out = std::path::PathBuf::from(std::env::var("DPV_OUT").unwrap());
        let friend = login_cookies(&app).await;
        let public = st.public().unwrap();
        let id = add_sample(&public, &file, 0.0);
        let mut prober = crate::player::Prober::new(st.clone()).unwrap();
        let info = match prober.probe(&public, &id) {
            crate::player::Probed::Found(i) => i,
            other => panic!("probe: {other:?}"),
        };
        println!("PROBED {info:?} label={:?}", info.label());
        public.index.lock().unwrap().items.last_mut().unwrap().media = Some(info);
        for n in [0u32, 1] {
            let t = std::time::Instant::now();
            let (s, _, b) = call(&app, "GET", &format!("/api/hls/{id}/720/{n}.ts"), &friend, None, None).await;
            println!("SEGMENT {n}: {s} {} bytes in {:.1}s", b.len(), t.elapsed().as_secs_f64());
            std::fs::write(out.join(format!("{}_{n}.ts", file.file_stem().unwrap().to_string_lossy())), &b).unwrap();
        }
        st.transcoder.cancel_all();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// By hand, to look at the web app in a browser: serves a library with one video (plain HTTP, password `public-pass`).
    /// `DPV_REAL=<video> DPV_PORT=8765 DPV_SECS=900 cargo test serve_for_browser -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn serve_for_browser() {
        let (dir, st, _) = setup("browser");
        st.config.lock().unwrap().server_https = false;
        let file = std::path::PathBuf::from(std::env::var("DPV_REAL").unwrap());
        let port: u16 = std::env::var("DPV_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(8765);
        let secs: u64 = std::env::var("DPV_SECS").ok().and_then(|p| p.parse().ok()).unwrap_or(900);
        let public = st.public().unwrap();
        let id = add_sample(&public, &file, 0.0);
        let mut prober = crate::player::Prober::new(st.clone()).unwrap();
        match prober.probe(&public, &id) {
            crate::player::Probed::Found(i) => public.index.lock().unwrap().items.last_mut().unwrap().media = Some(i),
            other => panic!("probe: {other:?}"),
        }
        drop(prober);
        let listener = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let app = router(st.clone());
        println!("SERVING http://127.0.0.1:{port}  (password public-pass) for {secs}s");
        let _ = tokio::time::timeout(Duration::from_secs(secs), async { axum_server::from_tcp(listener).unwrap().serve(app.into_make_service()).await }).await;
        st.transcoder.cancel_all();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn plain_http_login() {
        let (dir, st, _) = setup("http");
        st.config.lock().unwrap().server_https = false;
        let app = router(st.clone());
        let login = |proto: Option<&'static str>| {
            let mut b = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json");
            if let Some(p) = proto {
                b = b.header("x-forwarded-proto", p);
            }
            app.clone().oneshot(b.body(Body::from(r#"{"password":"public-pass"}"#)).unwrap())
        };
        // Straight over HTTP: a cookie the browser keeps.
        let h = login(None).await.unwrap().headers().clone();
        assert!(!h[header::SET_COOKIE].to_str().unwrap().contains("Secure"));
        let (s, _, _) = call(&app, "GET", "/api/library", &cookie_from(&h), None, None).await;
        assert_eq!(s, StatusCode::OK);
        // Through a tunnel with HTTPS.
        let h = login(Some("https")).await.unwrap().headers().clone();
        assert!(h[header::SET_COOKIE].to_str().unwrap().contains("; Secure;"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn ca_download_only_when_install_as_app_is_on() {
        let (dir, st, app) = setup("ca");
        assert!(!st.config.lock().unwrap().server_pwa, "off by default");
        let (s, _, _) = call(&app, "GET", "/ca.crt", "", None, None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        // The web app's own files stay reachable without logging in (the service worker needs them).
        for path in ["/sw.js", "/manifest.webmanifest", "/icon-192.png"] {
            let (s, h, _) = call(&app, "GET", path, "", None, None).await;
            assert_eq!(s, StatusCode::OK, "{path}");
            assert_eq!(h[header::CACHE_CONTROL], "no-store", "{path} must not be cached by the browser's HTTP cache");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn plain_http_is_redirected_to_https_without_a_port_on_443() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for (port, location) in [(443u16, "https://dp-win.local/library?x=1"), (8443, "https://dp-win.local:8443/library?x=1")] {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = l.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (s, _) = l.accept().await.unwrap();
                redirect(s, port).await.unwrap();
            });
            let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
            c.write_all(b"GET /library?x=1 HTTP/1.1\r\nHost: dp-win.local\r\n\r\n").await.unwrap();
            let mut res = String::new();
            c.read_to_string(&mut res).await.unwrap();
            assert!(res.starts_with("HTTP/1.1 301"), "{res}");
            assert!(res.contains(&format!("Location: {location}\r\n")), "{res}");
            server.await.unwrap();
        }
    }

    #[test]
    fn address_change_detection() {
        assert!(!ip_changed(Some("10.0.0.2"), Some("10.0.0.2")));
        assert!(ip_changed(Some("10.0.0.2"), Some("10.0.0.9")));
        assert!(ip_changed(None, Some("10.0.0.9")), "the certificate was made without an address");
        assert!(!ip_changed(Some("10.0.0.2"), None), "offline for a moment is not a new address");
        assert!(!ip_changed(None, None));
    }

    #[test]
    fn tailscale_range() {
        let is = |s: &str| is_tailscale(&s.parse().unwrap());
        assert!(is("100.64.0.1") && is("100.127.255.254"));
        assert!(!is("100.63.0.1") && !is("100.128.0.1") && !is("192.168.1.10"));
    }

    #[test]
    fn listens_where_asked() {
        use std::net::TcpStream;
        let reach = |l: &TcpListener, ip: std::net::IpAddr| TcpStream::connect((ip, l.local_addr().unwrap().port())).is_ok();
        let l = listen(Bind::Localhost, 0).unwrap();
        assert!(l.local_addr().unwrap().ip().is_loopback() && reach(&l, Ipv4Addr::LOCALHOST.into()));
        assert!(listen(Bind::Ipv4, 0).unwrap().local_addr().unwrap().ip().is_unspecified());
        // Machines without IPv6 can't.
        if let Ok(l) = listen(Bind::Ipv6, 0) {
            assert!(reach(&l, Ipv4Addr::LOCALHOST.into()) && reach(&l, Ipv6Addr::LOCALHOST.into()));
        }
    }

    /// Logged in with the library password; returns the cookie header.
    async fn login_cookies(app: &Router) -> String {
        let (s, h, _) = call(app, "POST", "/api/login", "", Some(json!({"password": "public-pass"})), None).await;
        assert_eq!(s, StatusCode::OK);
        cookie_from(&h)
    }

    async fn unlock(app: &Router, c: &str) {
        let (s, _, b) = call(app, "POST", "/api/unlock", c, Some(json!({"password": "private-pass"})), None).await;
        assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    }

    async fn put_raw(app: &Router, uri: &str, cookies: &str, data: &[u8]) -> StatusCode {
        let req = Request::builder().method("PUT").uri(uri).header(header::COOKIE, cookies).body(Body::from(data.to_vec())).unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let s = res.status();
        if s != StatusCode::OK {
            eprintln!("PUT {uri}: {s} {}", String::from_utf8_lossy(&axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap()));
        }
        s
    }

    async fn wait_upload(app: &Router, base: &str, cookies: &str, id: &str) -> Value {
        for _ in 0..200 {
            let (_, _, b) = call(app, "GET", &format!("{base}/uploads/{id}"), cookies, None, None).await;
            let v: Value = serde_json::from_slice(&b).unwrap();
            if v["state"] == "done" || v["state"] == "error" {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("upload did not finish");
    }

    async fn upload(app: &Router, base: &str, cookies: &str, name: &str, data: &[u8], album: Option<&str>) -> Value {
        let (s, _, b) = call(app, "POST", &format!("{base}/uploads"), cookies, Some(json!({"name": name, "size": data.len(), "modified": 7, "album": album})), None).await;
        assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        let v: Value = serde_json::from_slice(&b).unwrap();
        let id = v["id"].as_str().unwrap().to_string();
        let cs = v["chunk_size"].as_u64().unwrap() as usize;
        let chunks: Vec<&[u8]> = data.chunks(cs).collect();
        // Out of order, one sent twice.
        for i in (0..chunks.len()).rev().chain([0]) {
            assert_eq!(put_raw(app, &format!("{base}/uploads/{id}/{i}"), cookies, chunks[i]).await, StatusCode::OK);
        }
        let (s, _, _) = call(app, "POST", &format!("{base}/uploads/{id}/finish"), cookies, None, None).await;
        assert_eq!(s, StatusCode::ACCEPTED);
        wait_upload(app, base, cookies, &id).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn api_edit_and_upload() {
        let (dir, st, app) = setup("web2");
        let c = login_cookies(&app).await;
        unlock(&app, &c).await;
        let sess = st.private().unwrap();
        let p = "/api/p";

        // Albums.
        let (s, _, b) = call(&app, "POST", &format!("{p}/albums"), &c, Some(json!({"name": "Trip"})), None).await;
        assert_eq!(s, StatusCode::OK);
        let album = serde_json::from_slice::<Value>(&b).unwrap()["id"].as_str().unwrap().to_string();
        let (s, _, b) = call(&app, "POST", &format!("{p}/albums"), &c, Some(json!({"name": "trip"})), None).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{}", String::from_utf8_lossy(&b));
        let (s, _, _) = call(&app, "PATCH", &format!("{p}/albums/{album}"), &c, Some(json!({"name": "Bali", "tags": ["#Beach", "beach", " Sun  Set "]})), None).await;
        assert_eq!(s, StatusCode::OK);
        {
            let idx = sess.index.lock().unwrap();
            let a = idx.album(&album).unwrap();
            assert_eq!((a.name.as_str(), a.tags.clone()), ("Bali", vec!["beach".to_string(), "sun set".to_string()]));
        }
        assert!(st.public().unwrap().index.lock().unwrap().albums.is_empty(), "private album stays private");

        // Upload a 2-chunk video into the album (encrypted).
        let video: Vec<u8> = (0..upload::CHUNK as usize + 1234).map(|i| (i * 13 % 251) as u8).collect();
        let r = upload(&app, p, &c, "clip.mp4", &video, Some(&album)).await;
        assert_eq!((r["state"].clone(), r["imported"].clone()), (json!("done"), json!(1)), "{r}");
        let item = sess.index.lock().unwrap().items.iter().find(|i| i.name == "clip.mp4").cloned().unwrap();
        assert_eq!(item.album.as_deref(), Some(album.as_str()));
        assert_eq!(item.modified, 7);
        assert_eq!(object::read_all(sess.key(), &item.id, &sess.vault.object_path(&item.id)).unwrap(), video);
        assert_ne!(std::fs::read(sess.vault.object_path(&item.id)).unwrap()[..64], video[..64], "encrypted on disk");
        // Same content again: duplicate.
        let r = upload(&app, p, &c, "copy.mp4", &video, None).await;
        assert_eq!(r["duplicates"], json!(1));
        // ZIP → its own album.
        let mut zip_bytes = Vec::new();
        {
            use std::io::Write;
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut zip_bytes));
            w.start_file("x/a.jpg", zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(b"not really a jpeg").unwrap();
            w.finish().unwrap();
        }
        let r = upload(&app, p, &c, "Party.zip", &zip_bytes, None).await;
        assert_eq!(r["imported"], json!(1), "{r}");
        {
            let idx = sess.index.lock().unwrap();
            let a = idx.items.iter().find(|i| i.name == "a.jpg").unwrap();
            assert_eq!(idx.album(a.album.as_deref().unwrap()).unwrap().name, "Party");
        }
        assert!(!sess.vault.root.join(".tmp").exists());
        assert_eq!(std::fs::read_dir(sess.vault.root.join(".uploads")).unwrap().count(), 0);
        // Bad type / bad chunk size.
        let (s, _, b) = call(&app, "POST", &format!("{p}/uploads"), &c, Some(json!({"name": "a.exe", "size": 3, "album": null})), None).await;
        assert_eq!((s, err_of(&b)), (StatusCode::BAD_REQUEST, json!("bad_type")));
        let (_, _, b) = call(&app, "POST", &format!("{p}/uploads"), &c, Some(json!({"name": "b.jpg", "size": 10, "album": null})), None).await;
        let uid = serde_json::from_slice::<Value>(&b).unwrap()["id"].as_str().unwrap().to_string();
        assert_eq!(put_raw(&app, &format!("{p}/uploads/{uid}/0"), &c, b"short").await, StatusCode::BAD_REQUEST);
        assert_eq!(call(&app, "POST", &format!("{p}/uploads/{uid}/finish"), &c, None, None).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&app, "DELETE", &format!("{p}/uploads/{uid}"), &c, None, None).await.0, StatusCode::OK);
        assert_eq!(call(&app, "GET", &format!("{p}/uploads/{uid}"), &c, None, None).await.0, StatusCode::NOT_FOUND);

        // Where the video was left: kept encrypted, only the owner gets it.
        let resume = |b: Bytes| serde_json::from_slice::<Value>(&b).unwrap()[0].as_object().unwrap().get("resume").cloned();
        let left = |pos: f64| json!({"id": item.id, "pos": pos, "dur": 3600.0});
        let list = format!("{p}/items?album={album}");
        assert_eq!(resume(call(&app, "GET", &list, &c, None, None).await.2), Some(Value::Null));
        assert_eq!(call(&app, "POST", &format!("{p}/items/position"), &c, Some(left(754.6)), None).await.0, StatusCode::OK);
        assert_eq!(resume(call(&app, "GET", &list, &c, None, None).await.2), Some(json!(754)));
        assert_eq!(call(&app, "POST", &format!("{p}/items/position"), &c, Some(left(3590.0)), None).await.0, StatusCode::OK);
        assert_eq!(resume(call(&app, "GET", &list, &c, None, None).await.2), Some(Value::Null), "watched to the end");
        upload(&app, "/api", &c, "public.mp4", &video[9..], None).await;
        let friend = login_cookies(&app).await;
        assert_eq!(resume(call(&app, "GET", "/api/items?album=all", &friend, None, None).await.2), None);
        assert_eq!(call(&app, "POST", "/api/items/position", &friend, Some(left(100.0)), None).await.0, StatusCode::FORBIDDEN);

        // Cover, move, tags, delete.
        let (s, _, _) = call(&app, "PATCH", &format!("{p}/albums/{album}"), &c, Some(json!({"cover": item.id})), None).await;
        assert_eq!(s, StatusCode::OK);
        let (s, _, _) = call(&app, "POST", &format!("{p}/items/move"), &c, Some(json!({"ids": [item.id], "album": null})), None).await;
        assert_eq!(s, StatusCode::OK);
        let (s, _, _) = call(&app, "POST", &format!("{p}/items/tags"), &c, Some(json!({"ids": [item.id], "add": ["Night"], "remove": []})), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(sess.find(&item.id).unwrap().tags, vec!["night".to_string()]);
        assert_eq!(call(&app, "DELETE", &format!("{p}/albums/{album}"), &c, None, None).await.0, StatusCode::OK);
        assert!(sess.index.lock().unwrap().album(&album).is_none());
        let (s, _, _) = call(&app, "POST", &format!("{p}/items/delete"), &c, Some(json!({"ids": [item.id]})), None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(sess.find(&item.id).is_none());
        assert!(!sess.vault.object_path(&item.id).exists());

        drop(sess);
        st.lock();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn api_public_private() {
        let (dir, st, app) = setup("web");
        let (s, _, b) = call(&app, "GET", "/api/status", "", None, None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(serde_json::from_slice::<Value>(&b).unwrap(), json!({"authed": false, "private": false, "library": true}));
        assert_eq!(call(&app, "GET", "/api/library", "", None, None).await.0, StatusCode::UNAUTHORIZED);

        // Library password only; the master password is not a login.
        let (s, _, b) = call(&app, "POST", "/api/login", "", Some(json!({"password": "private-pass"})), None).await;
        assert_eq!((s, err_of(&b)), (StatusCode::UNAUTHORIZED, json!("bad_password")));
        let friend = login_cookies(&app).await;
        let me = login_cookies(&app).await;
        assert!(st.private().is_none(), "login doesn't unlock the vault");

        // Public library: plain files, streaming with ranges.
        let public = st.public().unwrap();
        let cs = object::CHUNK_SIZE as usize;
        let data: Vec<u8> = (0..cs + 5000).map(|i| (i * 7 % 251) as u8).collect();
        let id = crypto::random_id();
        object::encrypt_to(public.key(), &id, data.as_slice(), data.len() as u64, &public.vault.object_path(&id)).unwrap();
        assert_eq!(std::fs::read(public.vault.object_path(&id)).unwrap(), data, "public media is stored as-is");
        public.index.lock().unwrap().items.push(Item {
            id: id.clone(), name: "clip.mp4".into(), folder: String::new(), album: None, tags: vec!["beach".into()],
            kind: Kind::Video, mime: "video/mp4".into(), size: data.len() as u64, added: 5, modified: 5, sha256: "x".into(), thumb: None, subs: Vec::new(), resume: None, media: None,
        });
        let (s, _, b) = call(&app, "GET", "/api/library", &friend, None, None).await;
        assert_eq!(s, StatusCode::OK);
        let lib: Value = serde_json::from_slice(&b).unwrap();
        assert_eq!((lib["unsorted"]["videos"].clone(), lib["tags"].clone()), (json!(1), json!(["beach"])));
        assert_eq!(lib["tag_counts"], json!({"beach": 1}));
        // An AVI the phone can't take is shown once the laptop knows its length: it plays converted.
        public.index.lock().unwrap().items.last_mut().unwrap().mime = "video/x-msvideo".into();
        let first = |b: &[u8]| serde_json::from_slice::<Value>(b).unwrap()[0].clone();
        let (_, _, b) = call(&app, "GET", "/api/items?album=all", &friend, None, None).await;
        assert_eq!((first(&b)["playable"].clone(), first(&b)["direct"].clone()), (json!(false), json!(false)));
        public.index.lock().unwrap().items.last_mut().unwrap().media = Some(crate::index::MediaInfo { w: 640, h: 360, dur: 5.0, ..Default::default() });
        let (_, _, b) = call(&app, "GET", "/api/items?album=all", &friend, None, None).await;
        assert_eq!((first(&b)["playable"].clone(), first(&b)["direct"].clone()), (json!(true), json!(false)));
        public.index.lock().unwrap().items.last_mut().unwrap().mime = "video/mp4".into();
        public.index.lock().unwrap().items.last_mut().unwrap().media = None;
        // Size and codecs are sent once known, and left out before.
        let (_, _, b) = call(&app, "GET", "/api/items?album=all", &friend, None, None).await;
        assert!(serde_json::from_slice::<Value>(&b).unwrap()[0].get("media").is_none());
        public.index.lock().unwrap().items.last_mut().unwrap().media =
            Some(crate::index::MediaInfo { w: 3840, h: 2160, dur: 61.5, vcodec: "hevc".into(), acodec: "aac".into(), ..Default::default() });
        let (_, _, b) = call(&app, "GET", "/api/items?album=all", &friend, None, None).await;
        assert_eq!(
            serde_json::from_slice::<Value>(&b).unwrap()[0]["media"],
            json!({"w": 3840, "h": 2160, "dur": 61.5, "vcodec": "hevc", "acodec": "aac", "label": "4K"})
        );
        let uri = format!("/api/media/{id}");
        let (s, _, b) = call(&app, "GET", &uri, &friend, None, None).await;
        assert_eq!((s, b.as_ref()), (StatusCode::OK, data.as_slice()));
        let r = format!("bytes={}-{}", cs - 10, cs + 9);
        let (s, h, b) = call(&app, "GET", &uri, &friend, None, Some(&r)).await;
        assert_eq!(s, StatusCode::PARTIAL_CONTENT);
        assert_eq!(b.as_ref(), &data[cs - 10..cs + 10]);
        assert_eq!(h.get(header::CONTENT_RANGE).unwrap().to_str().unwrap(), format!("bytes {}-{}/{}", cs - 10, cs + 9, data.len()));
        assert_eq!(call(&app, "GET", &uri, &friend, None, Some("bytes=999999999-")).await.0, StatusCode::RANGE_NOT_SATISFIABLE);

        // Friends: read only.
        let (s, _, b) = call(&app, "POST", "/api/albums", &friend, Some(json!({"name": "Nope"})), None).await;
        assert_eq!((s, err_of(&b)), (StatusCode::FORBIDDEN, json!("read_only")));
        let (s, _, _) = call(&app, "POST", "/api/items/delete", &friend, Some(json!({"ids": [id]})), None).await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        let pic = b"some picture bytes".to_vec();
        let new_upload = json!({"name": "pic.jpg", "size": pic.len(), "modified": 7, "album": null});
        let (s, _, b) = call(&app, "POST", "/api/uploads", &friend, Some(new_upload.clone()), None).await;
        assert_eq!((s, err_of(&b)), (StatusCode::FORBIDDEN, json!("read_only")));
        let (s, _, b) = call(&app, "GET", "/api/p/library", &friend, None, None).await;
        assert_eq!((s, err_of(&b)), (StatusCode::UNAUTHORIZED, json!("private_locked")));
        // A forged space header doesn't open private.
        let req = Request::builder().uri("/api/library").header(header::COOKIE, &friend).header(SPACE, "private").body(Body::empty()).unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let b = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["unsorted"]["videos"], json!(1), "still the public library");

        // Me: master password → private vault on this device only.
        let (s, _, b) = call(&app, "POST", "/api/unlock", &me, Some(json!({"password": "public-pass"})), None).await;
        assert_eq!((s, err_of(&b)), (StatusCode::UNAUTHORIZED, json!("bad_password")));
        unlock(&app, &me).await;
        let (_, _, b) = call(&app, "GET", "/api/status", &me, None, None).await;
        assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["private"], json!(true));
        let (_, _, b) = call(&app, "GET", "/api/status", &friend, None, None).await;
        assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["private"], json!(false));
        assert_eq!(call(&app, "GET", "/api/p/library", &me, None, None).await.0, StatusCode::OK);
        assert_eq!(call(&app, "GET", "/api/p/library", &friend, None, None).await.0, StatusCode::UNAUTHORIZED);
        let (_, _, b) = call(&app, "GET", "/api/p/library", &me, None, None).await;
        assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["unsorted"]["videos"], json!(0), "separate vault");
        // Watching keeps the vault open, but only from a device that unlocked it.
        let idle = || st.last_activity.store(1, std::sync::atomic::Ordering::Relaxed);
        idle();
        for (who, uri) in [(&me, "/api/status"), (&friend, "/api/status?active=1")] {
            call(&app, "GET", uri, who, None, None).await;
            assert!(st.idle_secs() > 60, "{uri}");
        }
        call(&app, "GET", "/api/status?active=1", &me, None, None).await;
        assert!(st.idle_secs() < 60);
        // Owner can upload to and edit the public library; an upload id is no use to others.
        let r = upload(&app, "/api", &me, "pic.jpg", &pic, None).await;
        assert_eq!(r["imported"], json!(1), "{r}");
        let up = public.index.lock().unwrap().items.iter().find(|i| i.name == "pic.jpg").cloned().unwrap();
        assert_eq!(std::fs::read(public.vault.object_path(&up.id)).unwrap(), pic);
        let (_, _, b) = call(&app, "POST", "/api/uploads", &me, Some(new_upload), None).await;
        let uid = serde_json::from_slice::<Value>(&b).unwrap()["id"].as_str().unwrap().to_string();
        let (chunk, finish) = (format!("/api/uploads/{uid}/0"), format!("/api/uploads/{uid}/finish"));
        assert_eq!(put_raw(&app, &chunk, &friend, &pic).await, StatusCode::FORBIDDEN);
        assert_eq!(call(&app, "POST", &finish, &friend, None, None).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call(&app, "POST", "/api/albums", &me, Some(json!({"name": "Movies"})), None).await.0, StatusCode::OK);
        assert_eq!(call(&app, "POST", "/api/items/tags", &me, Some(json!({"ids": [up.id], "add": ["Fun"], "remove": []})), None).await.0, StatusCode::OK);
        assert_eq!(public.find(&up.id).unwrap().tags, vec!["fun".to_string()]);

        // Leave private on this device.
        assert_eq!(call(&app, "POST", "/api/lock", &me, None, None).await.0, StatusCode::OK);
        assert_eq!(call(&app, "GET", "/api/p/library", &me, None, None).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(call(&app, "GET", "/api/library", &me, None, None).await.0, StatusCode::OK);
        assert_eq!(put_raw(&app, &chunk, &me, &pic).await, StatusCode::FORBIDDEN, "locked: a started upload stops too");
        // Locking the vault on the laptop ends private everywhere.
        unlock(&app, &me).await;
        st.lock();
        assert_eq!(call(&app, "GET", "/api/p/library", &me, None, None).await.0, StatusCode::UNAUTHORIZED);

        // Web app.
        let (s, h, _) = call(&app, "GET", "/some/route", "", None, None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(h.get(header::CONTENT_TYPE).unwrap().to_str().unwrap().starts_with("text/html"));

        // New library password logs everyone out.
        revoke_all(&st);
        assert_eq!(call(&app, "GET", "/api/library", &friend, None, None).await.0, StatusCode::UNAUTHORIZED);
        for _ in 0..3 {
            call(&app, "POST", "/api/login", "", Some(json!({"password": "nope"})), None).await;
        }
        assert_eq!(call(&app, "POST", "/api/login", "", Some(json!({"password": "nope"})), None).await.0, StatusCode::TOO_MANY_REQUESTS);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[tokio::test]
    async fn mkv_subtitles() {
        let (dir, st, app) = setup("websubs");
        let me = login_cookies(&app).await;
        unlock(&app, &me).await;
        let mkv = include_bytes!("testdata/subs.mkv");
        for (base, sess) in [("/api", st.public().unwrap()), ("/api/p", st.private().unwrap())] {
            assert_eq!(upload(&app, base, &me, "Film.mkv", mkv, None).await["imported"], json!(1));
            let item = sess.index.lock().unwrap().items[0].clone();
            assert!(playable(&item.mime));
            let file = sess.add_sub(&item.id, "Film.en.srt", b"1\n00:00:01,000 --> 00:00:02,000\nHi\n").unwrap().unwrap();
            let uri = format!("{base}/subs/{}", item.id);
            let (s, _, b) = call(&app, "GET", &uri, &me, None, None).await;
            assert_eq!(s, StatusCode::OK);
            let v: Value = serde_json::from_slice(&b).unwrap();
            let labels: Vec<_> = v["subs"].as_array().unwrap().iter().map(|s| s["label"].as_str().unwrap()).collect();
            assert_eq!(labels, ["English", "Indonesian", "English (Signs)"]);
            assert_eq!((&v["silent"], &v["subs"][0]["id"]), (&json!("AC-3"), &json!(file.id)));
            for (i, want) in ["00:00:01.000 --> 00:00:02.000\nHi", "00:00:00.500 --> 00:00:01.500\nHalo <i>dunia</i>", "00:00:00.500 --> 00:00:01.500\nHello, you\nthere"].iter().enumerate() {
                let (s, h, b) = call(&app, "GET", &format!("{uri}/{}", v["subs"][i]["id"].as_str().unwrap()), &me, None, None).await;
                assert_eq!((s, h[header::CONTENT_TYPE].to_str().unwrap()), (StatusCode::OK, "text/vtt; charset=utf-8"));
                assert_eq!(std::str::from_utf8(&b).unwrap(), format!("WEBVTT\n\n{want}\n\n"));
            }
            assert_eq!(call(&app, "GET", &format!("{uri}/t99"), &me, None, None).await.0, StatusCode::NOT_FOUND);
            assert_eq!(call(&app, "GET", &uri, "", None, None).await.0, StatusCode::UNAUTHORIZED);
        }
        // Private subtitles need private.
        let id = st.private().unwrap().index.lock().unwrap().items[0].id.clone();
        let friend = login_cookies(&app).await;
        assert_eq!(call(&app, "GET", &format!("/api/p/subs/{id}/t3"), &friend, None, None).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(call(&app, "GET", &format!("/api/subs/{id}/t3"), &friend, None, None).await.0, StatusCode::NOT_FOUND);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-", 100), Some((0, 99)));
        assert_eq!(parse_range("bytes=10-19", 100), Some((10, 19)));
        assert_eq!(parse_range("bytes=90-500", 100), Some((90, 99)));
        assert_eq!(parse_range("bytes=-10", 100), Some((90, 99)));
        assert_eq!(parse_range("bytes=100-", 100), None);
        assert_eq!(parse_range("bytes=5-2", 100), None);
        assert_eq!(parse_range("items=0-1", 100), None);
    }
}
