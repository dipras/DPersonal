//! Import picked/dropped files and folders: encrypt, verify (decrypt + compare hash),
//! thumbnail, index, optionally delete the original.
//!
//! Album rules:
//!   file                → the target album (current album, or Unsorted)
//!   folder              → media directly inside goes to an album named after the folder
//!   folder/child/...    → each child folder becomes its own album (deeper levels merge into it)
//! Subtitle files go to the video with the same name ("Film.mkv" + "Film.en.srt"), after the videos are in.

use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use anyhow::{anyhow, bail, Result};
use zeroize::Zeroizing;

use crate::archive;
use crate::crypto;
use crate::index::{Item, Kind, MediaInfo};
use crate::media;
use crate::object;
use crate::shared::{now, Session, Shared};
use crate::subs;
use crate::thumbs;

#[derive(Clone, Default, Debug)]
pub struct Progress {
    /// Header text instead of "Importing n of m" (used when adding a game).
    pub title: String,
    /// Files.
    pub total: usize,
    pub done: usize,
    /// Current file: "Encrypting" / "Verifying" / "Thumbnail".
    pub phase: &'static str,
    pub file_size: u64,
    /// Work on the current file, 0..=2*file_size (encrypt pass + verify pass).
    pub file_work: u64,
    /// Bytes of all files / of finished files.
    pub bytes_total: u64,
    pub bytes_done: u64,
    pub started: Option<Instant>,
    pub imported: usize,
    pub duplicates: usize,
    pub current: String,
    pub errors: Vec<String>,
    pub finished: bool,
}

impl Progress {
    /// Plaintext bytes processed overall (each file counts once).
    pub fn processed(&self) -> u64 {
        self.bytes_done + self.file_work / 2
    }

    /// Everything, 0..1.
    pub fn total_fraction(&self) -> f32 {
        if self.bytes_total == 0 {
            return if self.total == 0 { 0.0 } else { self.done as f32 / self.total as f32 };
        }
        ((2 * self.bytes_done + self.file_work) as f64 / (2 * self.bytes_total) as f64).min(1.0) as f32
    }

    /// Bytes per second since the start.
    pub fn speed(&self) -> Option<f64> {
        let secs = self.started?.elapsed().as_secs_f64();
        (secs > 1.0).then(|| self.processed() as f64 / secs)
    }

    /// Seconds left, from the average speed.
    pub fn eta(&self) -> Option<f64> {
        let s = self.speed()?;
        (s > 0.0).then(|| self.bytes_total.saturating_sub(self.processed()) as f64 / s)
    }
}

/// Counts bytes read, for progress.
pub(crate) struct Counting<R, F> {
    pub inner: R,
    pub n: u64,
    pub on_read: F,
}

impl<R: Read, F: FnMut(u64)> Read for Counting<R, F> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let k = self.inner.read(buf)?;
        self.n += k as u64;
        (self.on_read)(self.n);
        Ok(k)
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Dest {
    /// Existing album id; None = Unsorted.
    Album(Option<String>),
    /// Album by name, created if missing.
    Named(String),
}

/// Expand picked/dropped paths into (file, destination).
pub fn plan(paths: &[PathBuf], target: Option<String>) -> Vec<(PathBuf, Dest)> {
    plan_files(paths, target, &|p| media::classify(p).is_some())
}

fn plan_files(paths: &[PathBuf], target: Option<String>, wanted: &dyn Fn(&Path) -> bool) -> Vec<(PathBuf, Dest)> {
    let mut out = Vec::new();
    for p in paths {
        if p.is_dir() {
            let name = folder_name(p);
            for (f, sub) in scan_dir(p, wanted) {
                let dest = match sub {
                    Some(child) => Dest::Named(child),
                    None => Dest::Named(name.clone()),
                };
                out.push((f, dest));
            }
        } else if p.is_file() && wanted(p) {
            out.push((p.clone(), Dest::Album(target.clone())));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.dedup_by(|a, b| a.0 == b.0);
    out
}

fn folder_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().trim().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Untitled".into())
}

/// Wanted files under `root`, with the name of the top-level child folder it lives in (None = directly in root).
fn scan_dir(root: &Path, wanted: &dyn Fn(&Path) -> bool) -> Vec<(PathBuf, Option<String>)> {
    let mut out = Vec::new();
    walk(root, None, wanted, &mut out);
    out
}

fn walk(dir: &Path, child: Option<&str>, wanted: &dyn Fn(&Path) -> bool, out: &mut Vec<(PathBuf, Option<String>)>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let p = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            let name = child.map(str::to_string).unwrap_or_else(|| folder_name(&p));
            walk(&p, Some(&name), wanted, out);
        } else if ft.is_file() && wanted(&p) {
            out.push((p, child.map(str::to_string)));
        }
    }
}

fn publish(st: &Shared, p: &Progress) {
    *st.progress.lock().unwrap() = Some(p.clone());
    st.notify();
}

/// Run on its own thread. Caller must set `st.importing` first.
pub fn run(st: Arc<Shared>, paths: Vec<PathBuf>, target: Option<String>) {
    let mut p = Progress::default();
    match st.session() {
        Some(sess) => {
            let delete = st.config.lock().unwrap().delete_after_import;
            import_all(&st, &sess, &paths, target, delete, true, &mut p, &|p| publish(&st, p))
        }
        None => p.errors.push("Vault is locked".into()),
    }
    p.finished = true;
    p.current.clear();
    st.importing.store(false, Ordering::SeqCst);
    publish(&st, &p);
    st.bump_index();
}

/// One unit of work: a loose media file, or an archive (all its media go to one album).
enum Unit {
    File(PathBuf, Dest, u64),
    Archive(PathBuf, Vec<archive::Entry>, Option<Zeroizing<String>>),
    Sub(PathBuf, Dest, u64),
}

/// Store a subtitle file with the video it is named after: in `dest`, else anywhere. Ok(true) if it was already there.
fn attach_sub(sess: &Session, name: &str, data: &[u8], dest: &Dest) -> Result<bool> {
    let id = {
        let idx = sess.index.lock().unwrap();
        let album = match dest {
            Dest::Album(a) => Some(a.clone()),
            Dest::Named(n) => idx.album_by_name(n).map(|a| Some(a.id.clone())),
        };
        let all: Vec<&Item> = idx.items.iter().filter(|i| i.kind == Kind::Video && subs::matches(&i.name, name)).collect();
        let here: Vec<&Item> = all.iter().copied().filter(|i| album.as_ref() == Some(&i.album)).collect();
        let found = if here.is_empty() { all } else { here };
        // "Film 2.srt" fits "Film 2.mkv" better than "Film.mkv".
        let stem = |i: &Item| Path::new(&i.name).file_stem().map_or(0, |s| s.len());
        let best = found.iter().map(|i| stem(i)).max().ok_or_else(|| anyhow!("no video with this name; add it from the video's CC menu"))?;
        let mut best = found.into_iter().filter(|i| stem(i) == best);
        match (best.next(), best.next()) {
            (Some(i), None) => i.id.clone(),
            _ => bail!("several videos have this name; add it from the video's CC menu"),
        }
    };
    Ok(sess.add_sub(&id, name, data)?.is_none())
}

/// Import into `sess`. `out` receives progress updates (at most ~10×/s per file).
pub(crate) fn import_all(
    st: &Shared,
    sess: &Arc<Session>,
    paths: &[PathBuf],
    target: Option<String>,
    delete: bool,
    ask_passwords: bool,
    p: &mut Progress,
    out: &dyn Fn(&Progress),
) {
    out(p);
    let sub_target = target.clone();
    let mut units: Vec<Unit> =
        plan(paths, target).into_iter().map(|(f, d)| { let s = fs::metadata(&f).map(|m| m.len()).unwrap_or(0); Unit::File(f, d, s) }).collect();
    for a in archive::find(paths) {
        let mut password: Option<Zeroizing<String>> = None;
        loop {
            match archive::list(&a, password.as_deref().map(String::as_str)) {
                Ok(entries) if entries.is_empty() => p.errors.push(format!("{}: no media inside", file_name(&a))),
                Ok(entries) => units.push(Unit::Archive(a, entries, password)),
                Err(e) => match archive::password_error(&e) {
                    // The window asks; None = skipped (or nobody to ask, e.g. an upload from a phone).
                    Some(pe) if ask_passwords => match st.ask_password(&file_name(&a), pe.wrong) {
                        Some(pw) => {
                            password = Some(Zeroizing::new(pw));
                            continue;
                        }
                        None => p.errors.push(format!("{}: skipped, no password", file_name(&a))),
                    },
                    Some(pe) if pe.wrong => p.errors.push(format!("{}: wrong password", file_name(&a))),
                    Some(_) => p.errors.push(format!("{}: password-protected. Import it on the computer to enter the password.", file_name(&a))),
                    None => p.errors.push(format!("{}: {e:#}", file_name(&a))),
                },
            }
            break;
        }
    }
    // Last, when their videos are in.
    for (f, d) in plan_files(paths, sub_target, &subs::is_sub) {
        let size = fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
        units.push(Unit::Sub(f, d, size));
    }
    for u in &units {
        match u {
            Unit::File(_, _, size) | Unit::Sub(_, _, size) => {
                p.total += 1;
                p.bytes_total += size;
            }
            Unit::Archive(_, entries, _) => {
                p.total += entries.len();
                p.bytes_total += entries.iter().map(|e| e.size).sum::<u64>();
            }
        }
    }
    p.started = Some(Instant::now());
    out(p);
    let tmp_dir = sess.vault.root.join(".tmp");

    for unit in units {
        if !st.is_current(sess) {
            p.errors.push("Vault locked, import stopped".into());
            break;
        }
        match unit {
            Unit::File(path, dest, size) => {
                let name = file_name(&path);
                let modified = mtime(&path);
                let res = step(st, p, out, &name, size, |report| {
                    let (kind, mime) = media::classify(&path).ok_or_else(|| anyhow!("not a media file"))?;
                    let src = BufReader::with_capacity(1 << 20, File::open(&path)?);
                    import_reader(sess, src, size, &name, kind, mime, modified, &dest, report)
                });
                if res.is_ok() && delete {
                    if let Err(e) = fs::remove_file(&path) {
                        p.errors.push(format!("{name}: imported, but original not deleted ({e})"));
                    }
                }
            }
            Unit::Sub(path, dest, size) => {
                let name = file_name(&path);
                let res = step(st, p, out, &name, size, |_| {
                    if size > subs::MAX_SIZE {
                        bail!("too big for a subtitle file");
                    }
                    attach_sub(sess, &name, &fs::read(&path)?, &dest)
                });
                if res.is_ok() && delete {
                    if let Err(e) = fs::remove_file(&path) {
                        p.errors.push(format!("{name}: imported, but original not deleted ({e})"));
                    }
                }
            }
            Unit::Archive(path, entries, password) => {
                let arc_name = file_name(&path);
                let dest = Dest::Named(archive::album_name(&path));
                let modified = mtime(&path);
                let mut failed = 0usize;
                // Subtitles wait until their videos are in.
                let mut waiting: Vec<(String, Result<Vec<u8>>)> = Vec::new();
                let res = archive::for_each(&path, &entries, &tmp_dir, password.as_deref().map(String::as_str), |e, reader| {
                    if !st.is_current(sess) {
                        failed += 1;
                        return;
                    }
                    if subs::is_sub(Path::new(&e.name)) {
                        let read = |r: &mut dyn Read| -> Result<Vec<u8>> {
                            let mut data = Vec::new();
                            r.take(subs::MAX_SIZE + 1).read_to_end(&mut data)?;
                            Ok(data)
                        };
                        waiting.push((e.name.clone(), reader.and_then(read)));
                        return;
                    }
                    let label = format!("{arc_name} › {}", e.name);
                    let r = step(st, p, out, &label, e.size, |report| {
                        let mut reader = reader?;
                        let (kind, mime) = media::classify(Path::new(&e.name)).ok_or_else(|| anyhow!("not a media file"))?;
                        report("Extracting", 0);
                        import_reader(sess, &mut reader, e.size, &e.name, kind, mime, modified, &dest, report)
                    });
                    if r.is_err() {
                        failed += 1;
                    }
                });
                if let Err(e) = res {
                    p.errors.push(format!("{arc_name}: {e:#}"));
                    failed += 1;
                }
                for (name, data) in waiting {
                    let label = format!("{arc_name} › {name}");
                    let size = data.as_ref().map_or(0, |d| d.len() as u64);
                    if step(st, p, out, &label, size, |_| attach_sub(sess, &name, &data?, &dest)).is_err() {
                        failed += 1;
                    }
                }
                // Delete the archive only if everything in it made it into the vault.
                if delete && failed == 0 && !archive::is_multipart(&path) {
                    if let Err(e) = fs::remove_file(&path) {
                        p.errors.push(format!("{arc_name}: imported, but original not deleted ({e})"));
                    }
                }
            }
        }
    }
    let _ = fs::remove_dir(&tmp_dir); // only if empty

    if delete {
        for dir in paths.iter().filter(|d| d.is_dir()) {
            remove_empty_dirs(dir);
            let _ = fs::remove_dir(dir); // only if empty
        }
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

fn mtime(p: &Path) -> u64 {
    fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Import one item with progress; updates the counters. Returns the result (Ok(dup)).
fn step(
    st: &Shared,
    p: &mut Progress,
    out: &dyn Fn(&Progress),
    label: &str,
    size: u64,
    f: impl FnOnce(&mut dyn FnMut(&'static str, u64)) -> Result<bool>,
) -> Result<bool> {
    p.current = label.to_string();
    p.file_size = size;
    p.file_work = 0;
    p.phase = "Encrypting";
    out(p);

    // Publish at most ~10×/s.
    let mut last = Instant::now();
    let res = {
        let mut report = |phase: &'static str, work: u64| {
            p.phase = phase;
            p.file_work = work.min(2 * p.file_size);
            if last.elapsed() >= Duration::from_millis(100) {
                last = Instant::now();
                out(p);
            }
        };
        f(&mut report)
    };
    p.bytes_done += size;
    p.file_work = 0;
    p.file_size = 0;
    p.phase = "";
    match &res {
        Ok(true) => p.duplicates += 1,
        Ok(false) => p.imported += 1,
        Err(e) => p.errors.push(format!("{label}: {e:#}")),
    }
    p.done += 1;
    st.touch();
    st.bump_index();
    res
}

/// Encrypt `len` bytes from `src`, verify, dedupe, thumbnail, index. Ok(true) if it was already in the vault.
#[allow(clippy::too_many_arguments)]
pub(crate) fn import_reader(
    sess: &Session,
    src: impl Read,
    len: u64,
    name: &str,
    kind: Kind,
    mime: &str,
    modified: u64,
    dest: &Dest,
    report: &mut dyn FnMut(&'static str, u64),
) -> Result<bool> {
    let id = crypto::random_id();
    let dst = sess.vault.object_path(&id);
    let src = Counting { inner: src, n: 0, on_read: |n: u64| report("Encrypting", n) };
    let h1 = object::encrypt_to(sess.key(), &id, src, len, &dst)?;

    let h2 = match object::hash_object_progress(sess.key(), &id, &dst, |n| report("Verifying", len + n)) {
        Ok(h) => h,
        Err(e) => {
            let _ = fs::remove_file(&dst);
            return Err(e.context("verification failed"));
        }
    };
    if h1 != h2 {
        let _ = fs::remove_file(&dst);
        bail!("verification failed: decrypted data differs");
    }

    let sha = hex::encode(h1);
    if sess.index.lock().unwrap().items.iter().any(|it| it.sha256 == sha) {
        let _ = fs::remove_file(&dst);
        return Ok(true);
    }

    // Photo thumbnails are made now (from the vault copy); video thumbnails a few seconds after the import, in probe.rs (playing a video still makes one if that failed).
    let mut thumb = None;
    let mut media = None;
    if kind == Kind::Image && len < 200 * 1024 * 1024 {
        report("Thumbnail", 2 * len);
        if let Ok(bytes) = object::read_all(sess.key(), &id, &dst) {
            media = thumbs::image_dims(&bytes).map(|(w, h)| MediaInfo { w, h, ..Default::default() });
            if let Some(jpeg) = thumbs::jpeg_thumb_from_bytes(&bytes) {
                let tid = crypto::random_id();
                let tdst = sess.vault.object_path(&tid);
                if object::encrypt_to(sess.key(), &tid, jpeg.as_slice(), jpeg.len() as u64, &tdst).is_ok() {
                    thumb = Some(tid);
                }
            }
        }
    }

    let mut idx = sess.index.lock().unwrap();
    let album = match dest {
        Dest::Album(Some(a)) if idx.album(a).is_some() => Some(a.clone()),
        Dest::Album(_) => None,
        Dest::Named(n) => Some(idx.ensure_album(n)),
    };
    idx.items.push(Item {
        id: id.clone(),
        name: name.to_string(),
        folder: String::new(),
        album,
        tags: Vec::new(),
        kind,
        mime: mime.to_string(),
        size: len,
        added: now(),
        modified,
        sha256: sha,
        thumb: thumb.clone(),
        subs: Vec::new(),
        resume: None,
        media,
    });
    drop(idx);
    if let Err(e) = sess.save_index() {
        sess.index.lock().unwrap().items.retain(|it| it.id != id);
        let _ = fs::remove_file(&dst);
        if let Some(t) = thumb {
            let _ = fs::remove_file(sess.vault.object_path(&t));
        }
        return Err(e.context("failed to save index"));
    }
    Ok(false)
}
fn remove_empty_dirs(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            let p = entry.path();
            remove_empty_dirs(&p);
            let _ = fs::remove_dir(&p); // fails if not empty, which is intended
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_maps_folders_to_albums() {
        let root = std::env::temp_dir().join(format!("dpv-plan-{}", crypto::random_id()));
        let touch = |rel: &str| {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b"x").unwrap();
        };
        touch("Trip/a.jpg");
        touch("Trip/notes.txt");
        touch("Trip/Bali/b.jpg");
        touch("Trip/Lombok/c.mp4");
        touch("Trip/Lombok/Day 1/d.jpg");
        touch("Trip/.hidden/e.jpg");
        touch("single.png");

        let got = plan(&[root.join("Trip"), root.join("single.png"), root.join("single.png")], Some("A1".into()));
        let name = |p: &PathBuf| p.file_name().unwrap().to_string_lossy().to_string();
        let mut got: Vec<(String, Dest)> = got.iter().map(|(p, d)| (name(p), d.clone())).collect();
        got.sort_by(|a, b| a.0.cmp(&b.0));
        let n = |s: &str| Dest::Named(s.into());
        assert_eq!(got, vec![
            ("a.jpg".into(), n("Trip")),
            ("b.jpg".into(), n("Bali")),
            ("c.mp4".into(), n("Lombok")),
            ("d.jpg".into(), n("Lombok")),
            ("single.png".into(), Dest::Album(Some("A1".into()))),
        ]);
        let _ = fs::remove_dir_all(&root);
    }
}
