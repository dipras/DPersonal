//! Converts a video to HLS segments for the phone, with libmpv's encode mode reading through `vault://`.

use std::ffi::{c_void, CString};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{bail, Context, Result};

use super::ffi::{Api, MpvEventEndFile, MPV_EVENT_END_FILE, MPV_EVENT_SHUTDOWN};
use super::stream::ProbeCtx;
use crate::shared::{Session, Shared};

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
        let options: Vec<(&str, &str)> = options.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let h = api.new_handle(&options)?;
        ProbeCtx::attach(&api, h, shared, Some(sess))?;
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
