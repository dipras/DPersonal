//! Video for phones in a size their connection can take: converted when asked for, kept for a while.
//!
//! A phone asks for `hls/<item>/<720>/index.m3u8`, then for `0.ts`, `1.ts` ... The playlist follows from
//! the video's length alone. A segment is converted the first time somebody asks for it, starting right
//! there (so seeking works), and then stored. Only what was watched takes room, and what nobody watches
//! for a few days goes again (`sweep`). Private video is stored encrypted, like the video itself.
//!
//! The converting is libmpv's encode mode reading through vault:// (see `player::Encoder`), so nothing
//! plain is written before the encoder; its own output files are plain for a moment, in `tmp/`, until
//! each finished segment is picked up, stored, and deleted.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{bail, Result};

use crate::crypto;
use crate::object;
use crate::player::{EncodeSpec, EncodeState, Encoder, SEG_SECS};
use crate::shared::{Session, Shared};

/// Shorter side of the picture, in pixels.
pub const QUALITIES: [u32; 3] = [1080, 720, 480];

/// A running job stops once it is this many segments ahead of what was asked for (it starts again on demand).
const AHEAD: u32 = 10;
/// A running job this close to a wanted segment will get there soon enough; no need to start another.
const NEAR: u32 = 4;
/// Conversions at the same time. More would only slow each other down.
const MAX_JOBS: usize = 2;
/// How long a failed job is remembered, so a broken video is not retried in a loop.
const FAILED_FOR: Duration = Duration::from_secs(30);
const TOUCH_AFTER: Duration = Duration::from_secs(3600);

pub struct Transcoder {
    dir: PathBuf,
    jobs: Mutex<Vec<Arc<Job>>>,
}

type Key = (bool, String, u32); // private?, item, quality

struct Job {
    key: Key,
    start: u32,
    /// First segment not stored yet.
    next: AtomicU32,
    /// Highest segment asked for.
    want: AtomicU32,
    touched: Mutex<Instant>,
    cancel: AtomicBool,
    done: AtomicBool,
    failed: AtomicBool,
    finished: Mutex<Option<Instant>>,
}

/// What the job needs to know about the video.
#[derive(Clone)]
pub struct Source {
    pub id: String,
    pub w: u32,
    pub h: u32,
    pub fps: f32,
}

pub fn segment_count(dur: f32) -> u32 {
    (dur / SEG_SECS as f32).ceil().max(1.0) as u32
}

pub fn playlist(dur: f32) -> String {
    let count = segment_count(dur);
    let mut out = format!("#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:{SEG_SECS}\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n");
    for n in 0..count {
        let len = if n + 1 == count { (dur - (SEG_SECS * n) as f32).clamp(0.1, SEG_SECS as f32) } else { SEG_SECS as f32 };
        out.push_str(&format!("#EXTINF:{len:.3},\n{n}.ts\n"));
    }
    out.push_str("#EXT-X-ENDLIST\n");
    out
}

impl Transcoder {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, jobs: Mutex::new(Vec::new()) }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn seg_path(&self, sess: &Session, item: &str, q: u32, n: u32) -> PathBuf {
        self.dir.join(if sess.vault.plain { "pub" } else { "priv" }).join(item).join(q.to_string()).join(format!("{n}.seg"))
    }

    /// Stored under its own name, so a segment can't be swapped for another one.
    fn seg_id(item: &str, q: u32, n: u32) -> String {
        format!("hls-{item}-{q}-{n}")
    }

    pub fn has(&self, sess: &Session, item: &str, q: u32, n: u32) -> bool {
        self.seg_path(sess, item, q, n).is_file()
    }

    /// A stored segment; None if there is none (or it can't be read, in which case it is dropped).
    pub fn read(&self, sess: &Session, item: &str, q: u32, n: u32) -> Option<Vec<u8>> {
        let path = self.seg_path(sess, item, q, n);
        if !path.is_file() {
            return None;
        }
        match object::read_all(sess.key(), &Self::seg_id(item, q, n), &path) {
            Ok(b) => {
                touch(&path);
                Some(b)
            }
            Err(_) => {
                let _ = fs::remove_file(&path);
                None
            }
        }
    }

    fn store(&self, sess: &Session, item: &str, q: u32, n: u32, bytes: &[u8]) -> Result<()> {
        let path = self.seg_path(sess, item, q, n);
        if let Some(p) = path.parent() {
            fs::create_dir_all(p)?;
        }
        object::encrypt_to(sess.key(), &Self::seg_id(item, q, n), bytes, bytes.len() as u64, &path)?;
        Ok(())
    }

    /// The conversion of this video at this quality failed a moment ago.
    pub fn failed(&self, sess: &Session, item: &str, q: u32) -> bool {
        let key = (!sess.vault.plain, item.to_string(), q);
        self.jobs.lock().unwrap().iter().any(|j| j.key == key && j.failed.load(Ordering::SeqCst) && j.done.load(Ordering::SeqCst))
    }

    #[allow(dead_code)] // Settings uses these next
    /// Stop every conversion (the library is closing or the cache is cleared).
    pub fn cancel_all(&self) {
        for j in self.jobs.lock().unwrap().iter() {
            j.cancel.store(true, Ordering::SeqCst);
        }
    }

    #[allow(dead_code)]
    /// Delete everything converted so far. Returns (files, bytes).
    pub fn clear(&self) -> (u64, u64) {
        self.cancel_all();
        let before = stats(&self.dir);
        for s in ["pub", "priv"] {
            let _ = fs::remove_dir_all(self.dir.join(s));
        }
        before
    }
}

fn touch(path: &Path) {
    let old = fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    if old.is_some_and(|age| age > TOUCH_AFTER) {
        if let Ok(f) = fs::OpenOptions::new().write(true).open(path) {
            let _ = f.set_modified(SystemTime::now());
        }
    }
}

/// Make sure segment `n` is on its way: a running job that gets there soon, else a new one starting at `n`.
pub fn ensure(st: &Arc<Shared>, sess: &Arc<Session>, src: &Source, q: u32, n: u32) {
    let t = &st.transcoder;
    let key: Key = (!sess.vault.plain, src.id.clone(), q);
    let mut jobs = t.jobs.lock().unwrap();
    jobs.retain(|j| !j.done.load(Ordering::SeqCst) || j.finished.lock().unwrap().is_some_and(|f| f.elapsed() < FAILED_FOR));

    let mut mine = jobs.iter().filter(|j| j.key == key);
    if let Some(j) = mine.clone().find(|j| !j.cancel.load(Ordering::SeqCst) && !j.done.load(Ordering::SeqCst) && j.start <= n && n < j.next.load(Ordering::SeqCst) + NEAR) {
        j.want.fetch_max(n, Ordering::SeqCst);
        *j.touched.lock().unwrap() = Instant::now();
        return;
    }
    if mine.any(|j| j.done.load(Ordering::SeqCst) && j.failed.load(Ordering::SeqCst)) {
        return; // the caller sees `failed`
    }
    // A seek (or the first request): this video's old job is of no use any more.
    for j in jobs.iter().filter(|j| j.key == key) {
        j.cancel.store(true, Ordering::SeqCst);
    }
    let live: Vec<&Arc<Job>> = jobs.iter().filter(|j| !j.done.load(Ordering::SeqCst) && !j.cancel.load(Ordering::SeqCst)).collect();
    if live.len() >= MAX_JOBS {
        if let Some(old) = live.iter().min_by_key(|j| *j.touched.lock().unwrap()) {
            old.cancel.store(true, Ordering::SeqCst);
        }
    }
    let job = Arc::new(Job {
        key,
        start: n,
        next: AtomicU32::new(n),
        want: AtomicU32::new(n),
        touched: Mutex::new(Instant::now()),
        cancel: AtomicBool::new(false),
        done: AtomicBool::new(false),
        failed: AtomicBool::new(false),
        finished: Mutex::new(None),
    });
    jobs.push(job.clone());
    drop(jobs);
    let (st, sess, src) = (st.clone(), sess.clone(), src.clone());
    std::thread::spawn(move || {
        let res = run(&st, &sess, &src, q, &job);
        if let Err(e) = &res {
            eprintln!("transcode {} at {q}p from segment {}: {e:#}", src.id, job.start);
        }
        job.failed.store(res.is_err(), Ordering::SeqCst);
        *job.finished.lock().unwrap() = Some(Instant::now());
        job.done.store(true, Ordering::SeqCst);
    });
}

fn run(st: &Arc<Shared>, sess: &Arc<Session>, src: &Source, q: u32, job: &Job) -> Result<()> {
    let t = &st.transcoder;
    let tmp = t.dir.join("tmp").join(crypto::random_id());
    fs::create_dir_all(&tmp)?;
    let res = (|| -> Result<()> {
        let spec = EncodeSpec { out_dir: tmp.clone(), start_seg: job.start, src_w: src.w, src_h: src.h, src_fps: src.fps, target: q };
        let enc = Encoder::start(st.clone(), sess.clone(), &src.id, &spec)?;
        let mut finished = false;
        loop {
            match enc.poll(0.25) {
                EncodeState::Failed => bail!("the encoder stopped"),
                EncodeState::Eof => finished = true,
                EncodeState::Running => {}
            }
            if finished {
                break;
            }
            ingest(t, sess, &src.id, q, job, &tmp, false)?;
            let ahead = job.next.load(Ordering::SeqCst).saturating_sub(job.want.load(Ordering::SeqCst));
            if job.cancel.load(Ordering::SeqCst) || !st.is_current(sess) || ahead > AHEAD {
                break;
            }
        }
        // The muxer closes its files when the encoder goes: only then is the last segment whole.
        drop(enc);
        ingest(t, sess, &src.id, q, job, &tmp, finished)
    })();
    let _ = fs::remove_dir_all(&tmp);
    res
}

/// Move the finished segments out of the encoder's folder into the cache. `all`: the last one is whole too.
fn ingest(t: &Transcoder, sess: &Session, item: &str, q: u32, job: &Job, tmp: &Path, all: bool) -> Result<()> {
    let mut found: Vec<u32> = fs::read_dir(tmp)?
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_prefix("seg_")?.strip_suffix(".ts")?.parse().ok())
        .collect();
    found.sort_unstable();
    let Some(&last) = found.last() else { return Ok(()) };
    for k in found {
        if k < job.next.load(Ordering::SeqCst) {
            continue;
        }
        if k == last && !all {
            break; // still being written
        }
        let file = tmp.join(format!("seg_{k:05}.ts"));
        let bytes = fs::read(&file)?;
        if !bytes.is_empty() && !t.has(sess, item, q, k) {
            t.store(sess, item, q, k, &bytes)?;
        }
        let _ = fs::remove_file(&file);
        job.next.store(k + 1, Ordering::SeqCst);
    }
    Ok(())
}

// ------------------------------------------------------------------ keeping it small

#[allow(dead_code)]
/// (files, bytes) in the cache.
pub fn stats(dir: &Path) -> (u64, u64) {
    walk(dir).iter().fold((0, 0), |(n, b), f| (n + 1, b + f.size))
}

struct Stored {
    path: PathBuf,
    size: u64,
    used: SystemTime,
    private: bool,
    item: String,
}

fn walk(dir: &Path) -> Vec<Stored> {
    let mut out = Vec::new();
    for (scope, private) in [("pub", false), ("priv", true)] {
        let Ok(items) = fs::read_dir(dir.join(scope)) else { continue };
        for item in items.flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            let Ok(qs) = fs::read_dir(item.path()) else { continue };
            for q in qs.flatten() {
                let Ok(files) = fs::read_dir(q.path()) else { continue };
                for f in files.flatten() {
                    let Ok(m) = f.metadata() else { continue };
                    if m.is_file() {
                        out.push(Stored { path: f.path(), size: m.len(), used: m.modified().unwrap_or(SystemTime::UNIX_EPOCH), private, item: name.clone() });
                    }
                }
            }
        }
    }
    out
}

/// Delete what is too old, what is over the size limit (least recently watched first) and what belongs to
/// a video that is gone. `gone(private, item)` answers the last one. Returns (files, bytes) deleted.
pub fn sweep(dir: &Path, ttl_days: u32, cap_bytes: u64, now: SystemTime, gone: &dyn Fn(bool, &str) -> bool) -> (u64, u64) {
    let mut all = walk(dir);
    let (mut files, mut bytes) = (0u64, 0u64);
    let mut kill = |s: &Stored| {
        if fs::remove_file(&s.path).is_ok() {
            files += 1;
            bytes += s.size;
        }
    };
    let ttl = Duration::from_secs(ttl_days as u64 * 86400);
    all.retain(|s| {
        let old = ttl_days > 0 && now.duration_since(s.used).is_ok_and(|age| age > ttl);
        if old || gone(s.private, &s.item) {
            kill(s);
            false
        } else {
            true
        }
    });
    if cap_bytes > 0 {
        all.sort_by_key(|s| s.used);
        let mut total: u64 = all.iter().map(|s| s.size).sum();
        for s in &all {
            if total <= cap_bytes {
                break;
            }
            kill(s);
            total -= s.size;
        }
    }
    // Folders left empty.
    for scope in ["pub", "priv"] {
        let Ok(items) = fs::read_dir(dir.join(scope)) else { continue };
        for item in items.flatten() {
            if let Ok(qs) = fs::read_dir(item.path()) {
                for q in qs.flatten() {
                    let _ = fs::remove_dir(q.path()); // only works when empty
                }
            }
            let _ = fs::remove_dir(item.path());
        }
    }
    (files, bytes)
}

/// Old conversions go on their own: at start, then every hour.
pub fn spawn_sweeper(st: Arc<Shared>) {
    // A crash can leave the encoder's plain output behind; nothing runs yet, so it is all leftovers.
    let _ = fs::remove_dir_all(st.transcoder.dir().join("tmp"));
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(30));
        sweep_now(&st);
        std::thread::sleep(Duration::from_secs(3600));
    });
}

pub fn sweep_now(st: &Shared) -> (u64, u64) {
    let (ttl, cap) = {
        let c = st.config.lock().unwrap();
        (c.transcode_ttl_days, c.transcode_cap_mb.saturating_mul(1024 * 1024))
    };
    let (public, private) = (st.public(), st.private());
    let gone = |is_private: bool, item: &str| {
        // A locked vault can't say: leave its files alone.
        match if is_private { &private } else { &public } {
            Some(s) => s.find(item).is_none(),
            None => false,
        }
    };
    sweep(st.transcoder.dir(), ttl, cap, SystemTime::now(), &gone)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_covers_the_whole_video() {
        let p = playlist(13.0);
        assert!(p.contains("#EXTINF:6.000,\n0.ts"));
        assert!(p.contains("#EXTINF:6.000,\n1.ts"));
        assert!(p.contains("#EXTINF:1.000,\n2.ts"));
        assert!(!p.contains("3.ts"));
        assert!(p.ends_with("#EXT-X-ENDLIST\n"));
        assert_eq!(segment_count(12.0), 2);
        assert_eq!(segment_count(12.1), 3);
        assert_eq!(segment_count(0.5), 1);
    }

    fn put(dir: &Path, scope: &str, item: &str, n: u32, size: usize, age_days: u64, now: SystemTime) -> PathBuf {
        let p = dir.join(scope).join(item).join("720").join(format!("{n}.seg"));
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, vec![0u8; size]).unwrap();
        let f = fs::OpenOptions::new().write(true).open(&p).unwrap();
        f.set_modified(now - Duration::from_secs(age_days * 86400)).unwrap();
        p
    }

    #[test]
    fn sweep_drops_old_oversized_and_orphaned() {
        let dir = std::env::temp_dir().join(format!("dpv-sweep-{}", crypto::random_id()));
        let now = SystemTime::now();
        let fresh = put(&dir, "pub", "a", 0, 1000, 2, now);
        let old = put(&dir, "pub", "a", 1, 1000, 9, now);
        let orphan = put(&dir, "pub", "gone", 0, 1000, 0, now);
        let locked = put(&dir, "priv", "p", 0, 1000, 1, now);
        let gone = |private: bool, item: &str| !private && item == "gone";

        let (files, bytes) = sweep(&dir, 7, 0, now, &gone);
        assert_eq!((files, bytes), (2, 2000));
        assert!(fresh.exists() && locked.exists());
        assert!(!old.exists() && !orphan.exists());
        assert!(!dir.join("pub").join("gone").exists(), "empty folders go too");

        // Over the limit: the least recently used goes first (4000 B, limit 2500 B).
        let newest = put(&dir, "pub", "b", 0, 1000, 0, now);
        let older = put(&dir, "pub", "b", 1, 1000, 3, now);
        let (files, _) = sweep(&dir, 7, 2500, now, &gone);
        assert_eq!(files, 2);
        assert!(!older.exists() && !fresh.exists());
        assert!(newest.exists() && locked.exists());
        assert_eq!(stats(&dir), (2, 2000));

        // ttl 0: only the size limit and orphans apply.
        let ancient = put(&dir, "pub", "c", 0, 10, 400, now);
        sweep(&dir, 0, 0, now, &gone);
        assert!(ancient.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn private_segments_are_encrypted_at_rest_and_tied_to_their_name() {
        use crate::vault::Vault;
        let dir = std::env::temp_dir().join(format!("dpv-seg-{}", crypto::random_id()));
        let vault = Vault::new(dir.join("v"));
        let (master, index) = vault.create("pw").unwrap();
        let sess = Session { vault, master, index: Mutex::new(index), subs: Default::default() };
        let t = Transcoder::new(dir.join("cache"));
        let bytes = b"plain segment bytes, easy to spot in a file".to_vec();
        t.store(&sess, "item", 720, 3, &bytes).unwrap();
        let raw = fs::read(t.seg_path(&sess, "item", 720, 3)).unwrap();
        assert!(!raw.windows(13).any(|w| w == b"plain segment"), "encrypted on disk");
        assert_eq!(t.read(&sess, "item", 720, 3), Some(bytes));
        // The same file under another segment's name is not accepted.
        let other = t.seg_path(&sess, "item", 720, 4);
        fs::copy(t.seg_path(&sess, "item", 720, 3), &other).unwrap();
        assert_eq!(t.read(&sess, "item", 720, 4), None);
        assert!(!other.exists(), "and it is dropped");
        let _ = fs::remove_dir_all(&dir);
    }
}
