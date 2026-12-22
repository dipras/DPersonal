//! Export: save media out of the library or private vault as normal files.
//!
//! Every file is decrypted into a temporary file next to its destination, compared with the stored
//! SHA-256 and only then renamed. Nothing in the library changes. Subtitle files go next to their video.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

use crate::crypto;
use crate::importer::Progress;
use crate::index::Item;
use crate::object::ObjectReader;
use crate::shared::{Session, Shared};
use crate::subs;

pub enum Target {
    /// One item, saved as this file (the save dialog already asked about replacing it).
    File(PathBuf),
    /// Into this folder. Existing files are kept: "a.jpg" becomes "a (2).jpg".
    Folder(PathBuf),
    /// Into a new folder with this name.
    NewFolder(PathBuf, String),
}

/// A name that is valid on Windows and Linux and can't leave its folder.
pub fn safe_name(name: &str) -> String {
    let clean: String = name.chars().map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    let clean = clean.trim().trim_end_matches(['.', ' ']);
    if clean.is_empty() {
        return "Untitled".into();
    }
    // Device names, reserved on Windows with any extension.
    let base = clean.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
    let numbered = |p: &str| base.strip_prefix(p).is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit());
    if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
        return format!("_{clean}");
    }
    clean.to_string()
}

/// `name` in `dir`, numbered if something with that name exists.
fn free_path(dir: &Path, name: &str, folder: bool) -> PathBuf {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !folder && !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    let mut path = dir.join(name);
    let mut n = 2;
    while path.symlink_metadata().is_ok() {
        path = dir.join(format!("{stem} ({n}){ext}"));
        n += 1;
    }
    path
}

/// Write object `id` to `dst`, checked against `sha256`.
fn save_object(st: &Shared, sess: &Arc<Session>, id: &str, sha256: &str, modified: u64, dst: &Path, report: &mut dyn FnMut(u64)) -> Result<()> {
    let mut src = ObjectReader::open(sess.key(), id, &sess.vault.object_path(id))?;
    let dir = dst.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let tmp = dir.join(format!(".dpersonal-{}.part", crypto::random_id()));
    let mut write = || -> Result<()> {
        let mut out: File = OpenOptions::new().write(true).create_new(true).open(&tmp).context("can't write to this folder")?;
        let mut hasher = Sha256::new();
        let mut done = 0;
        for i in 0..src.chunk_count() {
            if !st.is_current(sess) {
                bail!("locked");
            }
            let chunk = src.read_chunk(i)?;
            hasher.update(&chunk);
            out.write_all(&chunk)?;
            done += chunk.len() as u64;
            report(done);
        }
        if hex::encode(hasher.finalize()) != sha256 {
            bail!("the stored file is damaged (checksum differs)");
        }
        if modified > 0 {
            let _ = out.set_modified(UNIX_EPOCH + Duration::from_secs(modified));
        }
        out.sync_all()?;
        drop(out);
        fs::rename(&tmp, dst)?;
        Ok(())
    };
    let res = write();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// Save an item and its subtitle files. Returns the path of the item.
fn save_item(st: &Shared, sess: &Arc<Session>, item: &Item, dst: PathBuf, report: &mut dyn FnMut(u64)) -> Result<PathBuf> {
    save_object(st, sess, &item.id, &item.sha256, item.modified, &dst, report)?;
    let dir = dst.parent().unwrap_or(Path::new("."));
    let stem = dst.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    for s in &item.subs {
        let to = free_path(dir, &safe_name(&subs::name_for(&item.name, &s.name, &stem)), false);
        save_object(st, sess, &s.id, &s.sha256, 0, &to, &mut |_| {}).with_context(|| format!("subtitle {}", s.name))?;
    }
    Ok(dst)
}

/// Run on its own thread. Caller must set `st.importing` first.
pub fn run(st: Arc<Shared>, sess: Arc<Session>, items: Vec<Item>, target: Target) {
    let total = items.len();
    let mut p = Progress {
        total,
        bytes_total: items.iter().map(|i| i.size).sum(),
        started: Some(Instant::now()),
        phase: "Saving",
        ..Default::default()
    };
    let publish = |p: &Progress| {
        *st.progress.lock().unwrap() = Some(p.clone());
        st.notify();
    };
    let single = matches!(target, Target::File(_));
    let folder = match &target {
        Target::File(_) => Ok(PathBuf::new()),
        Target::Folder(d) => Ok(d.clone()),
        Target::NewFolder(d, name) => {
            let f = free_path(d, &safe_name(name), true);
            fs::create_dir(&f).map(|_| f)
        }
    };
    let mut saved = 0;
    match &folder {
        Err(e) => p.errors.push(format!("Can't create the folder: {e}")),
        Ok(folder) => {
            for item in &items {
                if !st.is_current(&sess) {
                    break;
                }
                p.title = format!("Exporting {} of {total}", p.done + 1);
                p.current = item.name.clone();
                p.file_size = item.size;
                p.file_work = 0;
                publish(&p);
                let dst = match &target {
                    Target::File(f) => f.clone(),
                    _ => free_path(folder, &safe_name(&item.name), false),
                };
                let mut last = Instant::now();
                let res = save_item(&st, &sess, item, dst, &mut |n| {
                    // `file_work` counts two passes (import encrypts and verifies); here both happen at once.
                    p.file_work = 2 * n;
                    if last.elapsed() >= Duration::from_millis(100) {
                        last = Instant::now();
                        publish(&p);
                    }
                });
                match res {
                    Ok(_) => saved += 1,
                    Err(e) => p.errors.push(format!("{}: {e:#}", item.name)),
                }
                p.done += 1;
                p.bytes_done += item.size;
                p.file_work = 0;
                st.touch();
            }
        }
    }
    p.finished = true;
    p.current.clear();
    p.title = format!("{saved} exported");
    if !st.is_current(&sess) {
        // Don't leave private file names on screen.
        p.errors = vec!["Export stopped: locked.".into()];
    } else if !p.errors.is_empty() {
        p.title += &format!("  ·  {} failed", p.errors.len());
    }
    st.importing.store(false, Ordering::SeqCst);
    if single && p.errors.is_empty() {
        *st.progress.lock().unwrap() = None;
        st.game_msg("Saved");
    } else {
        if let (true, Some(e)) = (single, p.errors.first()) {
            st.game_msg(e.clone()); // the viewer has no progress panel
        }
        publish(&p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::importer;

    #[test]
    fn names() {
        assert_eq!(safe_name("a: b?.jpg"), "a_ b_.jpg");
        assert_eq!(safe_name("../../etc/passwd"), ".._.._etc_passwd");
        for bad in ["..", ".", " ", ""] {
            assert_eq!(safe_name(bad), "Untitled");
        }
        assert_eq!(safe_name("nul.txt"), "_nul.txt");
        assert_eq!(safe_name("COM1"), "_COM1");
        assert_eq!(safe_name("Common.jpg"), "Common.jpg");
    }

    #[test]
    fn export_private_media() {
        let dir = std::env::temp_dir().join(format!("dpv-export-{}", crypto::random_id()));
        let st = Arc::new(Shared::for_test(&dir));
        crate::library::setup(&st, &dir.join("lib"), false).unwrap();
        let vault = st.vault();
        let (master, index) = vault.create("private-pass").unwrap();
        st.set_session(Session { vault, master, index: std::sync::Mutex::new(index), subs: Default::default() });
        st.desktop_private.store(true, Ordering::SeqCst);

        let src = dir.join("Films");
        fs::create_dir_all(&src).unwrap();
        let film: Vec<u8> = (0..2_500_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(src.join("Film.mkv"), &film).unwrap();
        fs::write(src.join("Film.en.srt"), "1\n00:00:01,000 --> 00:00:02,000\nHi\n").unwrap();
        importer::run(st.clone(), vec![src], None);
        let sess = st.private().unwrap();
        let item = sess.index.lock().unwrap().items[0].clone();

        let out = dir.join("out");
        fs::create_dir_all(&out).unwrap();
        let go = |t: Target| run(st.clone(), sess.clone(), vec![item.clone()], t);
        // Twice into the same folder: nothing is overwritten, the subtitle keeps matching its video.
        go(Target::Folder(out.clone()));
        go(Target::Folder(out.clone()));
        for n in ["Film.mkv", "Film (2).mkv"] {
            assert_eq!(fs::read(out.join(n)).unwrap(), film, "{n}");
        }
        assert!(out.join("Film.en.srt").is_file() && out.join("Film (2).en.srt").is_file());
        let mtime = fs::metadata(out.join("Film.mkv")).unwrap().modified().unwrap();
        assert_eq!(mtime.duration_since(UNIX_EPOCH).unwrap().as_secs(), item.modified);
        // A new folder per album export.
        go(Target::NewFolder(out.clone(), "Trip".into()));
        go(Target::NewFolder(out.clone(), "Trip".into()));
        assert!(out.join("Trip/Film.mkv").is_file() && out.join("Trip (2)/Film.mkv").is_file());

        // A damaged object leaves no file behind.
        let obj = sess.vault.object_path(&item.id);
        let mut raw = fs::read(&obj).unwrap();
        *raw.last_mut().unwrap() ^= 1;
        fs::write(&obj, raw).unwrap();
        let bad = dir.join("bad");
        fs::create_dir_all(&bad).unwrap();
        go(Target::File(bad.join("x.mkv")));
        assert_eq!(st.progress.lock().unwrap().as_ref().unwrap().errors.len(), 1);
        assert_eq!(fs::read_dir(&bad).unwrap().count(), 0);

        // Locked: stops without writing or showing names.
        st.lock();
        go(Target::Folder(bad.clone()));
        assert_eq!(fs::read_dir(&bad).unwrap().count(), 0);
        assert_eq!(st.progress.lock().unwrap().as_ref().unwrap().errors, vec!["Export stopped: locked."]);
        fs::remove_dir_all(dir).unwrap();
    }
}
