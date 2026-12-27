//! End-to-end with the real libmpv (skipped if it is missing).

use std::ffi::{c_char, c_int, c_void, CString};
use std::sync::{Arc, Mutex};

use super::ffi::{Api, MpvEventEndFile, MPV_END_FILE_REASON_ERROR, MPV_EVENT_END_FILE, MPV_EVENT_FILE_LOADED};
use super::stream::stream_open;
use super::{Probed, Prober};
use crate::index::{Item, Kind};
use crate::shared::{Session, Shared};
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
        self.api.get_string(self.h, name)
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
    let mkv = include_bytes!("../testdata/subs.mkv");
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

// ---------------------------------------------------------------- Scrubber

/// A test pattern of `size` ("1280x720"), `secs` long, as mp4.
fn encode_sized(api: &Api, dst: &std::path::Path, size: &str, secs: u32) {
    let enc = H::new(api, &[("config", "no"), ("terminal", "no"), ("o", dst.to_str().unwrap()), ("of", "mp4"), ("ovc", "mpeg4")]);
    enc.cmd(&["loadfile", &format!("av://lavfi:testsrc2=duration={secs}:size={size}:rate=25")]);
    enc.wait_for(MPV_EVENT_END_FILE, 60.0);
}

/// The same mp4 with a "turn 90 degrees" display matrix in its track header, like a phone video held upright.
fn turned_90(mp4: &[u8]) -> Vec<u8> {
    let mut out = mp4.to_vec();
    let at = out.windows(4).position(|w| w == b"tkhd").expect("a track header");
    // After the box name: version and flags (4), then the times, track id, duration, and 16 more bytes.
    let times = if out[at + 4] == 1 { 32 } else { 20 };
    let m = at + 4 + 4 + times + 16;
    let matrix: [i32; 9] = [0, 0x0001_0000, 0, -0x0001_0000, 0, 0, 0, 0, 0x4000_0000];
    for (i, v) in matrix.iter().enumerate() {
        out[m + 4 * i..m + 4 * i + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

/// A vault holding one video (the file `mp4`), opened as the desktop's library. Its id.
fn vault_with(dir: &std::path::Path, mp4: &std::path::Path) -> (Arc<Shared>, String) {
    let len = std::fs::metadata(mp4).unwrap().len();
    let vault = Vault::new(dir.join("vault"));
    let (master, mut index) = vault.create("test-password").unwrap();
    let id = crypto::random_id();
    object::encrypt_to(Some(&master), &id, std::fs::File::open(mp4).unwrap(), len, &vault.object_path(&id)).unwrap();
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
    (shared, id)
}

/// Ask a scrubber for a picture and wait for the answer to it.
fn scrub_answer(s: &super::Scrubber, sess: &Arc<Session>, id: &str, at: f64) -> super::scrub::Answer {
    s.ask(sess.clone(), id, at);
    let start = std::time::Instant::now();
    loop {
        if let Some(a) = s.take() {
            if a.id == id {
                return a;
            }
        }
        assert!(start.elapsed().as_secs() < 30, "no answer for {id} at {at}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn the_scrubber_pictures_the_video_at_the_moment_asked() {
    let Ok(api) = Api::load() else {
        eprintln!("libmpv not found, skipping");
        return;
    };
    let dir = std::env::temp_dir().join(format!("dpv-scrub-{}", crypto::random_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mp4 = dir.join("wide.mp4");
    encode_sized(&api, &mp4, "1280x720", 8);
    let (shared, id) = vault_with(&dir, &mp4);
    let sess = shared.session().unwrap();
    let woken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let w = woken.clone();
    let s = super::Scrubber::new(shared.clone(), move || {
        w.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });

    // A picture from the video itself, scaled down by mpv to the preview's height, in the video's shape.
    let early = scrub_answer(&s, &sess, &id, 1.0).picture.expect("a picture at 1 s");
    assert_eq!((early.w, early.h), (640, super::prober::SCRUB_HEIGHT), "16:9, scaled from 1280x720");
    assert_eq!(early.rgb.len(), (early.w * early.h * 3) as usize);
    assert!(s.alive());
    assert!(woken.load(std::sync::atomic::Ordering::SeqCst) >= 1, "the window is told to redraw when a picture is ready");

    // Another moment, another picture; the same moment again, the same picture.
    let late = scrub_answer(&s, &sess, &id, 6.0).picture.expect("a picture at 6 s");
    assert_ne!(early.rgb, late.rgb, "1 s and 6 s of the test pattern look different");
    let again = scrub_answer(&s, &sess, &id, 1.0).picture.unwrap();
    assert_eq!(early.rgb, again.rgb);

    // The end, and past it (or before the start): still a picture.
    for at in [7.99, 8.0, 100.0, -3.0, 0.0] {
        let p = scrub_answer(&s, &sess, &id, at).picture.unwrap_or_else(|| panic!("no picture at {at}"));
        assert_eq!((p.w, p.h), (640, super::prober::SCRUB_HEIGHT), "at {at}");
    }

    // A video that isn't there has no picture, and asking again doesn't hang on it; the real one still works.
    let ghost = crypto::random_id();
    assert!(scrub_answer(&s, &sess, &ghost, 1.0).picture.is_none());
    assert!(scrub_answer(&s, &sess, &ghost, 2.0).picture.is_none());
    assert!(scrub_answer(&s, &sess, &id, 3.0).picture.is_some());

    // Let go of the video (the viewer moved on); asking again opens it afresh.
    s.release();
    assert!(scrub_answer(&s, &sess, &id, 2.0).picture.is_some());

    // The library locked: nothing to read from, so no picture, and no crash.
    shared.lock();
    s.release();
    let stale = scrub_answer(&s, &sess, &id, 4.0);
    assert!(stale.picture.is_none(), "a locked library is not read");
    drop(s);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_newer_question_replaces_one_that_has_not_been_started() {
    let Ok(api) = Api::load() else {
        eprintln!("libmpv not found, skipping");
        return;
    };
    let dir = std::env::temp_dir().join(format!("dpv-scrub-{}", crypto::random_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mp4 = dir.join("wide.mp4");
    encode_sized(&api, &mp4, "640x360", 8);
    let (shared, id) = vault_with(&dir, &mp4);
    let sess = shared.session().unwrap();
    let s = super::Scrubber::new(shared.clone(), || {});
    // The first picture also opens the video; after that each one takes a fraction of a second.
    scrub_answer(&s, &sess, &id, 0.5).picture.expect("a picture");
    // The pointer sweeps the bar: forty questions in a blink.
    let start = std::time::Instant::now();
    for i in 0..40 {
        s.ask(sess.clone(), &id, i as f64 * 0.19);
    }
    let last = 39.0 * 0.19;
    let mut seen = Vec::new();
    loop {
        if let Some(a) = s.take() {
            assert!(a.picture.is_some());
            seen.push(a.at);
            if a.at == last {
                break;
            }
        }
        assert!(start.elapsed().as_secs() < 30, "the last question was never answered; saw {seen:?}");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    // A few were answered on the way, not forty: the older questions were dropped, not queued behind.
    assert!(seen.len() <= 4, "answered {} of 40: {seen:?}", seen.len());
    assert!(start.elapsed().as_secs_f64() < 5.0, "the last answer took {:?}", start.elapsed());
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(s.take().is_none(), "nothing left over once the last question is answered");
    drop(s);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_phone_video_held_upright_is_pictured_upright() {
    let Ok(api) = Api::load() else {
        eprintln!("libmpv not found, skipping");
        return;
    };
    let dir = std::env::temp_dir().join(format!("dpv-scrub-{}", crypto::random_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let wide = dir.join("wide.mp4");
    encode_sized(&api, &wide, "1280x720", 4);
    let turned = dir.join("turned.mp4");
    std::fs::write(&turned, turned_90(&std::fs::read(&wide).unwrap())).unwrap();
    let (shared, id) = vault_with(&dir, &turned);
    let sess = shared.session().unwrap();

    // The library knows it as 720x1280 (portrait), and the picture agrees.
    let Probed::Found(info) = Prober::new(shared.clone()).unwrap().probe(&sess, &id) else { panic!("probe") };
    assert!(info.w < info.h && info.rot != 0, "{}x{} turned {}", info.w, info.h, info.rot);
    let s = super::Scrubber::new(shared.clone(), || {});
    let p = scrub_answer(&s, &sess, &id, 1.0).picture.expect("a picture");
    assert!(p.w < p.h, "{}x{}: upright, not on its side", p.w, p.h);
    assert_eq!((p.w, p.h), (360, 640));
    drop(s);
    let _ = std::fs::remove_dir_all(&dir);
}
