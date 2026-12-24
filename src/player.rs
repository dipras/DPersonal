//! Video player on libmpv, loaded at runtime (libmpv-2.dll / libmpv.so.2).
//!
//! - Windows: mpv renders into a child HWND inside the app window (`wid`).
//!   Linux: into a texture drawn by egui (see `gl_video`).
//! - Media is read through a custom `vault://<id>` stream: chunks are decrypted in memory
//!   on demand. No plaintext on disk, no network port.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

#[cfg(windows)]
use anyhow::anyhow;
use anyhow::{bail, Context, Result};
use libloading::Library;

use crate::index::MediaInfo;
use crate::object::ObjectReader;
use crate::shared::{Session, Shared};

// ---------------------------------------------------------------- libmpv FFI

const MPV_EVENT_SHUTDOWN: c_int = 1;
const MPV_EVENT_END_FILE: c_int = 7;
const MPV_EVENT_FILE_LOADED: c_int = 8;
const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;
const MPV_EVENT_CLIENT_MESSAGE: c_int = 16;
const MPV_END_FILE_REASON_ERROR: c_int = 4;
const MPV_ERROR_LOADING_FAILED: c_int = -13;
const MPV_ERROR_UNSUPPORTED: i64 = -18;
const MPV_ERROR_GENERIC: i64 = -20;
const MPV_FORMAT_STRING: c_int = 1;
const MPV_FORMAT_INT64: c_int = 4;
const MPV_FORMAT_NODE_MAP: c_int = 8;
const MPV_FORMAT_BYTE_ARRAY: c_int = 9;

#[repr(C)]
struct MpvEvent {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEventClientMessage {
    num_args: c_int,
    args: *const *const c_char,
}

#[repr(C)]
struct MpvEventEndFile {
    reason: c_int,
    error: c_int,
}

type ReadFn = unsafe extern "C" fn(*mut c_void, *mut c_char, u64) -> i64;
type SeekFn = unsafe extern "C" fn(*mut c_void, i64) -> i64;
type SizeFn = unsafe extern "C" fn(*mut c_void) -> i64;
type CloseFn = unsafe extern "C" fn(*mut c_void);
type CancelFn = unsafe extern "C" fn(*mut c_void);
type OpenFn = unsafe extern "C" fn(*mut c_void, *mut c_char, *mut StreamCbInfo) -> c_int;

#[repr(C)]
struct StreamCbInfo {
    cookie: *mut c_void,
    read_fn: Option<ReadFn>,
    seek_fn: Option<SeekFn>,
    size_fn: Option<SizeFn>,
    close_fn: Option<CloseFn>,
    cancel_fn: Option<CancelFn>,
}

#[repr(C)]
#[derive(Clone, Copy)]
union NodeU {
    string: *mut c_char,
    flag: c_int,
    int64: i64,
    double: f64,
    list: *mut NodeList,
    ba: *mut ByteArray,
}

#[repr(C)]
struct Node {
    u: NodeU,
    format: c_int,
}

#[repr(C)]
struct NodeList {
    num: c_int,
    values: *mut Node,
    keys: *mut *mut c_char,
}

#[repr(C)]
struct ByteArray {
    data: *mut c_void,
    size: usize,
}

struct Api {
    _lib: Library,
    create: unsafe extern "C" fn() -> *mut c_void,
    initialize: unsafe extern "C" fn(*mut c_void) -> c_int,
    set_option_string: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
    command: unsafe extern "C" fn(*mut c_void, *mut *const c_char) -> c_int,
    command_ret: unsafe extern "C" fn(*mut c_void, *mut *const c_char, *mut Node) -> c_int,
    free_node_contents: unsafe extern "C" fn(*mut Node),
    get_property_string: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_char,
    free: unsafe extern "C" fn(*mut c_void),
    wait_event: unsafe extern "C" fn(*mut c_void, f64) -> *mut MpvEvent,
    terminate_destroy: unsafe extern "C" fn(*mut c_void),
    stream_cb_add_ro: unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void, OpenFn) -> c_int,
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    #[cfg(not(windows))]
    render: crate::gl_video::RenderApi,
}

unsafe fn sym<T: Copy>(lib: &Library, name: &str) -> Result<T> {
    let s: libloading::Symbol<T> = lib.get(name.as_bytes()).with_context(|| format!("{name} missing from libmpv"))?;
    Ok(*s)
}

#[cfg(windows)]
fn dll_candidates() -> Vec<PathBuf> {
    let names = ["libmpv-2.dll", "mpv-2.dll", "mpv-1.dll"];
    let mut dirs = Vec::new();
    if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())) {
        dirs.push(d.join("mpv"));
        dirs.push(d.clone());
    }
    if let Ok(d) = std::env::current_dir() {
        dirs.push(d.join("lib"));
        dirs.push(d);
    }
    dirs.iter().flat_map(|d| names.iter().map(move |n| d.join(n))).collect()
}

#[cfg(windows)]
fn load_lib() -> Result<Library> {
    let path = dll_candidates()
        .into_iter()
        .find(|p| p.is_file())
        .ok_or_else(|| anyhow!("libmpv-2.dll not found (put it next to the exe)"))?;
    // SAFETY: loading libmpv.
    unsafe { Library::new(&path) }.with_context(|| format!("can't load {}", path.display()))
}

impl Api {
    fn load() -> Result<Self> {
        #[cfg(windows)]
        let lib = load_lib()?;
        #[cfg(not(windows))]
        let lib = crate::gl_video::load_libmpv()?;
        // SAFETY: signatures follow client.h / stream_cb.h / render.h.
        unsafe {
            Ok(Self {
                create: sym(&lib, "mpv_create")?,
                initialize: sym(&lib, "mpv_initialize")?,
                set_option_string: sym(&lib, "mpv_set_option_string")?,
                command: sym(&lib, "mpv_command")?,
                command_ret: sym(&lib, "mpv_command_ret")?,
                free_node_contents: sym(&lib, "mpv_free_node_contents")?,
                get_property_string: sym(&lib, "mpv_get_property_string")?,
                free: sym(&lib, "mpv_free")?,
                wait_event: sym(&lib, "mpv_wait_event")?,
                terminate_destroy: sym(&lib, "mpv_terminate_destroy")?,
                stream_cb_add_ro: sym(&lib, "mpv_stream_cb_add_ro")?,
                error_string: sym(&lib, "mpv_error_string")?,
                #[cfg(not(windows))]
                render: crate::gl_video::RenderApi {
                    create: sym(&lib, "mpv_render_context_create")?,
                    set_update_callback: sym(&lib, "mpv_render_context_set_update_callback")?,
                    update: sym(&lib, "mpv_render_context_update")?,
                    render: sym(&lib, "mpv_render_context_render")?,
                    free: sym(&lib, "mpv_render_context_free")?,
                },
                _lib: lib,
            })
        }
    }

    fn err(&self, code: c_int) -> String {
        unsafe { CStr::from_ptr((self.error_string)(code)).to_string_lossy().into_owned() }
    }
}

// ---------------------------------------------------------------- handle

struct Inner {
    api: Api,
    handle: *mut c_void,
    /// False once the handle is destroyed. Every mpv call holds this lock.
    alive: Mutex<bool>,
}

// SAFETY: the libmpv client API is thread-safe, except mpv_wait_event (event thread only)
// and mpv_terminate_destroy (guarded by `alive`).
unsafe impl Send for Inner {}
unsafe impl Sync for Inner {}

impl Inner {
    fn command(&self, args: &[&str]) -> Result<()> {
        let alive = self.alive.lock().unwrap();
        if !*alive {
            bail!("player stopped");
        }
        let cs: Vec<CString> = args.iter().map(|a| CString::new(*a).unwrap()).collect();
        let mut ptrs: Vec<*const c_char> = cs.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        let rc = unsafe { (self.api.command)(self.handle, ptrs.as_mut_ptr()) };
        if rc < 0 {
            bail!("mpv {}: {}", args.first().unwrap_or(&""), self.api.err(rc));
        }
        Ok(())
    }

    fn get_string(&self, name: &str) -> Option<String> {
        let alive = self.alive.lock().unwrap();
        if !*alive {
            return None;
        }
        let n = CString::new(name).ok()?;
        unsafe {
            let p = (self.api.get_property_string)(self.handle, n.as_ptr());
            if p.is_null() {
                return None;
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            (self.api.free)(p as *mut c_void);
            Some(s)
        }
    }

    /// Current video frame as RGB (w, h, data). Nothing touches disk.
    fn screenshot_rgb(&self) -> Option<(u32, u32, Vec<u8>)> {
        let alive = self.alive.lock().unwrap();
        if !*alive {
            return None;
        }
        let a = [CString::new("screenshot-raw").unwrap(), CString::new("video").unwrap()];
        let mut ptrs = [a[0].as_ptr(), a[1].as_ptr(), std::ptr::null()];
        unsafe {
            let mut node: Node = std::mem::zeroed();
            if (self.api.command_ret)(self.handle, ptrs.as_mut_ptr(), &mut node) < 0 {
                return None;
            }
            let res = parse_screenshot(&node);
            (self.api.free_node_contents)(&mut node);
            res
        }
    }
}

unsafe fn parse_screenshot(node: &Node) -> Option<(u32, u32, Vec<u8>)> {
    if node.format != MPV_FORMAT_NODE_MAP || node.u.list.is_null() {
        return None;
    }
    let list = &*node.u.list;
    let (mut w, mut h, mut stride) = (0i64, 0i64, 0i64);
    let mut format = String::new();
    let mut data: &[u8] = &[];
    for i in 0..list.num.max(0) as usize {
        let key = CStr::from_ptr(*list.keys.add(i)).to_string_lossy();
        let v = &*list.values.add(i);
        match (key.as_ref(), v.format) {
            ("w", MPV_FORMAT_INT64) => w = v.u.int64,
            ("h", MPV_FORMAT_INT64) => h = v.u.int64,
            ("stride", MPV_FORMAT_INT64) => stride = v.u.int64,
            ("format", MPV_FORMAT_STRING) => format = CStr::from_ptr(v.u.string).to_string_lossy().into_owned(),
            ("data", MPV_FORMAT_BYTE_ARRAY) if !v.u.ba.is_null() => {
                let ba = &*v.u.ba;
                data = std::slice::from_raw_parts(ba.data as *const u8, ba.size);
            }
            _ => {}
        }
    }
    if w <= 0 || h <= 0 || stride < w * 4 || format != "bgr0" || (data.len() as i64) < stride * h {
        return None;
    }
    let (w, h, stride) = (w as usize, h as usize, stride as usize);
    let mut rgb = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        let row = &data[y * stride..y * stride + w * 4];
        for px in row.chunks_exact(4) {
            rgb.extend_from_slice(&[px[2], px[1], px[0]]);
        }
    }
    Some((w as u32, h as u32, rgb))
}

/// Handle usable from other threads (e.g. grabbing a thumbnail).
#[derive(Clone)]
pub struct PlayerHandle(Arc<Inner>);

impl PlayerHandle {
    pub fn screenshot_rgb(&self) -> Option<(u32, u32, Vec<u8>)> {
        self.0.screenshot_rgb()
    }
}

// ---------------------------------------------------------------- vault:// stream

struct VaultStream {
    shared: &'static Shared,
    sess: Arc<Session>,
    reader: ObjectReader,
    pos: u64,
    cache: Option<(u64, Vec<u8>)>,
}

impl VaultStream {
    fn read(&mut self, out: &mut [u8]) -> i64 {
        // Vault locked: stop reading.
        if !self.shared.is_current(&self.sess) {
            return -1;
        }
        let len = self.reader.len();
        if self.pos >= len || out.is_empty() {
            return 0;
        }
        let cs = self.reader.chunk_size();
        let ci = self.pos / cs;
        if self.cache.as_ref().map(|c| c.0) != Some(ci) {
            match self.reader.read_chunk(ci) {
                Ok(d) => self.cache = Some((ci, d)),
                Err(_) => return -1,
            }
        }
        let data = &self.cache.as_ref().unwrap().1;
        let off = (self.pos - ci * cs) as usize;
        let k = (data.len() - off).min(out.len());
        out[..k].copy_from_slice(&data[off..off + k]);
        self.pos += k as u64;
        k as i64
    }
}

/// `vault://<id>` in `sess`.
fn vault_stream(shared: &'static Shared, sess: Arc<Session>, uri: &str) -> Option<Box<VaultStream>> {
    let id = uri.strip_prefix("vault://")?.trim_end_matches('/').to_string();
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    if !sess.has_media(&id) {
        return None;
    }
    let reader = ObjectReader::open(sess.key(), &id, &sess.vault.object_path(&id)).ok()?;
    Some(Box::new(VaultStream { shared, sess, reader, pos: 0, cache: None }))
}

/// For the player: what the desktop shows.
unsafe extern "C" fn stream_open(user: *mut c_void, uri: *mut c_char, info: *mut StreamCbInfo) -> c_int {
    let res = catch_unwind(AssertUnwindSafe(|| -> Option<Box<VaultStream>> {
        let shared: &'static Shared = &*(user as *const Shared);
        let uri = CStr::from_ptr(uri).to_string_lossy().into_owned();
        vault_stream(shared, shared.session()?, &uri)
    }));
    fill_stream(res, info)
}

/// For the prober: the library or vault it was pointed at, whatever the desktop shows.
unsafe extern "C" fn probe_stream_open(user: *mut c_void, uri: *mut c_char, info: *mut StreamCbInfo) -> c_int {
    let res = catch_unwind(AssertUnwindSafe(|| -> Option<Box<VaultStream>> {
        let ctx: &'static ProbeCtx = &*(user as *const ProbeCtx);
        let uri = CStr::from_ptr(uri).to_string_lossy().into_owned();
        let sess = ctx.target.lock().unwrap().clone()?;
        vault_stream(ctx.shared, sess, &uri)
    }));
    fill_stream(res, info)
}

unsafe fn fill_stream(res: std::thread::Result<Option<Box<VaultStream>>>, info: *mut StreamCbInfo) -> c_int {
    match res {
        Ok(Some(stream)) => {
            let info = &mut *info;
            info.cookie = Box::into_raw(stream) as *mut c_void;
            info.read_fn = Some(stream_read);
            info.seek_fn = Some(stream_seek);
            info.size_fn = Some(stream_size);
            info.close_fn = Some(stream_close);
            info.cancel_fn = None;
            0
        }
        _ => MPV_ERROR_LOADING_FAILED,
    }
}

unsafe extern "C" fn stream_read(cookie: *mut c_void, buf: *mut c_char, n: u64) -> i64 {
    let s = &mut *(cookie as *mut VaultStream);
    let out = std::slice::from_raw_parts_mut(buf as *mut u8, n as usize);
    catch_unwind(AssertUnwindSafe(|| s.read(out))).unwrap_or(-1)
}

unsafe extern "C" fn stream_seek(cookie: *mut c_void, offset: i64) -> i64 {
    let s = &mut *(cookie as *mut VaultStream);
    if offset < 0 || offset as u64 > s.reader.len() {
        return MPV_ERROR_GENERIC;
    }
    s.pos = offset as u64;
    offset
}

unsafe extern "C" fn stream_size(cookie: *mut c_void) -> i64 {
    let s = &*(cookie as *const VaultStream);
    i64::try_from(s.reader.len()).unwrap_or(MPV_ERROR_UNSUPPORTED)
}

unsafe extern "C" fn stream_close(cookie: *mut c_void) {
    drop(Box::from_raw(cookie as *mut VaultStream));
}

// ---------------------------------------------------------------- child window (Win32)

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    pub fn create_child(parent: isize) -> isize {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        unsafe {
            // Keep the main window's GL output from painting over the video.
            let style = GetWindowLongPtrW(parent as *mut c_void, GWL_STYLE);
            SetWindowLongPtrW(parent as *mut c_void, GWL_STYLE, style | WS_CLIPCHILDREN as isize);
            CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_CLIPSIBLINGS,
                0,
                0,
                1,
                1,
                parent as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            ) as isize
        }
    }

    pub fn place(child: isize, x: i32, y: i32, w: i32, h: i32) {
        unsafe {
            SetWindowPos(
                child as *mut c_void,
                std::ptr::null_mut(),
                x,
                y,
                w.max(1),
                h.max(1),
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
            );
        }
    }

    pub fn hide(child: isize, parent: isize) {
        unsafe {
            ShowWindow(child as *mut c_void, SW_HIDE);
            SetFocus(parent as *mut c_void);
        }
    }
}

// ---------------------------------------------------------------- Player

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlayerEvent {
    Close,
    Next,
    Prev,
    Fullscreen,
    FileLoaded,
    EndFileError,
    Shutdown,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct VideoState {
    pub paused: bool,
    pub pos: f64,
    pub duration: f64,
    pub volume: f64,
    pub muted: bool,
}

/// A subtitle track of the playing video.
#[derive(Debug, Clone, PartialEq)]
pub struct SubTrack {
    pub id: i64,
    pub label: String,
    pub selected: bool,
    /// Object id, for a subtitle file added to the video.
    pub file: Option<String>,
}

/// The app window's HWND.
#[cfg(windows)]
pub type VideoHost = isize;
#[cfg(not(windows))]
pub use crate::gl_video::VideoHost;

pub struct Player {
    inner: Arc<Inner>,
    #[cfg(windows)]
    parent: isize,
    #[cfg(windows)]
    child: isize,
    #[cfg(windows)]
    visible: bool,
    #[cfg(windows)]
    last_rect: [i32; 4],
    #[cfg(not(windows))]
    video: Arc<crate::gl_video::GlVideo>,
    pub events: Receiver<PlayerEvent>,
}

impl Player {
    pub fn new(host: VideoHost, shared: Arc<Shared>) -> Result<Self> {
        let api = Api::load()?;
        #[cfg(windows)]
        let child = win::create_child(host);
        #[cfg(windows)]
        if child == 0 {
            bail!("can't create video window");
        }
        #[cfg(not(windows))]
        crate::gl_video::c_numeric_locale();

        let handle = unsafe { (api.create)() };
        if handle.is_null() {
            bail!("mpv_create failed");
        }
        #[cfg(windows)]
        let output = ("wid", child.to_string());
        #[cfg(not(windows))]
        let output = ("vo", "libmpv".to_string());
        let options: &[(&str, &str)] = &[
            ("config", "no"), // ignore the user's mpv.conf
            ("terminal", "no"),
            (output.0, &output.1),
            ("hwdec", "auto-safe"),
            ("keep-open", "yes"),
            ("idle", "yes"),
            ("force-window", "yes"),
            ("osc", "no"), // controls are drawn by the app
            ("input-default-bindings", "yes"),
            ("input-vo-keyboard", "yes"),
            ("ytdl", "no"),
            ("load-scripts", "no"),
            ("resume-playback", "no"),
            ("sub-auto", "no"), // added by the app
            ("save-position-on-quit", "no"),
            ("cache", "yes"),
            ("cache-on-disk", "no"), // RAM only
            ("demuxer-max-bytes", "256MiB"),
            ("demuxer-max-back-bytes", "64MiB"),
            ("image-display-duration", "inf"),
        ];
        for (k, v) in options {
            let (k, v) = (CString::new(*k)?, CString::new(*v)?);
            unsafe { (api.set_option_string)(handle, k.as_ptr(), v.as_ptr()) };
        }
        let rc = unsafe { (api.initialize)(handle) };
        if rc < 0 {
            let msg = api.err(rc);
            unsafe { (api.terminate_destroy)(handle) };
            bail!("mpv_initialize failed: {msg}");
        }

        // Register vault://. The Shared pointer is leaked on purpose (lives for the app's lifetime).
        let proto = CString::new("vault")?;
        let notifier = shared.clone();
        let user = Arc::into_raw(shared) as *mut c_void;
        let rc = unsafe { (api.stream_cb_add_ro)(handle, proto.as_ptr(), user, stream_open) };
        if rc < 0 {
            let msg = api.err(rc);
            unsafe { (api.terminate_destroy)(handle) };
            bail!("can't register vault:// ({msg})");
        }

        // Before the first file: without it vo=libmpv has nowhere to draw.
        #[cfg(not(windows))]
        let video = match crate::gl_video::GlVideo::new(api.render, handle, host, &notifier) {
            Ok(v) => Arc::new(v),
            Err(e) => {
                unsafe { (api.terminate_destroy)(handle) };
                return Err(e);
            }
        };

        let inner = Arc::new(Inner { api, handle, alive: Mutex::new(true) });

        // Screenshots disabled: they would write plaintext to disk.
        let binds: &[(&str, &str)] = &[
            ("ESC", "script-message dp-close"),
            ("q", "script-message dp-close"),
            ("Q", "script-message dp-close"),
            ("ctrl+w", "script-message dp-close"),
            ("CLOSE_WIN", "script-message dp-close"),
            ("f", "script-message dp-fullscreen"),
            ("MBTN_LEFT", "script-message dp-prev"),
            ("MBTN_RIGHT", "script-message dp-next"),
            ("MBTN_LEFT_DBL", "ignore"),
            ("MBTN_RIGHT_DBL", "ignore"),
            ("MBTN_BACK", "script-message dp-prev"),
            ("MBTN_FORWARD", "script-message dp-next"),
            ("MBTN_MID", "cycle pause"),
            ("PGDWN", "script-message dp-next"),
            ("PGUP", "script-message dp-prev"),
            ("s", "ignore"),
            ("S", "ignore"),
            ("ctrl+s", "ignore"),
            ("alt+s", "ignore"),
        ];
        for (key, cmd) in binds {
            let _ = inner.command(&["keybind", key, cmd]);
        }

        let (tx, rx) = mpsc::channel();
        let ev_inner = inner.clone();
        std::thread::spawn(move || event_loop(ev_inner, tx, notifier));

        Ok(Self {
            inner,
            #[cfg(windows)]
            parent: host,
            #[cfg(windows)]
            child,
            #[cfg(windows)]
            visible: false,
            #[cfg(windows)]
            last_rect: [0; 4],
            #[cfg(not(windows))]
            video,
            events: rx,
        })
    }

    pub fn handle(&self) -> PlayerHandle {
        PlayerHandle(self.inner.clone())
    }

    /// Play a video, from `start` seconds if given.
    pub fn load(&self, item_id: &str, start: Option<u32>) -> Result<()> {
        // An option, not a seek afterwards: the first frame shown is the right one.
        let _ = self.inner.command(&["set", "start", &start.map_or("none".into(), |s| s.to_string())]);
        self.inner.command(&["loadfile", &format!("vault://{item_id}"), "replace"])?;
        let _ = self.inner.command(&["set", "pause", "no"]);
        Ok(())
    }

    pub fn stop(&self) {
        let _ = self.inner.command(&["stop"]);
    }

    /// Shut mpv down; `PlayerEvent::Shutdown` follows once it is destroyed.
    pub fn quit(&self) {
        #[cfg(not(windows))]
        self.video.free();
        let _ = self.inner.command(&["quit"]);
    }

    pub fn state(&self) -> VideoState {
        let s = |n: &str| self.inner.get_string(n);
        let f = |n: &str| s(n).and_then(|v| v.parse::<f64>().ok());
        VideoState {
            paused: s("pause").as_deref() == Some("yes"),
            pos: f("time-pos").unwrap_or(0.0),
            duration: f("duration").unwrap_or(0.0),
            volume: f("volume").unwrap_or(100.0),
            muted: s("mute").as_deref() == Some("yes"),
        }
    }

    pub fn toggle_pause(&self) {
        let st = self.state();
        // At the end (keep-open): play again from the start.
        if st.paused && st.duration > 0.0 && st.pos >= st.duration - 0.25 {
            self.seek(0.0);
        }
        let _ = self.inner.command(&["cycle", "pause"]);
    }

    pub fn seek(&self, secs: f64) {
        let _ = self.inner.command(&["seek", &format!("{:.3}", secs.max(0.0)), "absolute+exact"]);
    }

    pub fn seek_by(&self, secs: f64) {
        let _ = self.inner.command(&["seek", &format!("{secs:.3}"), "relative"]);
    }

    pub fn set_volume(&self, v: f64) {
        let _ = self.inner.command(&["set", "volume", &format!("{:.0}", v.clamp(0.0, 130.0))]);
        let _ = self.inner.command(&["set", "mute", "no"]);
    }

    pub fn sub_tracks(&self) -> Vec<SubTrack> {
        let s = |n: String| self.inner.get_string(&n);
        let count: usize = s("track-list/count".into()).and_then(|v| v.parse().ok()).unwrap_or(0);
        let mut out = Vec::new();
        for i in 0..count {
            let f = |k: &str| s(format!("track-list/{i}/{k}"));
            if f("type").as_deref() != Some("sub") {
                continue;
            }
            let Some(id) = f("id").and_then(|v| v.parse().ok()) else { continue };
            let file = f("external-filename").and_then(|u| u.strip_prefix("vault://").map(str::to_string));
            let title = f("title");
            let label = match (&file, title) {
                (Some(_), Some(t)) => t,
                (_, t) => crate::subs::track_label(t.as_deref(), f("lang").as_deref(), out.len() as u64 + 1),
            };
            out.push(SubTrack { id, label, selected: f("selected").as_deref() == Some("yes"), file });
        }
        out
    }

    /// Load a subtitle file (object `id`) for the current video.
    pub fn add_sub(&self, id: &str, label: &str, select: bool) -> Result<()> {
        self.inner.command(&["sub-add", &format!("vault://{id}"), if select { "select" } else { "auto" }, label])
    }

    pub fn remove_sub(&self, track: i64) {
        let _ = self.inner.command(&["sub-remove", &track.to_string()]);
    }

    /// Show a subtitle track; None = off.
    pub fn select_sub(&self, track: Option<i64>) {
        let _ = self.inner.command(&["set", "sid", &track.map_or("no".into(), |t| t.to_string())]);
        let _ = self.inner.command(&["set", "sub-visibility", "yes"]);
    }

    /// Next subtitle track, then off.
    pub fn cycle_sub(&self) {
        let _ = self.inner.command(&["cycle", "sub"]);
    }

    pub fn toggle_mute(&self) {
        let _ = self.inner.command(&["cycle", "mute"]);
    }

    /// The current frame as an egui shape filling `rect`.
    #[cfg(not(windows))]
    pub fn shape(&self, rect: eframe::egui::Rect) -> eframe::egui::Shape {
        self.video.shape(rect)
    }

    /// Place the video at a physical-pixel rect inside the window, or hide it. (Linux: it is part of the UI, see `shape`.)
    pub fn set_rect(&mut self, rect: Option<[i32; 4]>) {
        #[cfg(windows)]
        match rect {
            Some(r) => {
                if !self.visible || r != self.last_rect {
                    win::place(self.child, r[0], r[1], r[2], r[3]);
                    self.visible = true;
                    self.last_rect = r;
                }
            }
            None => {
                if self.visible {
                    win::hide(self.child, self.parent);
                    self.visible = false;
                }
            }
        }
        #[cfg(not(windows))]
        let _ = rect;
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.quit();
    }
}

fn event_loop(inner: Arc<Inner>, tx: mpsc::Sender<PlayerEvent>, shared: Arc<Shared>) {
    loop {
        // SAFETY: only this thread calls mpv_wait_event.
        let ev = unsafe { &*(inner.api.wait_event)(inner.handle, -1.0) };
        let out = match ev.event_id {
            MPV_EVENT_SHUTDOWN => {
                let mut alive = inner.alive.lock().unwrap();
                *alive = false;
                unsafe { (inner.api.terminate_destroy)(inner.handle) };
                drop(alive);
                let _ = tx.send(PlayerEvent::Shutdown);
                shared.notify();
                return;
            }
            MPV_EVENT_FILE_LOADED => Some(PlayerEvent::FileLoaded),
            MPV_EVENT_END_FILE if !ev.data.is_null() => {
                let ef = unsafe { &*(ev.data as *const MpvEventEndFile) };
                (ef.reason == MPV_END_FILE_REASON_ERROR).then_some(PlayerEvent::EndFileError)
            }
            MPV_EVENT_CLIENT_MESSAGE if !ev.data.is_null() => unsafe {
                let m = &*(ev.data as *const MpvEventClientMessage);
                if m.num_args >= 1 {
                    match CStr::from_ptr(*m.args).to_str().unwrap_or("") {
                        "dp-close" => Some(PlayerEvent::Close),
                        "dp-next" => Some(PlayerEvent::Next),
                        "dp-prev" => Some(PlayerEvent::Prev),
                        "dp-fullscreen" => Some(PlayerEvent::Fullscreen),
                        _ => None,
                    }
                } else {
                    None
                }
            },
            _ => None,
        };
        if let Some(e) = out {
            if tx.send(e).is_err() {
                return;
            }
            shared.notify();
        }
    }
}

// ---------------------------------------------------------------- probing

struct ProbeCtx {
    shared: &'static Shared,
    target: Mutex<Option<Arc<Session>>>,
}

#[derive(Debug)]
pub enum Probed {
    Found(MediaInfo),
    /// Opened, but nothing usable in it (or it would not open): do not try again.
    Unreadable,
    /// The library locked or the item went away meanwhile: try again later.
    Skipped,
}

/// A picture as RGB: width, height, data.
pub type Frame = (u32, u32, Vec<u8>);

/// What `Prober::probe_frame` brings back besides the numbers.
#[derive(Default)]
pub struct Pictures {
    pub thumb: Option<Frame>,
    /// `STRIP_FRAMES` pictures, or none.
    pub strip: Vec<Frame>,
}

/// Reads what a video is made of without showing it. One mpv, many files; the file is read through
/// vault:// like the player does, so nothing plain touches the disk.
pub struct Prober {
    api: Api,
    h: *mut c_void,
    ctx: &'static ProbeCtx,
}

// SAFETY: the mpv handle is only used through &mut self.
unsafe impl Send for Prober {}

impl Prober {
    pub fn new(shared: Arc<Shared>) -> Result<Self> {
        let api = Api::load()?;
        #[cfg(not(windows))]
        crate::gl_video::c_numeric_locale();
        let h = unsafe { (api.create)() };
        if h.is_null() {
            bail!("mpv_create failed");
        }
        let options: &[(&str, &str)] = &[
            ("config", "no"),
            ("terminal", "no"),
            ("vo", "null"),
            ("ao", "null"),
            ("idle", "yes"),
            ("pause", "yes"),
            ("hwdec", "no"),
            ("ytdl", "no"),
            ("load-scripts", "no"),
            ("resume-playback", "no"),
            ("sub-auto", "no"),
            ("audio-display", "no"),
            ("cache", "no"),
            ("demuxer-max-bytes", "8MiB"),
            ("demuxer-max-back-bytes", "1MiB"),
        ];
        for (k, v) in options {
            let (k, v) = (CString::new(*k)?, CString::new(*v)?);
            unsafe { (api.set_option_string)(h, k.as_ptr(), v.as_ptr()) };
        }
        let rc = unsafe { (api.initialize)(h) };
        if rc < 0 {
            let msg = api.err(rc);
            unsafe { (api.terminate_destroy)(h) };
            bail!("mpv_initialize failed: {msg}");
        }
        let shared: &'static Shared = Box::leak(Box::new(shared));
        let ctx: &'static ProbeCtx = Box::leak(Box::new(ProbeCtx { shared, target: Mutex::new(None) }));
        let proto = CString::new("vault")?;
        let rc = unsafe { (api.stream_cb_add_ro)(h, proto.as_ptr(), ctx as *const ProbeCtx as *mut c_void, probe_stream_open) };
        if rc < 0 {
            let msg = api.err(rc);
            unsafe { (api.terminate_destroy)(h) };
            bail!("can't register vault:// ({msg})");
        }
        Ok(Self { api, h, ctx })
    }

    fn cmd(&self, args: &[&str]) -> bool {
        let cs: Vec<CString> = args.iter().filter_map(|a| CString::new(*a).ok()).collect();
        let mut p: Vec<*const c_char> = cs.iter().map(|c| c.as_ptr()).collect();
        p.push(std::ptr::null());
        unsafe { (self.api.command)(self.h, p.as_mut_ptr()) >= 0 }
    }

    fn prop(&self, name: &str) -> Option<String> {
        let n = CString::new(name).ok()?;
        unsafe {
            let p = (self.api.get_property_string)(self.h, n.as_ptr());
            if p.is_null() {
                return None;
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            (self.api.free)(p as *mut c_void);
            Some(s)
        }
    }

    /// Wait for FILE_LOADED (true) or the end of the attempt (false).
    fn wait_loaded(&self, secs: f64) -> bool {
        let start = std::time::Instant::now();
        loop {
            let ev = unsafe { &*(self.api.wait_event)(self.h, 0.5) };
            match ev.event_id {
                MPV_EVENT_FILE_LOADED => return true,
                MPV_EVENT_END_FILE | MPV_EVENT_SHUTDOWN => return false,
                _ => {}
            }
            if start.elapsed().as_secs_f64() > secs {
                return false;
            }
        }
    }

    /// Size of the stored picture (before a phone video is turned upright), once the first frame is decoded.
    fn first_frame_size(&self) -> Option<(u32, u32)> {
        let start = std::time::Instant::now();
        while start.elapsed().as_secs() < 8 {
            let p = |k: &str| self.prop(&format!("video-params/{k}")).and_then(|s| s.parse::<u32>().ok());
            if let (Some(w), Some(h)) = (p("w"), p("h")) {
                return Some((w, h));
            }
            let ev = unsafe { &*(self.api.wait_event)(self.h, 0.1) };
            if ev.event_id == MPV_EVENT_END_FILE || ev.event_id == MPV_EVENT_SHUTDOWN {
                break;
            }
        }
        None
    }

    /// Back to idle, so the next file starts clean.
    fn finish(&self) {
        self.cmd(&["stop"]);
        let start = std::time::Instant::now();
        while start.elapsed().as_secs() < 5 {
            let ev = unsafe { &*(self.api.wait_event)(self.h, 0.2) };
            if ev.event_id == MPV_EVENT_END_FILE || ev.event_id == 0 && start.elapsed().as_millis() > 400 {
                break;
            }
        }
    }

    pub fn probe(&mut self, sess: &Arc<Session>, id: &str) -> Probed {
        self.probe_frame(sess, id, false, false).0
    }

    /// Like `probe`; also pictures from the video as RGB: one for its thumbnail (a few seconds in) and/or
    /// `STRIP_FRAMES` spread over it for the filmstrip.
    pub fn probe_frame(&mut self, sess: &Arc<Session>, id: &str, thumb: bool, strip: bool) -> (Probed, Pictures) {
        *self.ctx.target.lock().unwrap() = Some(sess.clone());
        if !self.cmd(&["loadfile", &format!("vault://{id}")]) {
            return (Probed::Skipped, Pictures::default());
        }
        if !self.wait_loaded(30.0) {
            let gone = !self.ctx.shared.is_current(sess) || !sess.has_media(id);
            self.finish();
            return (if gone { Probed::Skipped } else { Probed::Unreadable }, Pictures::default());
        }
        let num = |name: &str| self.prop(name).and_then(|s| s.parse::<f64>().ok());
        let mut info = MediaInfo { dur: num("duration").unwrap_or(0.0) as f32, ..Default::default() };
        let tracks = num("track-list/count").unwrap_or(0.0) as usize;
        let (mut have_v, mut have_a) = (false, false);
        for i in 0..tracks {
            let t = |k: &str| self.prop(&format!("track-list/{i}/{k}"));
            match t("type").as_deref() {
                Some("video") if !have_v && t("albumart").as_deref() != Some("yes") && t("image").as_deref() != Some("yes") => {
                    have_v = true;
                    // The frame as stored; a phone held upright stores it sideways and carries a rotation.
                    let (w, h) = self.first_frame_size().unwrap_or_else(|| {
                        (t("demux-w").and_then(|s| s.parse().ok()).unwrap_or(0u32), t("demux-h").and_then(|s| s.parse().ok()).unwrap_or(0u32))
                    });
                    let rot = t("demux-rotation").and_then(|s| s.parse::<i32>().ok()).map_or(0, |r| r.rem_euclid(360)) as u16;
                    info.rot = if matches!(rot, 90 | 180 | 270) { rot } else { 0 };
                    // w and h are the picture as shown.
                    (info.w, info.h) = if matches!(rot, 90 | 270) { (h, w) } else { (w, h) };
                    info.fps = t("demux-fps").and_then(|s| s.parse().ok()).or_else(|| num("container-fps")).unwrap_or(0.0) as f32;
                    info.vcodec = t("codec").unwrap_or_default();
                    info.vprofile = t("codec-profile").unwrap_or_default();
                }
                Some("audio") if !have_a => {
                    have_a = true;
                    info.acodec = t("codec").unwrap_or_default();
                }
                _ => {}
            }
        }
        let mut pics = Pictures::default();
        if have_v {
            let dur = info.dur as f64;
            if thumb {
                // A little way in, so it isn't a black first frame.
                pics.thumb = self.grab_frame(if dur > 3.0 { (dur * 0.1).clamp(1.0, 10.0) } else { 0.0 });
            }
            if strip && dur > 0.0 {
                let n = crate::thumbs::STRIP_FRAMES;
                let frames: Vec<Frame> = (0..n).filter_map(|i| self.grab_frame(dur * (i as f64 + 0.5) / n as f64)).collect();
                // All or nothing: the strip is cut into equal parts.
                if frames.len() == n {
                    pics.strip = frames;
                }
            }
        }
        self.finish();
        (if info.known() { Probed::Found(info) } else { Probed::Unreadable }, pics)
    }

    /// A picture of the loaded video at `at` seconds.
    fn grab_frame(&self, at: f64) -> Option<Frame> {
        if at > 0.0 && self.cmd(&["seek", &format!("{at}"), "absolute+keyframes"]) {
            let start = std::time::Instant::now();
            while start.elapsed().as_secs() < 8 {
                let ev = unsafe { &*(self.api.wait_event)(self.h, 0.2) };
                if ev.event_id == MPV_EVENT_PLAYBACK_RESTART || ev.event_id == MPV_EVENT_END_FILE || ev.event_id == MPV_EVENT_SHUTDOWN {
                    break;
                }
            }
        }
        for _ in 0..10 {
            let a = [CString::new("screenshot-raw").ok()?, CString::new("video").ok()?];
            let mut ptrs = [a[0].as_ptr(), a[1].as_ptr(), std::ptr::null()];
            unsafe {
                let mut node: Node = std::mem::zeroed();
                if (self.api.command_ret)(self.h, ptrs.as_mut_ptr(), &mut node) >= 0 {
                    let res = parse_screenshot(&node);
                    (self.api.free_node_contents)(&mut node);
                    if res.is_some() {
                        return res;
                    }
                }
            }
            unsafe { (self.api.wait_event)(self.h, 0.2) };
        }
        None
    }
}

impl Drop for Prober {
    fn drop(&mut self) {
        unsafe { (self.api.terminate_destroy)(self.h) };
    }
}

// ---------------------------------------------------------------- transcoding

/// One transcode: a video (as seen through vault://) to HLS segments of `SEG_SECS`, starting at a segment.
pub struct EncodeSpec {
    /// Gets `seg_NNNNN.ts` (numbered as in the whole video) and an `index.m3u8` nobody reads.
    pub out_dir: PathBuf,
    pub start_seg: u32,
    /// Size of the source as stored (a phone video is turned only when shown), and its frame rate (0: unknown).
    pub src_w: u32,
    pub src_h: u32,
    pub src_fps: f32,
    /// Shorter side of the result in pixels (1080, 720, 480); never larger than the source's.
    pub target: u32,
}

/// Length of one segment. Keyframes are forced at these steps, so every job cuts at the same places.
pub const SEG_SECS: u32 = 6;

pub enum EncodeState {
    Running,
    /// Reached the end of the video: every segment is complete.
    Eof,
    Failed,
}

/// A running transcode. Dropping it stops it and lets the muxer close its files, the last of which is then cut short.
pub struct Encoder {
    api: Api,
    h: *mut c_void,
}

// SAFETY: the mpv handle is only used through &self from one thread at a time (the job's).
unsafe impl Send for Encoder {}

impl EncodeSpec {
    /// x264 settings and the picture filter for this size: (video options, scale + pixel format, fps).
    fn video(&self) -> (String, String, u32) {
        let fps = if self.src_fps >= 1.0 { (self.src_fps.round() as u32).clamp(15, 30) } else { 30 };
        let gop = fps * SEG_SECS;
        let (crf, maxrate, bufsize) = match self.target {
            t if t >= 1080 => (23, "6M", "12M"),
            t if t >= 720 => (25, "3M", "6M"),
            _ => (27, "1400k", "2800k"),
        };
        let opts = format!("preset=veryfast,profile=high,crf={crf},maxrate={maxrate},bufsize={bufsize},g={gop},keyint_min={gop},sc_threshold=0");
        let short = self.src_w.min(self.src_h);
        let vf = if short > self.target {
            let scale = if self.src_w >= self.src_h { format!("scale=-2:{}", self.target) } else { format!("scale={}:-2", self.target) };
            format!("{scale},format=yuv420p")
        } else {
            "format=yuv420p".to_string()
        };
        (opts, vf, fps)
    }
}

impl Encoder {
    pub fn start(shared: Arc<Shared>, sess: Arc<Session>, id: &str, spec: &EncodeSpec) -> Result<Self> {
        let api = Api::load()?;
        let dir = spec.out_dir.to_str().context("path")?.replace('\\', "/");
        if dir.contains(',') || dir.contains('%') {
            bail!("unsupported characters in the cache folder's path");
        }
        let (vopts, vf, fps) = spec.video();
        let hls = format!(
            "hls_time={SEG_SECS},hls_playlist_type=vod,start_number={n},output_ts_offset={ts},hls_segment_filename={dir}/seg_%05d.ts",
            n = spec.start_seg,
            ts = spec.start_seg * SEG_SECS
        );
        let mut options: Vec<(&str, String)> = vec![
            ("config", "no".into()),
            ("terminal", "no".into()),
            ("o", format!("{dir}/index.m3u8")),
            ("of", "hls".into()),
            ("ofopts", hls),
            ("ovc", "libx264".into()),
            ("ovcopts", vopts),
            ("oac", "aac".into()),
            ("oacopts", "b=128k".into()),
            ("ofps", fps.to_string()),
            ("vf", vf),
            ("ytdl", "no".into()),
            ("load-scripts", "no".into()),
            ("sub-auto", "no".into()),
            ("sid", "no".into()),
            ("resume-playback", "no".into()),
        ];
        if spec.start_seg > 0 {
            options.push(("start", (spec.start_seg * SEG_SECS).to_string()));
        }
        #[cfg(not(windows))]
        crate::gl_video::c_numeric_locale();
        let h = unsafe { (api.create)() };
        if h.is_null() {
            bail!("mpv_create failed");
        }
        let fail = |api: &Api, h, msg: String| -> Result<Self> {
            unsafe { (api.terminate_destroy)(h) };
            bail!(msg)
        };
        for (k, v) in &options {
            let (k, v) = (CString::new(*k)?, CString::new(v.as_str())?);
            unsafe { (api.set_option_string)(h, k.as_ptr(), v.as_ptr()) };
        }
        let rc = unsafe { (api.initialize)(h) };
        if rc < 0 {
            let msg = api.err(rc);
            return fail(&api, h, format!("mpv_initialize failed: {msg}"));
        }
        let shared: &'static Shared = Box::leak(Box::new(shared));
        let ctx: &'static ProbeCtx = Box::leak(Box::new(ProbeCtx { shared, target: Mutex::new(Some(sess)) }));
        let proto = CString::new("vault")?;
        let rc = unsafe { (api.stream_cb_add_ro)(h, proto.as_ptr(), ctx as *const ProbeCtx as *mut c_void, probe_stream_open) };
        if rc < 0 {
            let msg = api.err(rc);
            return fail(&api, h, format!("can't register vault:// ({msg})"));
        }
        let enc = Self { api, h };
        let uri = CString::new(format!("vault://{id}"))?;
        let (load, file) = (CString::new("loadfile")?, uri);
        let mut args = [load.as_ptr(), file.as_ptr(), std::ptr::null()];
        let rc = unsafe { (enc.api.command)(enc.h, args.as_mut_ptr()) };
        if rc < 0 {
            bail!("loadfile failed: {}", enc.api.err(rc));
        }
        Ok(enc)
    }

    /// Wait up to `secs` for something to happen.
    pub fn poll(&self, secs: f64) -> EncodeState {
        let ev = unsafe { &*(self.api.wait_event)(self.h, secs) };
        match ev.event_id {
            MPV_EVENT_END_FILE if !ev.data.is_null() => {
                let reason = unsafe { (*(ev.data as *const MpvEventEndFile)).reason };
                if reason == 0 {
                    EncodeState::Eof
                } else {
                    EncodeState::Failed
                }
            }
            MPV_EVENT_END_FILE | MPV_EVENT_SHUTDOWN => EncodeState::Failed,
            _ => EncodeState::Running,
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { (self.api.terminate_destroy)(self.h) };
    }
}

#[cfg(test)]
pub mod tests {
    //! End-to-end with the real libmpv (skipped if it is missing).
    use super::*;
    use crate::index::{Item, Kind};
    use crate::shared::Session;
    use crate::vault::Vault;
    use crate::{crypto, object};

    struct H<'a> {
        api: &'a Api,
        h: *mut c_void,
    }

    impl<'a> H<'a> {
        fn new(api: &'a Api, opts: &[(&str, &str)]) -> Self {
            let h = unsafe { (api.create)() };
            assert!(!h.is_null());
            for (k, v) in opts {
                let (k, v) = (CString::new(*k).unwrap(), CString::new(*v).unwrap());
                unsafe { (api.set_option_string)(h, k.as_ptr(), v.as_ptr()) };
            }
            assert!(unsafe { (api.initialize)(h) } >= 0);
            Self { api, h }
        }

        fn cmd(&self, args: &[&str]) {
            let cs: Vec<CString> = args.iter().map(|a| CString::new(*a).unwrap()).collect();
            let mut p: Vec<*const c_char> = cs.iter().map(|c| c.as_ptr()).collect();
            p.push(std::ptr::null());
            let rc = unsafe { (self.api.command)(self.h, p.as_mut_ptr()) };
            assert!(rc >= 0, "command {args:?} failed: {}", self.api.err(rc));
        }

        fn prop(&self, name: &str) -> Option<String> {
            let n = CString::new(name).unwrap();
            unsafe {
                let p = (self.api.get_property_string)(self.h, n.as_ptr());
                if p.is_null() {
                    return None;
                }
                let s = CStr::from_ptr(p).to_string_lossy().into_owned();
                (self.api.free)(p as *mut c_void);
                Some(s)
            }
        }

        /// Wait for an event; returns the END_FILE reason (or -1).
        fn wait_for(&self, want: c_int, secs: f64) -> c_int {
            let start = std::time::Instant::now();
            loop {
                let ev = unsafe { &*(self.api.wait_event)(self.h, 1.0) };
                if ev.event_id == want {
                    if want == MPV_EVENT_END_FILE && !ev.data.is_null() {
                        return unsafe { (*(ev.data as *const MpvEventEndFile)).reason };
                    }
                    return -1;
                }
                assert!(start.elapsed().as_secs_f64() < secs, "timeout waiting for event {want}");
            }
        }
    }

    impl Drop for H<'_> {
        fn drop(&mut self) {
            unsafe { (self.api.terminate_destroy)(self.h) };
        }
    }

    /// A 4 s test pattern, encoded with mpv itself.
    fn encode_sample(api: &Api, dst: &std::path::Path) {
        encode_sample_secs(api, dst, 4);
    }

    fn encode_sample_secs(api: &Api, dst: &std::path::Path, secs: u32) {
        let enc = H::new(api, &[
            ("config", "no"),
            ("terminal", "no"),
            // No idle=no here: libmpv 1.x (Ubuntu 22.04) refuses to start with it.
            ("o", dst.to_str().unwrap()),
            ("of", "mp4"),
            ("ovc", "mpeg4"),
        ]);
        enc.cmd(&["loadfile", &format!("av://lavfi:testsrc2=duration={secs}:size=640x360:rate=25")]);
        enc.wait_for(MPV_EVENT_END_FILE, 60.0);
    }

    /// For other modules' tests: a 640x360, 25 fps test video of `secs` seconds. False if libmpv is missing.
    pub fn sample_mp4(dst: &std::path::Path, secs: u32) -> bool {
        match Api::load() {
            Ok(api) => {
                encode_sample_secs(&api, dst, secs);
                true
            }
            Err(_) => false,
        }
    }

    #[cfg(not(windows))]
    pub fn sample_video(dst: &std::path::Path) {
        encode_sample(&Api::load().unwrap(), dst);
    }

    #[test]
    fn play_encrypted_video_through_vault_protocol() {
        let Ok(api) = Api::load() else {
            eprintln!("libmpv not found, skipping");
            return;
        };
        let dir = std::env::temp_dir().join(format!("dpv-mpv-{}", crypto::random_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("sample.mp4");

        encode_sample(&api, &src);
        let len = std::fs::metadata(&src).unwrap().len();
        assert!(len > 10_000, "sample too small: {len}");
        if let Some(out) = std::env::var_os("DPV_SAMPLE_OUT") {
            let _ = std::fs::copy(&src, out);
        }

        // 1. Encrypt it into a vault.
        let vault = Vault::new(dir.join("vault"));
        let (master, mut index) = vault.create("test-password").unwrap();
        let id = crypto::random_id();
        let file = std::fs::File::open(&src).unwrap();
        object::encrypt_to(Some(&master), &id, file, len, &vault.object_path(&id)).unwrap();
        index.items.push(Item {
            id: id.clone(),
            name: "sample.mp4".into(),
            folder: String::new(),
            album: None,
            tags: Vec::new(),
            kind: Kind::Video,
            mime: "video/mp4".into(),
            size: len,
            added: 0,
            modified: 0,
            sha256: String::new(),
            thumb: None,
            subs: Vec::new(),
            resume: None,
            media: None,
        });
        let shared = Arc::new(Shared::new());
        shared.set_session(Session { vault, master, index: Mutex::new(index), subs: Default::default() });
        shared.desktop_private.store(true, std::sync::atomic::Ordering::SeqCst);

        // 2. Play via vault:// (headless): duration, seek, clean EOF.
        let p = H::new(&api, &[
            ("config", "no"),
            ("terminal", "no"),
            ("vo", "null"),
            ("ao", "null"),
            ("untimed", "yes"),
            ("idle", "yes"),
            ("keep-open", "no"),
        ]);
        let proto = CString::new("vault").unwrap();
        let user = Arc::into_raw(shared.clone()) as *mut c_void;
        assert!(unsafe { (api.stream_cb_add_ro)(p.h, proto.as_ptr(), user, stream_open) } >= 0);

        p.cmd(&["loadfile", &format!("vault://{id}")]);
        p.wait_for(MPV_EVENT_FILE_LOADED, 20.0);
        let dur: f64 = p.prop("duration").unwrap().parse().unwrap();
        assert!((dur - 4.0).abs() < 0.3, "duration {dur}");
        assert_eq!(p.prop("track-list/0/codec").as_deref(), Some("mpeg4"));
        p.cmd(&["seek", "50", "absolute-percent"]);
        assert_eq!(p.wait_for(MPV_EVENT_END_FILE, 30.0), 0, "should end with EOF, not error");

        // MKV: its own subtitle tracks, and a subtitle file from the vault (no extension there, found by content).
        let sess = shared.session().unwrap();
        let mkv = include_bytes!("testdata/subs.mkv");
        let mid = crypto::random_id();
        object::encrypt_to(sess.key(), &mid, &mkv[..], mkv.len() as u64, &sess.vault.object_path(&mid)).unwrap();
        let mut item = sess.find(&id).unwrap();
        item.id = mid.clone();
        sess.index.lock().unwrap().items.push(item);
        for (name, text) in [
            ("a.srt", "1\n00:00:00,000 --> 00:00:02,000\nFrom a file\n"),
            ("a.vtt", "WEBVTT\n\n00:00.000 --> 00:02.000\nFrom a file\n"),
            ("a.ass", "[Script Info]\nScriptType: v4.00+\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:02.00,Default,,0,0,0,,From a file\n"),
        ] {
            let file = sess.add_sub(&mid, name, text.as_bytes()).unwrap().unwrap();
            p.cmd(&["set", "pause", "yes"]);
            p.cmd(&["loadfile", &format!("vault://{mid}")]);
            p.wait_for(MPV_EVENT_FILE_LOADED, 20.0);
            p.cmd(&["sub-add", &format!("vault://{}", file.id), "select", "Mine"]);
            let subs: Vec<String> = (0..5).filter(|i| p.prop(&format!("track-list/{i}/type")).as_deref() == Some("sub")).map(|i| i.to_string()).collect();
            assert_eq!(subs.len(), 3, "{name}");
            let last = format!("track-list/{}", subs[2]);
            assert_eq!(p.prop(&format!("{last}/title")).as_deref(), Some("Mine"));
            assert_eq!(p.prop(&format!("{last}/selected")).as_deref(), Some("yes"));
            assert_eq!(p.prop(&format!("{last}/external-filename")), Some(format!("vault://{}", file.id)));
            p.cmd(&["seek", "1", "absolute+exact"]);
            let start = std::time::Instant::now();
            while p.prop("sub-text").as_deref() != Some("From a file") {
                assert!(start.elapsed().as_secs() < 10, "{name}: {:?}", p.prop("sub-text"));
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            p.cmd(&["stop"]);
            p.wait_for(MPV_EVENT_END_FILE, 20.0);
        }
        p.cmd(&["set", "pause", "no"]);
        drop(sess);

        // Groundwork for phone quality: libmpv transcodes straight out of the vault to HLS, nothing plain on disk before the encoder.
        let hls = dir.join("hls");
        std::fs::create_dir_all(&hls).unwrap();
        let h = hls.to_str().unwrap().replace('\\', "/");
        let enc = H::new(&api, &[
            ("config", "no"),
            ("terminal", "no"),
            ("o", &format!("{h}/out.m3u8")),
            ("of", "hls"),
            ("ofopts", &format!("hls_time=6,hls_playlist_type=vod,hls_segment_filename={h}/seg_%05d.ts")),
            ("ovc", "libx264"),
            ("ovcopts", "preset=veryfast,crf=26"),
            ("oac", "aac"),
            ("vf", "scale=-2:240,format=yuv420p"),
        ]);
        let user2 = Arc::into_raw(shared.clone()) as *mut c_void;
        assert!(unsafe { (api.stream_cb_add_ro)(enc.h, proto.as_ptr(), user2, stream_open) } >= 0);
        enc.cmd(&["loadfile", &format!("vault://{id}")]);
        assert_eq!(enc.wait_for(MPV_EVENT_END_FILE, 60.0), 0);
        drop(enc); // the muxer finishes its files on shutdown
        let segs = std::fs::read_dir(&hls).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().ends_with(".ts")).count();
        let m3u8 = std::fs::read_to_string(hls.join("out.m3u8")).unwrap_or_default();
        assert!(!m3u8.is_empty());
        assert!(segs >= 1 && m3u8.contains("EXT-X-ENDLIST"));

        // Probe: size and codecs through the same vault:// path; an unknown id is skipped, not marked unreadable.
        {
            let mut pr = Prober::new(shared.clone()).unwrap();
            let cur = shared.session().unwrap();
            match pr.probe(&cur, &id) {
                Probed::Found(i) => {
                    assert_eq!((i.w, i.h), (640, 360));
                    assert_eq!(i.vcodec, "mpeg4");
                    assert!((i.dur - 4.0).abs() < 0.3, "dur {}", i.dur);
                    assert_eq!(i.label(), Some("SD"));
                }
                other => panic!("probe should find the sample: {other:?}"),
            }
            assert!(matches!(pr.probe(&cur, &crypto::random_id()), Probed::Skipped));
            // The same prober again: it starts clean after each file.
            assert!(matches!(pr.probe(&cur, &id), Probed::Found(_)));
            // A picture from the video, for its thumbnail.
            let (probed, pics) = pr.probe_frame(&cur, &id, true, true);
            assert!(matches!(probed, Probed::Found(_)));
            let (w, h, rgb) = pics.thumb.expect("a frame from the sample");
            assert_eq!((w, h), (640, 360));
            assert_eq!(rgb.len(), (w * h * 3) as usize);
            assert_eq!(pics.strip.len(), crate::thumbs::STRIP_FRAMES, "filmstrip frames");
            let imgs: Vec<_> = pics.strip.into_iter().filter_map(|(w, h, d)| image::RgbImage::from_raw(w, h, d)).map(image::DynamicImage::ImageRgb8).collect();
            let jpeg = crate::thumbs::strip_jpeg(&imgs).expect("strip jpeg");
            let back = image::load_from_memory(&jpeg).unwrap();
            assert_eq!((back.width(), back.height()), (200 * crate::thumbs::STRIP_FRAMES as u32, 200));
        }

        // 3. Unknown id must fail.
        p.cmd(&["loadfile", &format!("vault://{}", crypto::random_id())]);
        assert_eq!(p.wait_for(MPV_EVENT_END_FILE, 20.0), MPV_END_FILE_REASON_ERROR);

        // 4. Locked vault must fail.
        shared.lock();
        p.cmd(&["loadfile", &format!("vault://{id}")]);
        assert_eq!(p.wait_for(MPV_EVENT_END_FILE, 20.0), MPV_END_FILE_REASON_ERROR);

        drop(p);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SPIKE, not a real test: can libmpv transcode to 720p, to HLS segments, from the middle, on a GPU?
    /// Needs DPV_SPIKE_DIR with src1080.mp4. `cargo test spike_transcode -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn spike_transcode() {
        let Ok(api) = Api::load() else { return };
        let dir = std::path::PathBuf::from(std::env::var("DPV_SPIKE_DIR").unwrap());
        let src = dir.join("src1080.mp4").to_str().unwrap().replace('\\', "/");
        let out = dir.join("out");
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(out.join("hls")).unwrap();
        std::fs::create_dir_all(out.join("hls_mid")).unwrap();
        let o = out.to_str().unwrap().replace('\\', "/");
        let x264 = "preset=veryfast,crf=26";
        let hls_v = format!("g=180,keyint_min=180,sc_threshold=0,{x264}");
        let cases: Vec<(&str, Vec<(&str, String)>)> = vec![
            ("mp4 x264 720p", vec![("o", format!("{o}/x264.mp4")), ("of", "mp4".into()), ("ovc", "libx264".into()), ("ovcopts", x264.into()), ("oac", "aac".into()), ("oacopts", "b=128k".into()), ("vf", "scale=-2:720,format=yuv420p".into())]),
            ("mp4 nvenc 720p", vec![("o", format!("{o}/nvenc.mp4")), ("of", "mp4".into()), ("ovc", "h264_nvenc".into()), ("ovcopts", "preset=p4,cq=26".into()), ("oac", "aac".into()), ("oacopts", "b=128k".into()), ("vf", "scale=-2:720,format=yuv420p".into())]),
            ("mp4 qsv 720p", vec![("o", format!("{o}/qsv.mp4")), ("of", "mp4".into()), ("ovc", "h264_qsv".into()), ("ovcopts", "global_quality=26".into()), ("oac", "aac".into()), ("oacopts", "b=128k".into()), ("vf", "scale=-2:720,format=nv12".into())]),
            ("hls x264 720p", vec![("ofps", "30".into()), ("o", format!("{o}/hls/out.m3u8")), ("of", "hls".into()), ("ofopts", format!("hls_time=6,hls_playlist_type=vod,hls_segment_filename={o}/hls/seg_%05d.ts")), ("ovc", "libx264".into()), ("ovcopts", hls_v.clone()), ("oac", "aac".into()), ("oacopts", "b=128k".into()), ("vf", "scale=-2:720,format=yuv420p".into())]),
            ("hls x264 from 30s", vec![("ofps", "30".into()), ("o", format!("{o}/hls_mid/out.m3u8")), ("of", "hls".into()), ("ofopts", format!("hls_time=6,hls_playlist_type=vod,start_number=5,output_ts_offset=30,hls_segment_filename={o}/hls_mid/seg_%05d.ts")), ("start", "30".into()), ("length", "18".into()), ("ovc", "libx264".into()), ("ovcopts", hls_v), ("oac", "aac".into()), ("oacopts", "b=128k".into()), ("vf", "scale=-2:720,format=yuv420p".into())]),
        ];
        for (name, opts) in cases {
            let t = std::time::Instant::now();
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut o: Vec<(&str, &str)> = vec![("config", "no"), ("terminal", "no")];
                o.extend(opts.iter().map(|(k, v)| (*k, v.as_str())));
                let _ = &o;
                let enc = H::new(&api, &o);
                enc.cmd(&["loadfile", &src]);
                enc.wait_for(MPV_EVENT_END_FILE, 300.0)
            }));
            let secs = t.elapsed().as_secs_f64();
            match r {
                Ok(reason) => println!("SPIKE {name}: end reason {reason} (0=eof, 4=error), {secs:.1}s wall"),
                Err(_) => println!("SPIKE {name}: PANIC after {secs:.1}s"),
            }
        }
    }
}
