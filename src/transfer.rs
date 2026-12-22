//! Move media between the public library and the private vault.
//!
//! Each item is copied into the other space (encrypted or decrypted on the way, in memory), read back and
//! compared with its SHA-256, and added to the index there. Only then is the original deleted, so an
//! interruption can leave an item in both places but never in none.

use std::collections::HashMap;
use std::fs;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

use crate::crypto;
use crate::importer::{Counting, Dest, Progress};
use crate::index::Item;
use crate::object::{self, ObjectReader};
use crate::shared::{Session, Shared};
use crate::subs::ObjectFile;

pub struct Job {
    pub from: Arc<Session>,
    pub to: Arc<Session>,
    pub ids: Vec<String>,
    pub dest: Dest,
    /// Moving this whole album: its tags and cover go along, and it is removed when empty.
    pub album: Option<String>,
}

/// Copy object `id` under a new id. Returns the new id.
fn copy_object(st: &Shared, job: &Job, id: &str, sha256: Option<&str>, report: &mut dyn FnMut(&'static str, u64)) -> Result<String> {
    let reader = ObjectReader::open(job.from.key(), id, &job.from.vault.object_path(id))?;
    let len = reader.len();
    let new = crypto::random_id();
    let dst = job.to.vault.object_path(&new);
    let open = || st.is_current(&job.from) && st.is_current(&job.to);
    let src = Counting { inner: ObjectFile::new(reader, Default::default(), open), n: 0, on_read: |n: u64| report("Copying", n) };
    let copied = object::encrypt_to(job.to.key(), &new, src, len, &dst)?;
    let check = || -> Result<()> {
        if sha256.is_some_and(|s| s != hex::encode(copied)) {
            bail!("the stored file is damaged (checksum differs)");
        }
        if object::hash_object_progress(job.to.key(), &new, &dst, |n| report("Verifying", len + n))? != copied {
            bail!("verification failed");
        }
        Ok(())
    };
    let mut check = check;
    if let Err(e) = check() {
        let _ = fs::remove_file(&dst);
        return Err(e);
    }
    Ok(new)
}

/// Move one item. Returns its id in the other space.
fn move_item(st: &Shared, job: &Job, item: &Item, report: &mut dyn FnMut(&'static str, u64)) -> Result<String> {
    let there = job.to.index.lock().unwrap().items.iter().find(|i| i.sha256 == item.sha256).map(|i| i.id.clone());
    let id = match there {
        // Already there: only drop the original if that copy is really readable.
        Some(id) => {
            let hash = object::hash_object_progress(job.to.key(), &id, &job.to.vault.object_path(&id), |n| report("Verifying", item.size + n));
            if hex::encode(hash.context("the copy already there is unreadable")?) != item.sha256 {
                bail!("the copy already there is damaged");
            }
            id
        }
        None => {
            let id = copy_object(st, job, &item.id, Some(&item.sha256), report)?;
            let thumb = item.thumb.as_ref().and_then(|t| copy_object(st, job, t, None, &mut |_, _| {}).ok());
            let new = Item { id: id.clone(), folder: String::new(), thumb: thumb.clone(), subs: Vec::new(), ..item.clone() };
            if let Err(e) = job.to.add_item(new, &job.dest) {
                for o in thumb.iter().chain([&id]) {
                    let _ = fs::remove_file(job.to.vault.object_path(o));
                }
                return Err(e.context("failed to save index"));
            }
            id
        }
    };
    for s in &item.subs {
        let data = object::read_all(job.from.key(), &s.id, &job.from.vault.object_path(&s.id))?;
        job.to.add_sub(&id, &s.name, &data).with_context(|| format!("subtitle {}", s.name))?;
    }

    job.from.delete_items(std::slice::from_ref(&item.id))?;
    // A file in use (streaming to a phone) can refuse to go; it must not stay behind unnoticed.
    let start = Instant::now();
    for o in [&item.id].into_iter().chain(&item.thumb).chain(item.subs.iter().map(|s| &s.id)) {
        let path = job.from.vault.object_path(o);
        while path.exists() && fs::remove_file(&path).is_err() {
            if start.elapsed() > Duration::from_secs(5) {
                bail!("moved, but the old file couldn't be deleted: {}", path.display());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    Ok(id)
}

/// Album tags and cover go along; the emptied album goes away.
fn finish_album(job: &Job, album: &str, new_ids: &HashMap<String, String>) -> Result<()> {
    let old = {
        let idx = job.from.index.lock().unwrap();
        if idx.items.iter().any(|i| i.album.as_deref() == Some(album)) {
            return Ok(()); // something stayed
        }
        idx.album(album).cloned()
    };
    let Some(old) = old else { return Ok(()) };
    job.to.merge_album(&old.name, &old.tags, old.cover.and_then(|c| new_ids.get(&c).cloned()))?;
    job.from.delete_album(album)
}

/// Run on its own thread. Caller must set `st.importing` first.
pub fn run(st: Arc<Shared>, job: Job) {
    let place = if job.to.vault.plain { "Library" } else { "Private" };
    let items: Vec<Item> = {
        let idx = job.from.index.lock().unwrap();
        idx.items.iter().filter(|i| job.ids.contains(&i.id)).cloned().collect()
    };
    let total = items.len();
    let mut p = Progress { total, bytes_total: items.iter().map(|i| i.size).sum(), started: Some(Instant::now()), ..Default::default() };
    let publish = |p: &Progress| {
        *st.progress.lock().unwrap() = Some(p.clone());
        st.notify();
    };
    let open = || st.is_current(&job.from) && st.is_current(&job.to);
    let mut new_ids = HashMap::new();
    for item in &items {
        if !open() {
            break;
        }
        p.title = format!("Moving {} of {total} to {place}", p.done + 1);
        p.current = item.name.clone();
        p.file_size = item.size;
        p.file_work = 0;
        p.phase = "Copying";
        publish(&p);
        let mut last = Instant::now();
        let res = move_item(&st, &job, item, &mut |phase, work| {
            p.phase = phase;
            p.file_work = work;
            if last.elapsed() >= Duration::from_millis(100) {
                last = Instant::now();
                publish(&p);
            }
        });
        match res {
            Ok(id) => {
                new_ids.insert(item.id.clone(), id);
            }
            Err(e) => p.errors.push(format!("{}: {e:#}", item.name)),
        }
        p.done += 1;
        p.bytes_done += item.size;
        p.file_work = 0;
        st.touch();
        st.bump_index();
    }
    if let Some(a) = job.album.as_deref().filter(|_| open() && p.errors.is_empty()) {
        if let Err(e) = finish_album(&job, a, &new_ids) {
            p.errors.push(format!("{e:#}"));
        }
    }
    // The index backup is the previous version: save again so it doesn't keep the moved names.
    if let Err(e) = job.from.save_index() {
        p.errors.push(format!("{e:#}"));
    }

    p.finished = true;
    p.current.clear();
    p.title = format!("{} moved to {place}", new_ids.len());
    if !open() {
        // Don't leave private names on screen.
        p.title = "Move stopped".into();
        p.errors = vec!["Private was locked. What wasn't moved yet is still where it was.".into()];
    } else if !p.errors.is_empty() {
        p.title += &format!("  ·  {} failed", p.errors.len());
    }
    st.importing.store(false, Ordering::SeqCst);
    if p.errors.is_empty() {
        *st.progress.lock().unwrap() = None;
    } else {
        publish(&p);
    }
    st.game_msg(p.title);
    st.bump_index();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::importer;
    use crate::index::Resume;
    use std::sync::Mutex;

    #[test]
    fn move_between_library_and_private() {
        let dir = std::env::temp_dir().join(format!("dpv-move-{}", crypto::random_id()));
        let st = Arc::new(Shared::for_test(&dir));
        crate::library::setup(&st, &dir.join("lib"), false).unwrap();
        let vault = st.vault();
        let (master, index) = vault.create("private-pass").unwrap();
        st.set_session(Session { vault, master, index: Mutex::new(index), subs: Default::default() });
        let (library, private) = (st.public().unwrap(), st.private().unwrap());

        let src = dir.join("Secret Trip");
        fs::create_dir_all(&src).unwrap();
        let film: Vec<u8> = (0..2_500_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(src.join("Film.mkv"), &film).unwrap();
        fs::write(src.join("Film.en.srt"), "1\n00:00:01,000 --> 00:00:02,000\nHi\n").unwrap();
        image::RgbImage::from_pixel(64, 64, image::Rgb([200, 30, 30])).save(src.join("pic.png")).unwrap();
        importer::run(st.clone(), vec![src], None);
        let (album, items) = {
            let mut idx = library.index.lock().unwrap();
            idx.albums[0].tags = vec!["beach".into()];
            idx.albums[0].cover = idx.items.iter().find(|i| i.name == "pic.png").map(|i| i.id.clone());
            idx.items.iter_mut().find(|i| i.name == "Film.mkv").unwrap().resume = Some(Resume { pos: 100, dur: 3600, at: 5 });
            (idx.albums[0].clone(), idx.items.clone())
        };
        library.save_index().unwrap();
        let old_files: Vec<_> = items
            .iter()
            .flat_map(|i| [&i.id].into_iter().chain(&i.thumb).chain(i.subs.iter().map(|s| &s.id)))
            .map(|o| library.vault.object_path(o))
            .collect();
        assert_eq!(old_files.len(), 4, "film, subtitle, picture, thumbnail");

        // The whole album → Private.
        let ids: Vec<String> = items.iter().map(|i| i.id.clone()).collect();
        let job = |from: &Arc<Session>, to: &Arc<Session>, ids: &[String], dest: Dest, album: Option<String>| Job {
            from: from.clone(),
            to: to.clone(),
            ids: ids.to_vec(),
            dest,
            album,
        };
        run(st.clone(), job(&library, &private, &ids, Dest::Named(album.name.clone()), Some(album.id.clone())));
        assert!(st.progress.lock().unwrap().is_none(), "{:?}", st.progress.lock().unwrap());
        {
            let idx = library.index.lock().unwrap();
            assert!(idx.items.is_empty() && idx.albums.is_empty());
        }
        assert!(old_files.iter().all(|f| !f.exists()), "nothing stays in the library");
        for f in ["index.json", "index.json.bak"] {
            let text = fs::read_to_string(library.vault.root.join(f)).unwrap();
            assert!(!text.contains("Film") && !text.contains("Secret"), "{f} still names it");
        }
        // Reopened from disk.
        let (_, idx) = private.vault.unlock("private-pass").unwrap();
        let a = &idx.albums[0];
        let pic = idx.items.iter().find(|i| i.name == "pic.png").unwrap();
        let film2 = idx.items.iter().find(|i| i.name == "Film.mkv").unwrap().clone();
        assert_eq!((a.name.as_str(), a.tags.clone(), a.cover.as_ref()), ("Secret Trip", vec!["beach".to_string()], Some(&pic.id)));
        assert_eq!(film2.album.as_ref(), Some(&a.id));
        assert_eq!(film2.resume.map(|r| r.pos), Some(100));
        assert_eq!(film2.added, items.iter().find(|i| i.name == "Film.mkv").unwrap().added);
        let read = |s: &Session, id: &str| object::read_all(s.key(), id, &s.vault.object_path(id)).unwrap();
        assert_eq!(read(&private, &film2.id), film);
        assert!(fs::read(private.vault.object_path(&film2.id)).unwrap().starts_with(b"DPVO"), "encrypted");
        assert!(read(&private, &film2.subs[0].id).ends_with(b"Hi\n"));
        assert!(image::load_from_memory(&read(&private, pic.thumb.as_ref().unwrap())).is_ok());

        // A damaged file isn't moved, and stays.
        let obj = private.vault.object_path(&pic.id);
        let good = fs::read(&obj).unwrap();
        let mut bad = good.clone();
        *bad.last_mut().unwrap() ^= 1;
        fs::write(&obj, bad).unwrap();
        run(st.clone(), job(&private, &library, &[pic.id.clone()], Dest::Album(None), None));
        assert_eq!(st.progress.lock().unwrap().as_ref().unwrap().errors.len(), 1);
        assert!(private.find(&pic.id).is_some() && obj.exists() && library.index.lock().unwrap().items.is_empty());
        fs::write(&obj, good).unwrap();

        // One item back → Library, Unsorted, plain again. The album stays: the picture is still in it.
        run(st.clone(), job(&private, &library, &[film2.id.clone()], Dest::Album(None), None));
        let back = library.index.lock().unwrap().items[0].clone();
        assert_eq!((back.name.as_str(), back.album.clone(), back.subs.len()), ("Film.mkv", None, 1));
        assert_eq!(fs::read(library.vault.object_path(&back.id)).unwrap(), film);
        assert!(private.find(&film2.id).is_none() && private.index.lock().unwrap().albums.len() == 1);

        // Same content on both sides: one copy is left, where it was moved to.
        fs::write(dir.join("Again.mkv"), &film).unwrap();
        st.desktop_private.store(true, Ordering::SeqCst);
        importer::run(st.clone(), vec![dir.join("Again.mkv")], None);
        run(st.clone(), job(&library, &private, &[back.id.clone()], Dest::Album(None), None));
        assert!(library.index.lock().unwrap().items.is_empty());
        let same: Vec<Item> = private.index.lock().unwrap().items.iter().filter(|i| i.sha256 == back.sha256).cloned().collect();
        assert_eq!((same.len(), same[0].subs.len()), (1, 1), "the subtitle came along");

        // Locked: nothing moves.
        st.lock();
        run(st.clone(), job(&private, &library, &[same[0].id.clone()], Dest::Album(None), None));
        assert!(library.index.lock().unwrap().items.is_empty() && private.find(&same[0].id).is_some());
        fs::remove_dir_all(dir).unwrap();
    }
}
