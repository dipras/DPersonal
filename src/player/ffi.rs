//! libmpv's C API, loaded at runtime: constants, structs, the function table (`Api`) and the handle
//! (`Inner`) the desktop player shares between threads. Everything unsafe about talking to mpv is here.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
#[cfg(windows)]
use std::path::PathBuf;
use std::sync::Mutex;

#[cfg(windows)]
use anyhow::anyhow;
use anyhow::{bail, Context, Result};
use libloading::Library;

pub(super) const MPV_EVENT_SHUTDOWN: c_int = 1;
pub(super) const MPV_EVENT_END_FILE: c_int = 7;
pub(super) const MPV_EVENT_FILE_LOADED: c_int = 8;
pub(super) const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;
pub(super) const MPV_EVENT_CLIENT_MESSAGE: c_int = 16;
pub(super) const MPV_END_FILE_REASON_ERROR: c_int = 4;
pub(super) const MPV_ERROR_LOADING_FAILED: c_int = -13;
pub(super) const MPV_ERROR_UNSUPPORTED: i64 = -18;
pub(super) const MPV_ERROR_GENERIC: i64 = -20;
const MPV_FORMAT_STRING: c_int = 1;
const MPV_FORMAT_INT64: c_int = 4;
const MPV_FORMAT_NODE_MAP: c_int = 8;
const MPV_FORMAT_BYTE_ARRAY: c_int = 9;

#[repr(C)]
pub(super) struct MpvEvent {
    pub(super) event_id: c_int,
    pub(super) error: c_int,
    pub(super) reply_userdata: u64,
    pub(super) data: *mut c_void,
}

#[repr(C)]
pub(super) struct MpvEventClientMessage {
    pub(super) num_args: c_int,
    pub(super) args: *const *const c_char,
}

#[repr(C)]
pub(super) struct MpvEventEndFile {
    pub(super) reason: c_int,
    pub(super) error: c_int,
}

type ReadFn = unsafe extern "C" fn(*mut c_void, *mut c_char, u64) -> i64;
type SeekFn = unsafe extern "C" fn(*mut c_void, i64) -> i64;
type SizeFn = unsafe extern "C" fn(*mut c_void) -> i64;
type CloseFn = unsafe extern "C" fn(*mut c_void);
type CancelFn = unsafe extern "C" fn(*mut c_void);
pub(super) type OpenFn = unsafe extern "C" fn(*mut c_void, *mut c_char, *mut StreamCbInfo) -> c_int;

#[repr(C)]
pub(super) struct StreamCbInfo {
    pub(super) cookie: *mut c_void,
    pub(super) read_fn: Option<ReadFn>,
    pub(super) seek_fn: Option<SeekFn>,
    pub(super) size_fn: Option<SizeFn>,
    pub(super) close_fn: Option<CloseFn>,
    pub(super) cancel_fn: Option<CancelFn>,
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
pub(super) struct Node {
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

/// A picture as RGB: width, height, data.
pub type Frame = (u32, u32, Vec<u8>);

/// The libmpv functions this app uses.
pub(super) struct Api {
    _lib: Library,
    pub(super) create: unsafe extern "C" fn() -> *mut c_void,
    pub(super) initialize: unsafe extern "C" fn(*mut c_void) -> c_int,
    pub(super) set_option_string: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
    pub(super) command: unsafe extern "C" fn(*mut c_void, *mut *const c_char) -> c_int,
    pub(super) command_ret: unsafe extern "C" fn(*mut c_void, *mut *const c_char, *mut Node) -> c_int,
    pub(super) free_node_contents: unsafe extern "C" fn(*mut Node),
    pub(super) get_property_string: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_char,
    pub(super) free: unsafe extern "C" fn(*mut c_void),
    pub(super) wait_event: unsafe extern "C" fn(*mut c_void, f64) -> *mut MpvEvent,
    pub(super) terminate_destroy: unsafe extern "C" fn(*mut c_void),
    pub(super) stream_cb_add_ro: unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void, OpenFn) -> c_int,
    pub(super) error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    #[cfg(not(windows))]
    pub(super) render: crate::gl_video::RenderApi,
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
    pub(super) fn load() -> Result<Self> {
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

    pub(super) fn err(&self, code: c_int) -> String {
        unsafe { CStr::from_ptr((self.error_string)(code)).to_string_lossy().into_owned() }
    }

    /// A new mpv with these options, initialized. On failure nothing is left behind.
    pub(super) fn new_handle(&self, options: &[(&str, &str)]) -> Result<*mut c_void> {
        #[cfg(not(windows))]
        crate::gl_video::c_numeric_locale();
        let h = unsafe { (self.create)() };
        if h.is_null() {
            bail!("mpv_create failed");
        }
        let set_options = || -> Result<()> {
            for (k, v) in options {
                let (k, v) = (CString::new(*k)?, CString::new(*v)?);
                unsafe { (self.set_option_string)(h, k.as_ptr(), v.as_ptr()) };
            }
            Ok(())
        };
        if let Err(e) = set_options() {
            unsafe { (self.terminate_destroy)(h) };
            return Err(e);
        }
        let rc = unsafe { (self.initialize)(h) };
        if rc < 0 {
            let msg = self.err(rc);
            unsafe { (self.terminate_destroy)(h) };
            bail!("mpv_initialize failed: {msg}");
        }
        Ok(h)
    }

    /// Let mpv open `vault://<id>` through `open`, which is handed `user`. The handle is destroyed if it can't.
    pub(super) fn register_vault(&self, h: *mut c_void, user: *mut c_void, open: OpenFn) -> Result<()> {
        let proto = CString::new("vault").unwrap();
        let rc = unsafe { (self.stream_cb_add_ro)(h, proto.as_ptr(), user, open) };
        if rc < 0 {
            let msg = self.err(rc);
            unsafe { (self.terminate_destroy)(h) };
            bail!("can't register vault:// ({msg})");
        }
        Ok(())
    }

    pub(super) fn get_string(&self, h: *mut c_void, name: &str) -> Option<String> {
        let n = CString::new(name).ok()?;
        unsafe {
            let p = (self.get_property_string)(h, n.as_ptr());
            if p.is_null() {
                return None;
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            (self.free)(p as *mut c_void);
            Some(s)
        }
    }

    /// The current video frame as RGB. Nothing touches disk.
    pub(super) fn screenshot_rgb(&self, h: *mut c_void) -> Option<Frame> {
        let a = [CString::new("screenshot-raw").unwrap(), CString::new("video").unwrap()];
        let mut ptrs = [a[0].as_ptr(), a[1].as_ptr(), std::ptr::null()];
        unsafe {
            let mut node: Node = std::mem::zeroed();
            if (self.command_ret)(h, ptrs.as_mut_ptr(), &mut node) < 0 {
                return None;
            }
            let res = parse_screenshot(&node);
            (self.free_node_contents)(&mut node);
            res
        }
    }
}

unsafe fn parse_screenshot(node: &Node) -> Option<Frame> {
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

/// The player's mpv, shared between the UI thread, the event thread and screenshot jobs.
pub(super) struct Inner {
    pub(super) api: Api,
    pub(super) handle: *mut c_void,
    /// False once the handle is destroyed. Every mpv call holds this lock.
    pub(super) alive: Mutex<bool>,
}

// SAFETY: the libmpv client API is thread-safe, except mpv_wait_event (event thread only)
// and mpv_terminate_destroy (guarded by `alive`).
unsafe impl Send for Inner {}
unsafe impl Sync for Inner {}

impl Inner {
    pub(super) fn command(&self, args: &[&str]) -> Result<()> {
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

    pub(super) fn get_string(&self, name: &str) -> Option<String> {
        let alive = self.alive.lock().unwrap();
        if !*alive {
            return None;
        }
        self.api.get_string(self.handle, name)
    }

    pub(super) fn screenshot_rgb(&self) -> Option<Frame> {
        let alive = self.alive.lock().unwrap();
        if !*alive {
            return None;
        }
        self.api.screenshot_rgb(self.handle)
    }
}
