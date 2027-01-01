//! Starting and stopping the server: listening, TLS, the http→https redirect, the address watcher and the
//! addresses a phone can use.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Result};

use super::{router, CA_DISPOSITION, CA_MIME};
use crate::ca;
use crate::config::{Bind, Config};
use crate::shared::Shared;
use crate::upload;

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
fn local_ip() -> Option<String> {
    source_ip("10.254.254.254:1").map(|ip| ip.to_string())
}

/// This computer's Tailscale IP: the one used to reach Tailscale's own 100.100.100.100, if it is in their range.
/// Some providers use that range too, but then it is the default interface's.
fn tailscale_ip() -> Option<String> {
    let ip = source_ip("100.100.100.100:1").filter(is_tailscale)?.to_string();
    (Some(&ip) != local_ip().as_ref()).then_some(ip)
}

/// 100.64.0.0/10
pub(super) fn is_tailscale(ip: &Ipv4Addr) -> bool {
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

pub(super) fn listen(bind: Bind, port: u16) -> Result<TcpListener> {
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
        #[cfg(target_os = "linux")]
        std::io::ErrorKind::PermissionDenied if port < 1024 => anyhow!(
            "Linux keeps ports below 1024 for root. To allow them, run once in a terminal:\n\
             echo net.ipv4.ip_unprivileged_port_start=80 | sudo tee /etc/sysctl.d/50-dpersonal.conf && sudo sysctl --system"
        ),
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
pub(super) fn ip_changed(at_start: Option<&str>, now: Option<&str>) -> bool {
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

pub(super) async fn redirect(mut stream: tokio::net::TcpStream, port: u16) -> std::io::Result<()> {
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

/// Linux keeps low ports for root: `port` can't be used until the limit is lowered.
pub fn port_needs_permission(port: u16) -> bool {
    let limit = if cfg!(target_os = "linux") { std::fs::read_to_string("/proc/sys/net/ipv4/ip_unprivileged_port_start").ok() } else { None };
    limit.and_then(|s| s.trim().parse::<u16>().ok()).is_some_and(|first| port < first)
}

/// Lower that limit to 80 (80 sends `http://` to `https://`), now and after reboots. The desktop asks for the
/// password; this waits for the answer, so call it off the UI thread.
pub fn allow_low_ports() -> Result<()> {
    const SCRIPT: &str = "echo net.ipv4.ip_unprivileged_port_start=80 > /etc/sysctl.d/50-dpersonal.conf && sysctl -p /etc/sysctl.d/50-dpersonal.conf";
    let out = std::process::Command::new("pkexec").args(["/bin/sh", "-c", SCRIPT]).output();
    match out {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) if o.status.code() == Some(126) => Err(anyhow!("The password dialog was closed.")),
        Ok(o) => Err(anyhow!("{}", String::from_utf8_lossy(&o.stderr).trim().to_string())),
        Err(e) => Err(anyhow!("can't ask for permission (pkexec): {e}")),
    }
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
