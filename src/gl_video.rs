//! Video output on Linux: mpv renders into an offscreen texture through its OpenGL render API and
//! the frame is copied into the egui window. Works the same on Wayland and X11 (a foreign child
//! window, as used on Windows, doesn't exist on Wayland).

use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{bail, Result};
use eframe::egui_glow::Painter;
use eframe::glow::{self, HasContext as _};
use eframe::{egui, egui_glow};
use libloading::Library;

use crate::shared::Shared;

const PARAM_API_TYPE: c_int = 1;
const PARAM_OPENGL_INIT_PARAMS: c_int = 2;
const PARAM_OPENGL_FBO: c_int = 3;
const PARAM_FLIP_Y: c_int = 4;
const PARAM_X11_DISPLAY: c_int = 8;
const PARAM_WL_DISPLAY: c_int = 9;
const PARAM_BLOCK_FOR_TARGET_TIME: c_int = 12;
const UPDATE_FRAME: u64 = 1;

#[repr(C)]
pub struct RenderParam {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct GlInitParams {
    get_proc_address: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    ctx: *mut c_void,
    /// Only read by libmpv 1.x.
    extra_exts: *const c_char,
}

#[repr(C)]
struct GlFbo {
    fbo: c_int,
    w: c_int,
    h: c_int,
    internal_format: c_int,
}

/// The render part of libmpv (render.h).
#[derive(Clone, Copy)]
pub struct RenderApi {
    pub create: unsafe extern "C" fn(*mut *mut c_void, *mut c_void, *mut RenderParam) -> c_int,
    pub set_update_callback: unsafe extern "C" fn(*mut c_void, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void),
    pub update: unsafe extern "C" fn(*mut c_void) -> u64,
    pub render: unsafe extern "C" fn(*mut c_void, *mut RenderParam) -> c_int,
    pub free: unsafe extern "C" fn(*mut c_void),
}

/// The window's native display, so mpv can use hardware decoding (VA-API).
#[derive(Clone, Copy)]
pub enum VideoHost {
    X11(*mut c_void),
    Wayland(*mut c_void),
    Other,
}

// ------------------------------------------------------------ GL function lookup

type GetProc = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type GetCurrent = unsafe extern "C" fn() -> *mut c_void;

struct Loader {
    current: GetCurrent,
    get_proc: GetProc,
    _lib: Library,
}

fn loader(lib: &str, current: &[u8], get_proc: &[u8]) -> Option<Loader> {
    // SAFETY: standard EGL/GLX entry points with these signatures.
    unsafe {
        let l = Library::new(lib).ok()?;
        let (c, g) = (*l.get::<GetCurrent>(current).ok()?, *l.get::<GetProc>(get_proc).ok()?);
        Some(Loader { current: c, get_proc: g, _lib: l })
    }
}

/// EGL or GLX, whichever the window uses. None if no GL context is current on this thread.
fn current_loader() -> Option<&'static Loader> {
    static EGL: OnceLock<Option<Loader>> = OnceLock::new();
    static GLX: OnceLock<Option<Loader>> = OnceLock::new();
    let egl = EGL.get_or_init(|| loader("libEGL.so.1", b"eglGetCurrentContext", b"eglGetProcAddress"));
    let is_current = |l: &&Loader| unsafe { !(l.current)().is_null() };
    egl.as_ref().filter(is_current).or_else(|| {
        let glx = GLX.get_or_init(|| loader("libGL.so.1", b"glXGetCurrentContext", b"glXGetProcAddressARB"));
        glx.as_ref().filter(is_current)
    })
}

unsafe extern "C" fn get_proc_address(ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    // `ctx` is the 'static loader chosen in `GlVideo::new`.
    ((*(ctx as *const Loader)).get_proc)(name)
}

unsafe extern "C" fn on_update(ctx: *mut c_void) {
    // A new frame is ready (mpv's thread): repaint the window. No mpv calls allowed here.
    (*(ctx as *const Shared)).notify();
}

// ------------------------------------------------------------ video surface

struct Target {
    fbo: glow::Framebuffer,
    tex: glow::Texture,
    size: [i32; 2],
}

struct State {
    /// mpv_render_context; null once freed.
    ctx: *mut c_void,
    target: Option<Target>,
}

pub struct GlVideo {
    api: RenderApi,
    state: Mutex<State>,
}

// SAFETY: the render context is only used behind the mutex, on the UI thread (where GL is current).
unsafe impl Send for GlVideo {}
unsafe impl Sync for GlVideo {}

impl GlVideo {
    /// Needs the window's GL context to be current. `mpv` must be initialized with vo=libmpv and
    /// outlive the render context: call `free` before shutting it down.
    pub fn new(api: RenderApi, mpv: *mut c_void, host: VideoHost, shared: &Arc<Shared>) -> Result<Self> {
        let Some(loader) = current_loader() else { bail!("no OpenGL context") };
        let mut init = GlInitParams { get_proc_address, ctx: loader as *const Loader as *mut c_void, extra_exts: std::ptr::null() };
        let mut params = vec![
            RenderParam { kind: PARAM_API_TYPE, data: c"opengl".as_ptr() as *mut c_void },
            RenderParam { kind: PARAM_OPENGL_INIT_PARAMS, data: (&mut init as *mut GlInitParams).cast() },
        ];
        match host {
            VideoHost::X11(d) => params.push(RenderParam { kind: PARAM_X11_DISPLAY, data: d }),
            VideoHost::Wayland(d) => params.push(RenderParam { kind: PARAM_WL_DISPLAY, data: d }),
            VideoHost::Other => {}
        }
        params.push(RenderParam { kind: 0, data: std::ptr::null_mut() });
        let mut ctx = std::ptr::null_mut();
        let rc = unsafe { (api.create)(&mut ctx, mpv, params.as_mut_ptr()) };
        if rc < 0 || ctx.is_null() {
            bail!("can't create the video output (mpv error {rc})");
        }
        // Leaked on purpose, like the vault:// stream's: lives for the app's lifetime.
        let user = Arc::into_raw(shared.clone()) as *mut c_void;
        unsafe { (api.set_update_callback)(ctx, Some(on_update), user) };
        Ok(Self { api, state: Mutex::new(State { ctx, target: None }) })
    }

    /// Must run before mpv is destroyed, with the GL context current. Safe to call twice.
    pub fn free(&self) {
        let ctx = std::mem::replace(&mut self.state.lock().unwrap().ctx, std::ptr::null_mut());
        if !ctx.is_null() {
            unsafe {
                (self.api.set_update_callback)(ctx, None, std::ptr::null_mut());
                (self.api.free)(ctx);
            }
        }
    }

    /// egui shape showing the current frame in `rect`.
    pub fn shape(self: &Arc<Self>, rect: egui::Rect) -> egui::Shape {
        let me = self.clone();
        let cb = egui_glow::CallbackFn::new(move |info, painter| {
            let v = info.viewport_in_pixels();
            me.paint(painter, [v.left_px, v.from_bottom_px], [v.width_px, v.height_px]);
        });
        egui::Shape::Callback(egui::PaintCallback { rect, callback: Arc::new(cb) })
    }

    fn paint(&self, painter: &Painter, [x, y]: [i32; 2], size: [i32; 2]) {
        let gl = painter.gl();
        let mut st = self.state.lock().unwrap();
        if st.ctx.is_null() || size[0] <= 0 || size[1] <= 0 {
            return;
        }
        // SAFETY: called by egui while painting, so the GL context is current.
        unsafe {
            let resized = st.target.as_ref().is_none_or(|t| t.size != size);
            if resized {
                if let Some(t) = st.target.take() {
                    gl.delete_framebuffer(t.fbo);
                    gl.delete_texture(t.tex);
                }
                st.target = make_target(gl, size);
            }
            let ctx = st.ctx;
            let Some(t) = &st.target else {
                gl.bind_framebuffer(glow::FRAMEBUFFER, painter.intermediate_fbo());
                return;
            };
            if (self.api.update)(ctx) & UPDATE_FRAME != 0 || resized {
                let mut fbo = GlFbo { fbo: t.fbo.0.get() as c_int, w: size[0], h: size[1], internal_format: glow::RGBA8 as c_int };
                let (mut flip, mut block): (c_int, c_int) = (1, 0);
                let mut params = [
                    RenderParam { kind: PARAM_OPENGL_FBO, data: (&mut fbo as *mut GlFbo).cast() },
                    RenderParam { kind: PARAM_FLIP_Y, data: (&mut flip as *mut c_int).cast() },
                    RenderParam { kind: PARAM_BLOCK_FOR_TARGET_TIME, data: (&mut block as *mut c_int).cast() },
                    RenderParam { kind: 0, data: std::ptr::null_mut() },
                ];
                (self.api.render)(ctx, params.as_mut_ptr());
            }
            gl.disable(glow::SCISSOR_TEST);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(t.fbo));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, painter.intermediate_fbo());
            let [w, h] = size;
            gl.blit_framebuffer(0, 0, w, h, x, y, x + w, y + h, glow::COLOR_BUFFER_BIT, glow::NEAREST);
            gl.bind_framebuffer(glow::FRAMEBUFFER, painter.intermediate_fbo());
            // egui restores the rest of its state after a callback, but expects texture unit 0.
            gl.active_texture(glow::TEXTURE0);
        }
    }
}

unsafe fn make_target(gl: &glow::Context, [w, h]: [i32; 2]) -> Option<Target> {
    let tex = gl.create_texture().ok()?;
    let Ok(fbo) = gl.create_framebuffer() else {
        gl.delete_texture(tex);
        return None;
    };
    gl.active_texture(glow::TEXTURE0);
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    let none = glow::PixelUnpackData::Slice(None);
    gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, w, h, 0, glow::RGBA, glow::UNSIGNED_BYTE, none);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
    gl.bind_texture(glow::TEXTURE_2D, None);
    gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
    gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
    if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
        gl.delete_framebuffer(fbo);
        gl.delete_texture(tex);
        return None;
    }
    Some(Target { fbo, tex, size: [w, h] })
}

/// libmpv file names, newest first.
pub const LIB_NAMES: [&str; 3] = ["libmpv.so.2", "libmpv.so.1", "libmpv.so"];

/// libmpv next to the program, or the system's.
pub fn load_libmpv() -> Result<Library> {
    let beside = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join(LIB_NAMES[0])));
    let bundled = beside.filter(|p| p.is_file()).map(|p| p.into_os_string());
    let names = bundled.into_iter().chain(LIB_NAMES.iter().map(|n| n.into()));
    for name in names {
        // SAFETY: loading libmpv.
        if let Ok(l) = unsafe { Library::new(&name) } {
            return Ok(l);
        }
    }
    bail!("libmpv not found. Install it: libmpv2 (Debian, Ubuntu), mpv-libs (Fedora) or mpv (Arch)")
}

/// mpv refuses to start unless numbers use the C locale (toolkits may have changed it).
pub fn c_numeric_locale() {
    let c: &CStr = c"C";
    unsafe { libc::setlocale(libc::LC_NUMERIC, c.as_ptr()) };
}
