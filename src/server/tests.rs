use std::net::{Ipv4Addr, Ipv6Addr, TcpListener};
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use tower::ServiceExt;

use super::lifecycle::{ip_changed, is_tailscale, listen, redirect};
use super::library::playable;
use super::media::parse_range;
use super::{revoke_all, router, SPACE};
use crate::config::Bind;
use crate::index::{Item, Kind};
use crate::shared::{Session, Shared};
use crate::upload;
use crate::{crypto, object};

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
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap(), json!({"authed": false, "private": false, "library": true, "skip": 10}));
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
    let mkv = include_bytes!("../testdata/subs.mkv");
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
