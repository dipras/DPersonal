//! Video player on libmpv, loaded at runtime (libmpv-2.dll / libmpv.so.2).
//!
//! - Windows: mpv renders into a child HWND inside the app window (`wid`).
//!   Linux: into a texture drawn by egui (see `gl_video`).
//! - Media is read through a custom `vault://<id>` stream: chunks are decrypted in memory
//!   on demand. No plaintext on disk, no network port.
//!
//! mpv is used four ways. `Player` (here) shows a video; `Prober` reads what a video is made of;
//! `Scrubber` pictures it at any moment for the seek bar's preview; `Encoder` converts it for the phone.
//! `ffi` is libmpv itself and `stream` is `vault://`.

mod encoder;
mod ffi;
mod prober;
mod scrub;
mod stream;
#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::cursor_pos;

#[cfg(test)]
pub mod tests;

pub use encoder::{EncodeSpec, EncodeState, Encoder, SEG_SECS};
pub use prober::{Probed, Prober};
pub use scrub::Scrubber;

use std::ffi::{c_void, CStr};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

use anyhow::Result;

use ffi::{
    Api, Frame, Inner, MpvEventClientMessage, MpvEventEndFile, MPV_END_FILE_REASON_ERROR, MPV_EVENT_CLIENT_MESSAGE, MPV_EVENT_END_FILE,
    MPV_EVENT_FILE_LOADED, MPV_EVENT_SHUTDOWN,
};
use stream::stream_open;

use crate::shared::Shared;

/// Handle usable from other threads (e.g. grabbing a thumbnail).
#[derive(Clone)]
pub struct PlayerHandle(Arc<Inner>);

impl PlayerHandle {
    pub fn screenshot_rgb(&self) -> Option<Frame> {
        self.0.screenshot_rgb()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlayerEvent {
    Close,
    Next,
    Prev,
    Fullscreen,
    /// A mouse button on the video (Windows: mpv's window gets the clicks), and whether it was the
    /// second of a double click.
    Mouse(MouseButton, bool),
    /// A key pressed in mpv's window (Windows), which does something else on a poster.
    Key(VideoKey),
    /// A notch of the wheel on the video (Windows): 1 up, -1 down.
    Wheel(i8),
    FileLoaded,
    EndFileError,
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VideoKey {
    Space,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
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
    /// The holes cut out of the video window now, and the size of the window they were cut for.
    #[cfg(windows)]
    cut: (Vec<[i32; 4]>, [i32; 2]),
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
            anyhow::bail!("can't create video window");
        }
        #[cfg(windows)]
        let output = ("wid", child.to_string());
        #[cfg(not(windows))]
        let output = ("vo", "libmpv".to_string());
        let handle = api.new_handle(&[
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
        ])?;

        // Register vault://. The Shared pointer is leaked on purpose (lives for the app's lifetime).
        let notifier = shared.clone();
        let user = Arc::into_raw(shared) as *mut c_void;
        api.register_vault(handle, user, stream_open)?;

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
            // What these do is up to the app. A double click sends the single one twice as well.
            ("MBTN_LEFT", "script-message dp-click-left"),
            ("MBTN_RIGHT", "script-message dp-click-right"),
            ("MBTN_LEFT_DBL", "script-message dp-double-left"),
            ("MBTN_RIGHT_DBL", "script-message dp-double-right"),
            ("MBTN_BACK", "script-message dp-prev"),
            ("MBTN_FORWARD", "script-message dp-next"),
            ("MBTN_MID", "script-message dp-click-middle"),
            ("MBTN_MID_DBL", "script-message dp-double-middle"),
            ("WHEEL_UP", "script-message dp-wheel-up"),
            ("WHEEL_DOWN", "script-message dp-wheel-down"),
            ("SPACE", "script-message dp-space"),
            ("LEFT", "script-message dp-left"),
            ("RIGHT", "script-message dp-right"),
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
            #[cfg(windows)]
            cut: Default::default(),
            #[cfg(not(windows))]
            video,
            events: rx,
        })
    }

    pub fn handle(&self) -> PlayerHandle {
        PlayerHandle(self.inner.clone())
    }

    /// Open a video, from `start` seconds if given, playing or `paused` on that frame.
    pub fn load(&self, item_id: &str, start: Option<u32>, paused: bool) -> Result<()> {
        // An option, not a seek afterwards: the first frame shown is the right one.
        let _ = self.inner.command(&["set", "start", &start.map_or("none".into(), |s| s.to_string())]);
        self.inner.command(&["loadfile", &format!("vault://{item_id}"), "replace"])?;
        let _ = self.inner.command(&["set", "pause", if paused { "yes" } else { "no" }]);
        self.clear_text();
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
        let _ = self.inner.command(&["set", "volume", &format!("{:.1}", v.clamp(0.0, 130.0))]);
        let _ = self.inner.command(&["set", "mute", "no"]);
    }

    /// One frame of "-10 s" or "+10 s" on the side that was double clicked, `t` of the way (0 to 1) through
    /// its animation: it fades in growing, drifts towards the edge and fades out. Drawn by mpv, so it is over
    /// the video on Windows too. mpv's own text doesn't animate, so call this every frame.
    pub fn show_jump(&self, secs: f64, t: f64) {
        let ease = 1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3);
        let shown = (t / 0.15).min((1.0 - t) / 0.35).clamp(0.0, 1.0);
        let alpha = (255.0 * (1.0 - shown)).round() as u8;
        let size = 28.0 + 8.0 * (t / 0.25).min(1.0);
        // The distance from the edge, as the width of a space that isn't trimmed (\h).
        let gap = format!("{{\\fscx{:.0}}}{}{{\\fscx100}}", 130.0 - 40.0 * ease, "\\h".repeat(8));
        // ASS: an4 is middle left, an6 middle right.
        let (side, before, after) = if secs < 0.0 { (4, gap.as_str(), "") } else { (6, "", gap.as_str()) };
        let text = format!("${{osd-ass-cc/0}}{{\\an{side}\\fs{size:.1}\\b1\\bord2\\shad0\\alpha&H{alpha:02X}&}}{before}{secs:+} s{after}");
        let _ = self.inner.command(&["expand-properties", "show-text", &text, "200"]);
    }

    pub fn set_paused(&self, paused: bool) {
        let _ = self.inner.command(&["set", "pause", if paused { "yes" } else { "no" }]);
    }

    /// The play sign in the middle of a video that isn't started, until `clear_text`. Drawn by mpv, so it
    /// is over the video on Windows too.
    pub fn show_play_sign(&self) {
        // A ring (its inner circle runs the other way, which leaves a hole) and a triangle.
        let ring = "m 60 0 b 93 0 120 27 120 60 b 120 93 93 120 60 120 b 27 120 0 93 0 60 b 0 27 27 0 60 0 \
                    m 60 8 b 31 8 8 31 8 60 b 8 89 31 112 60 112 b 89 112 112 89 112 60 b 112 31 89 8 60 8";
        let text = format!("${{osd-ass-cc/0}}{{\\an5\\bord3\\shad0\\fscx55\\fscy55\\p1}}{ring} m 46 34 l 90 60 46 86");
        let _ = self.inner.command(&["expand-properties", "show-text", &text, "1000000000"]);
    }

    pub fn clear_text(&self) {
        let _ = self.inner.command(&["show-text", "", "0"]);
    }

    pub fn speed(&self) -> f64 {
        self.inner.get_string("speed").and_then(|v| v.parse().ok()).unwrap_or(1.0)
    }

    pub fn set_speed(&self, speed: f64) {
        let _ = self.inner.command(&["set", "speed", &format!("{speed}")]);
    }

    pub fn repeats(&self) -> bool {
        self.inner.get_string("loop-file").is_some_and(|v| v != "no")
    }

    pub fn set_repeat(&self, on: bool) {
        let _ = self.inner.command(&["set", "loop-file", if on { "inf" } else { "no" }]);
    }

    /// Where the pointer is in the app window (physical pixels), while it is over the video window.
    #[cfg(windows)]
    pub fn pointer(&self) -> [i32; 2] {
        let [x, y] = win::client_pos(self.child);
        [self.last_rect[0] + x, self.last_rect[1] + y]
    }

    /// Where across the video window the pointer is: 0 at its left edge, 1 at its right.
    #[cfg(windows)]
    pub fn pointer_share(&self) -> f64 {
        win::client_pos(self.child)[0] as f64 / self.last_rect[2].max(1) as f64
    }

    /// A short note over the picture, as VLC shows for the volume.
    pub fn show_text(&self, text: &str) {
        let _ = self.inner.command(&["show-text", text, "1000"]);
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

    /// Let the app draw over the playing video: cut holes, physical-pixel rects in the window like `set_rect`'s,
    /// out of it; none closes them. The video goes on around a hole, where hiding it altogether (as for a
    /// menu) would blank it. Call after `set_rect`. (Linux: the video is part of the UI, nothing to cut.)
    pub fn set_cutouts(&mut self, holes: &[[i32; 4]]) {
        #[cfg(windows)]
        {
            let rel: Vec<_> = holes.iter().filter(|_| self.visible).filter_map(|&h| hole_in(self.last_rect, h)).collect();
            let size = if rel.is_empty() { [0, 0] } else { [self.last_rect[2], self.last_rect[3]] };
            if (&rel, size) != (&self.cut.0, self.cut.1) {
                win::cut_holes(self.child, size, &rel);
                self.cut = (rel, size);
            }
        }
        #[cfg(not(windows))]
        let _ = holes;
    }
}

/// The part of `hole` inside the `video` rect (both `[x, y, width, height]` in the window), as `[x, y, width, height]`
/// from the video's own top-left corner. None if they don't overlap.
#[cfg_attr(not(windows), allow(dead_code))]
fn hole_in(video: [i32; 4], hole: [i32; 4]) -> Option<[i32; 4]> {
    let (x0, y0) = (hole[0].max(video[0]), hole[1].max(video[1]));
    let (x1, y1) = ((hole[0] + hole[2]).min(video[0] + video[2]), (hole[1] + hole[3]).min(video[1] + video[3]));
    (x1 > x0 && y1 > y0).then_some([x0 - video[0], y0 - video[1], x1 - x0, y1 - y0])
}

#[cfg(test)]
mod hole_tests {
    use super::hole_in;

    #[test]
    fn hole_is_given_from_the_videos_corner() {
        // Video at (0, 40), 1000 x 600; a hole inside it.
        assert_eq!(hole_in([0, 40, 1000, 600], [300, 400, 150, 170]), Some([300, 360, 150, 170]));
        assert_eq!(hole_in([10, 40, 1000, 600], [310, 400, 150, 170]), Some([300, 360, 150, 170]));
    }

    #[test]
    fn hole_is_trimmed_to_the_video() {
        let video = [0, 40, 1000, 600];
        // Pokes out over the left edge, the top and the bottom.
        assert_eq!(hole_in(video, [-20, 30, 100, 100]), Some([0, 0, 80, 90]));
        assert_eq!(hole_in(video, [900, 600, 200, 200]), Some([900, 560, 100, 40]));
    }

    #[test]
    fn hole_outside_the_video_is_nothing() {
        let video = [0, 40, 1000, 600];
        assert_eq!(hole_in(video, [100, 700, 50, 50]), None, "over the controls below");
        assert_eq!(hole_in(video, [1000, 100, 50, 50]), None, "touching only the edge");
        assert_eq!(hole_in(video, [100, 100, 0, 50]), None, "empty");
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
                        "dp-space" => Some(PlayerEvent::Key(VideoKey::Space)),
                        "dp-left" => Some(PlayerEvent::Key(VideoKey::Left)),
                        "dp-right" => Some(PlayerEvent::Key(VideoKey::Right)),
                        "dp-wheel-up" => Some(PlayerEvent::Wheel(1)),
                        "dp-wheel-down" => Some(PlayerEvent::Wheel(-1)),
                        "dp-click-left" => Some(PlayerEvent::Mouse(MouseButton::Left, false)),
                        "dp-click-middle" => Some(PlayerEvent::Mouse(MouseButton::Middle, false)),
                        "dp-click-right" => Some(PlayerEvent::Mouse(MouseButton::Right, false)),
                        "dp-double-left" => Some(PlayerEvent::Mouse(MouseButton::Left, true)),
                        "dp-double-middle" => Some(PlayerEvent::Mouse(MouseButton::Middle, true)),
                        "dp-double-right" => Some(PlayerEvent::Mouse(MouseButton::Right, true)),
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
