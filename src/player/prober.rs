//! Reads what a video is made of without showing it: size, length, codecs, and pictures from it.

use std::ffi::{c_char, c_void, CString};
use std::sync::Arc;

use anyhow::Result;

use super::ffi::{Api, Frame, MPV_EVENT_END_FILE, MPV_EVENT_FILE_LOADED, MPV_EVENT_PLAYBACK_RESTART, MPV_EVENT_SHUTDOWN};
use super::stream::ProbeCtx;
use crate::index::MediaInfo;
use crate::shared::{Session, Shared};

#[derive(Debug)]
pub enum Probed {
    Found(MediaInfo),
    /// Opened, but nothing usable in it (or it would not open): do not try again.
    Unreadable,
    /// The library locked or the item went away meanwhile: try again later.
    Skipped,
}

/// How tall (in pixels) a picture for the seek bar's preview is made: a few times the card it goes on.
pub const SCRUB_HEIGHT: u32 = 360;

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
    /// A video is open for `frame_at` (see `open`).
    open_file: bool,
}

// SAFETY: the mpv handle is only used through &mut self.
unsafe impl Send for Prober {}

impl Prober {
    pub fn new(shared: Arc<Shared>) -> Result<Self> {
        Self::with_options(shared, &[])
    }

    /// A prober that keeps one video open and pictures it at any moment (`open`, `frame_at`), for the preview
    /// over the seek bar. Pictures come out at most `SCRUB_HEIGHT` high, scaled by mpv before they are copied,
    /// and a seek past the end leaves the last picture up instead of closing the file.
    pub fn for_scrubbing(shared: Arc<Shared>) -> Result<Self> {
        Self::with_options(shared, &[("vf", &format!("scale=-2:{SCRUB_HEIGHT}")), ("keep-open", "yes")])
    }

    fn with_options(shared: Arc<Shared>, extra: &[(&str, &str)]) -> Result<Self> {
        let api = Api::load()?;
        let mut options = vec![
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
        options.extend_from_slice(extra);
        let h = api.new_handle(&options)?;
        let ctx = ProbeCtx::attach(&api, h, shared, None)?;
        Ok(Self { api, h, ctx, open_file: false })
    }

    fn cmd(&self, args: &[&str]) -> bool {
        let cs: Vec<CString> = args.iter().filter_map(|a| CString::new(*a).ok()).collect();
        let mut p: Vec<*const c_char> = cs.iter().map(|c| c.as_ptr()).collect();
        p.push(std::ptr::null());
        unsafe { (self.api.command)(self.h, p.as_mut_ptr()) >= 0 }
    }

    fn prop(&self, name: &str) -> Option<String> {
        self.api.get_string(self.h, name)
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
                pics.thumb = self.grab_frame(if dur > 3.0 { (dur * 0.1).clamp(1.0, 10.0) } else { 0.0 }, 0.2);
            }
            if strip && dur > 0.0 {
                let n = crate::thumbs::STRIP_FRAMES;
                let frames: Vec<Frame> = (0..n).filter_map(|i| self.grab_frame(dur * (i as f64 + 0.5) / n as f64, 0.2)).collect();
                // All or nothing: the strip is cut into equal parts.
                if frames.len() == n {
                    pics.strip = frames;
                }
            }
        }
        self.finish();
        (if info.known() { Probed::Found(info) } else { Probed::Unreadable }, pics)
    }

    /// Open video `id` of `sess`, replacing what was open. Its length in seconds, or None if it would not open.
    pub fn open(&mut self, sess: &Arc<Session>, id: &str) -> Option<f64> {
        self.close();
        *self.ctx.target.lock().unwrap() = Some(sess.clone());
        self.open_file = true;
        if !self.cmd(&["loadfile", &format!("vault://{id}")]) || !self.wait_loaded(10.0) {
            self.close();
            return None;
        }
        self.prop("duration").and_then(|s| s.parse::<f64>().ok()).filter(|d| *d > 0.0)
    }

    /// Let go of the open video, and of the library it was read from.
    pub fn close(&mut self) {
        if std::mem::take(&mut self.open_file) {
            self.finish();
        }
        *self.ctx.target.lock().unwrap() = None;
    }

    /// A picture of the open video near `at` seconds: the keyframe nearest, which is quick to reach.
    pub fn frame_at(&self, at: f64) -> Option<Frame> {
        self.grab_frame(at, 0.01)
    }

    /// A picture of the loaded video at `at` seconds.
    /// `poll` is how long to wait, in seconds, between looks for the picture.
    fn grab_frame(&self, at: f64, poll: f64) -> Option<Frame> {
        if at > 0.0 && self.cmd(&["seek", &format!("{at}"), "absolute+keyframes"]) {
            let start = std::time::Instant::now();
            while start.elapsed().as_secs() < 8 {
                let ev = unsafe { &*(self.api.wait_event)(self.h, 0.2) };
                if ev.event_id == MPV_EVENT_PLAYBACK_RESTART || ev.event_id == MPV_EVENT_END_FILE || ev.event_id == MPV_EVENT_SHUTDOWN {
                    break;
                }
            }
        }
        // The first frame may not be ready yet.
        let start = std::time::Instant::now();
        loop {
            if let Some(frame) = self.api.screenshot_rgb(self.h) {
                return Some(frame);
            }
            if start.elapsed().as_secs_f64() > 2.0 {
                return None;
            }
            unsafe { (self.api.wait_event)(self.h, poll) };
        }
    }
}

impl Drop for Prober {
    fn drop(&mut self) {
        unsafe { (self.api.terminate_destroy)(self.h) };
    }
}
