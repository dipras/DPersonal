//! State shared between the UI, import thread, loader workers and libmpv callbacks.

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Result};

use crate::config::Config;
use crate::crypto::{self, Key};
use crate::games::Mount;
use crate::importer::{Dest, Progress};
use crate::index::{Game, Index, Item, Kind, MediaInfo, Resume, Sub};
use crate::object;
use crate::subs;
use crate::vault::Vault;

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// An unlocked vault. The master key lives only here and is zeroed on drop.
pub struct Session {
    pub vault: Vault,
    pub master: Key,
    pub index: Mutex<Index>,
    /// Subtitles read out of MKV files for the web app, by item id. Gone when the vault locks.
    pub subs: tokio::sync::Mutex<HashMap<String, Arc<subs::Tracks>>>,
}

impl Session {
    /// Object key; None for the public library (plain files).
    pub fn key(&self) -> Option<&[u8; 32]> {
        (!self.vault.plain).then_some(&*self.master)
    }

    pub fn save_index(&self) -> Result<()> {
        let idx = self.index.lock().unwrap();
        self.vault.save_index(&self.master, &idx)
    }

    pub fn find(&self, id: &str) -> Option<Item> {
        self.index.lock().unwrap().items.iter().find(|it| it.id == id).cloned()
    }

    /// Store an encrypted JPEG thumbnail for an item, replacing any old one.
    pub fn set_thumb(&self, item_id: &str, jpeg: &[u8]) -> Result<()> {
        if self.find(item_id).is_none() {
            bail!("item not found");
        }
        let tid = crypto::random_id();
        let dst = self.vault.object_path(&tid);
        object::encrypt_to(self.key(), &tid, Cursor::new(jpeg), jpeg.len() as u64, &dst)?;
        let old = {
            let mut idx = self.index.lock().unwrap();
            idx.items
                .iter_mut()
                .find(|it| it.id == item_id)
                .and_then(|it| it.thumb.replace(tid.clone()))
        };
        self.save_index()?;
        if let Some(o) = old {
            let _ = fs::remove_file(self.vault.object_path(&o));
        }
        Ok(())
    }

    /// Encrypt a small file into the vault as its own object; returns its id.
    pub fn store_blob(&self, bytes: &[u8]) -> Result<String> {
        let tid = crypto::random_id();
        object::encrypt_to(self.key(), &tid, Cursor::new(bytes), bytes.len() as u64, &self.vault.object_path(&tid))?;
        Ok(tid)
    }

    /// Give a video that was probed already its filmstrip (an older one is removed).
    pub fn set_strip(&self, item_id: &str, strip: String) -> Result<()> {
        let old = {
            let mut idx = self.index.lock().unwrap();
            let Some(m) = idx.items.iter_mut().find(|it| it.id == item_id).and_then(|it| it.media.as_mut()) else {
                drop(idx);
                let _ = fs::remove_file(self.vault.object_path(&strip));
                bail!("item not found");
            };
            m.strip.replace(strip)
        };
        self.save_index()?;
        if let Some(o) = old {
            let _ = fs::remove_file(self.vault.object_path(&o));
        }
        Ok(())
    }

    /// Remember what the background pass found out about items (one save for all).
    pub fn set_media(&self, found: Vec<(String, MediaInfo)>) -> Result<()> {
        if found.is_empty() {
            return Ok(());
        }
        self.mutate(|idx| {
            for (id, info) in found {
                if let Some(it) = idx.items.iter_mut().find(|it| it.id == id) {
                    it.media = Some(info);
                }
            }
            Ok(())
        })
    }

    /// A video, or a subtitle file of one: what the player may open.
    pub fn has_media(&self, id: &str) -> bool {
        self.index.lock().unwrap().items.iter().any(|it| it.id == id || it.subs.iter().any(|s| s.id == id))
    }

    /// Add a subtitle file to a video. None if the video already has it.
    pub fn add_sub(&self, item_id: &str, name: &str, data: &[u8]) -> Result<Option<Sub>> {
        subs::check(name, data)?;
        let id = crypto::random_id();
        let path = self.vault.object_path(&id);
        let sha256 = hex::encode(object::encrypt_to(self.key(), &id, data, data.len() as u64, &path)?);
        let sub = Sub { id, name: name.to_string(), sha256 };
        let res = self.mutate(|idx| {
            let Some(it) = idx.items.iter_mut().find(|it| it.id == item_id && it.kind == Kind::Video) else { bail!("video not found") };
            if it.subs.iter().any(|s| s.sha256 == sub.sha256) {
                return Ok(None);
            }
            it.subs.push(sub.clone());
            Ok(Some(sub))
        });
        if !matches!(res, Ok(Some(_))) {
            // Not saved: forget it again.
            if let Some(it) = self.index.lock().unwrap().items.iter_mut().find(|it| it.id == item_id) {
                it.subs.retain(|s| self.vault.object_path(&s.id) != path);
            }
            let _ = fs::remove_file(&path);
        }
        res
    }

    pub fn remove_sub(&self, item_id: &str, sub_id: &str) -> Result<()> {
        self.mutate(|idx| {
            let it = idx.items.iter_mut().find(|it| it.id == item_id).ok_or_else(|| anyhow::anyhow!("video not found"))?;
            let n = it.subs.len();
            it.subs.retain(|s| s.id != sub_id);
            if it.subs.len() == n {
                bail!("subtitle not found");
            }
            Ok(())
        })?;
        let _ = fs::remove_file(self.vault.object_path(sub_id));
        Ok(())
    }

    /// Add an item whose objects are already stored. On failure the index is as before.
    pub fn add_item(&self, mut item: Item, dest: &Dest) -> Result<()> {
        let id = item.id.clone();
        {
            let mut idx = self.index.lock().unwrap();
            item.album = match dest {
                Dest::Album(a) => a.clone().filter(|a| idx.album(a).is_some()),
                Dest::Named(n) => Some(idx.ensure_album(n)),
            };
            // Inside an album, media uses the album's tags.
            if item.album.is_some() {
                item.tags.clear();
            }
            idx.items.push(item);
        }
        let res = self.save_index();
        if res.is_err() {
            self.index.lock().unwrap().items.retain(|it| it.id != id);
        }
        res
    }

    /// Album `name` (created if missing) gets these tags too, and the cover if it has none.
    pub fn merge_album(&self, name: &str, tags: &[String], cover: Option<String>) -> Result<()> {
        self.mutate(|idx| {
            let id = idx.ensure_album(name);
            let a = idx.album_mut(&id).ok_or_else(|| anyhow::anyhow!("album not found"))?;
            for t in tags {
                if !a.tags.contains(t) {
                    a.tags.push(t.clone());
                }
            }
            a.cover = a.cover.take().or(cover);
            Ok(())
        })
    }

    /// Remember where a video was left. Saves only if there is something to change.
    pub fn set_position(&self, item_id: &str, pos: f64, dur: f64) -> Result<()> {
        let new = Resume::new(pos, dur, now());
        {
            let mut idx = self.index.lock().unwrap();
            let Some(it) = idx.items.iter_mut().find(|it| it.id == item_id && it.kind == Kind::Video) else { return Ok(()) };
            if it.resume.map(|r| r.pos) == new.map(|r| r.pos) {
                return Ok(());
            }
            it.resume = new;
        }
        self.save_index()
    }

    /// Apply a change to the index and save it.
    fn mutate<T>(&self, f: impl FnOnce(&mut Index) -> Result<T>) -> Result<T> {
        let r = f(&mut self.index.lock().unwrap())?;
        self.save_index()?;
        Ok(r)
    }

    pub fn create_album(&self, name: &str) -> Result<String> {
        let name = name.trim();
        self.mutate(|idx| {
            if name.is_empty() {
                bail!("Name is empty");
            }
            if idx.album_by_name(name).is_some() {
                bail!("Album already exists");
            }
            Ok(idx.ensure_album(name))
        })
    }

    pub fn rename_album(&self, id: &str, name: &str) -> Result<()> {
        let name = name.trim();
        self.mutate(|idx| {
            if name.is_empty() {
                bail!("Name is empty");
            }
            if idx.album_by_name(name).is_some_and(|a| a.id != id) {
                bail!("Album already exists");
            }
            idx.album_mut(id).ok_or_else(|| anyhow::anyhow!("album not found"))?.name = name.to_string();
            Ok(())
        })
    }

    pub fn set_album_tags(&self, id: &str, tags: Vec<String>) -> Result<()> {
        self.mutate(|idx| {
            idx.album_mut(id).ok_or_else(|| anyhow::anyhow!("album not found"))?.tags = tags;
            Ok(())
        })
    }

    pub fn set_album_cover(&self, id: &str, item_id: &str) -> Result<()> {
        self.mutate(|idx| {
            idx.album_mut(id).ok_or_else(|| anyhow::anyhow!("album not found"))?.cover = Some(item_id.to_string());
            Ok(())
        })
    }

    /// Remove the album; its media moves to Unsorted.
    pub fn delete_album(&self, id: &str) -> Result<()> {
        self.mutate(|idx| {
            idx.albums.retain(|a| a.id != id);
            for it in idx.items.iter_mut().filter(|it| it.album.as_deref() == Some(id)) {
                it.album = None;
            }
            Ok(())
        })
    }

    /// Move items to an album (None = Unsorted).
    pub fn move_items(&self, ids: &[String], album: Option<&str>) -> Result<()> {
        self.mutate(|idx| {
            if let Some(a) = album {
                if idx.album(a).is_none() {
                    bail!("album not found");
                }
            }
            let ids: std::collections::HashSet<&String> = ids.iter().collect();
            for it in idx.items.iter_mut().filter(|it| ids.contains(&it.id)) {
                it.album = album.map(str::to_string);
                // Inside an album, media uses the album's tags.
                if album.is_some() {
                    it.tags.clear();
                }
            }
            Ok(())
        })
    }

    /// Add/remove own tags on items.
    pub fn tag_items(&self, ids: &[String], add: &[String], remove: &[String]) -> Result<()> {
        self.mutate(|idx| {
            let ids: std::collections::HashSet<&String> = ids.iter().collect();
            for it in idx.items.iter_mut().filter(|it| ids.contains(&it.id)) {
                it.tags.retain(|t| !remove.contains(t));
                for t in add {
                    if !it.tags.contains(t) {
                        it.tags.push(t.clone());
                    }
                }
            }
            Ok(())
        })
    }

    // ------------------------------------------------------------ games

    #[cfg_attr(not(windows), allow(dead_code))] // games
    pub fn add_game(&self, game: Game) -> Result<()> {
        self.mutate(|idx| {
            idx.games.push(game);
            Ok(())
        })
    }

    pub fn edit_game(&self, id: &str, name: &str, exe: &str, letter: char, tags: Vec<String>) -> Result<()> {
        let name = name.trim();
        self.mutate(|idx| {
            if name.is_empty() {
                bail!("Name is empty");
            }
            let g = idx.games.iter_mut().find(|g| g.id == id).ok_or_else(|| anyhow::anyhow!("game not found"))?;
            g.name = name.to_string();
            g.exe = exe.to_string();
            g.letter = Some(letter);
            g.tags = tags;
            Ok(())
        })
    }

    #[cfg_attr(not(windows), allow(dead_code))] // games
    pub fn set_game_letter(&self, id: &str, letter: char) -> Result<()> {
        self.mutate(|idx| {
            if let Some(g) = idx.games.iter_mut().find(|g| g.id == id) {
                g.letter = Some(letter);
            }
            Ok(())
        })
    }

    /// Drive letters assigned to games other than `except`.
    #[cfg_attr(not(windows), allow(dead_code))] // games
    pub fn game_letters(&self, except: &str) -> Vec<char> {
        self.index.lock().unwrap().games.iter().filter(|g| g.id != except).filter_map(|g| g.letter).collect()
    }

    #[cfg_attr(not(windows), allow(dead_code))] // games
    pub fn game_played(&self, id: &str) -> Result<()> {
        self.mutate(|idx| {
            if let Some(g) = idx.games.iter_mut().find(|g| g.id == id) {
                g.last_played = Some(now());
            }
            Ok(())
        })
    }

    /// Store (or with None, remove) a game's cover (`cover` = true) or icon image.
    pub fn set_game_image(&self, id: &str, cover: bool, image: Option<&[u8]>) -> Result<()> {
        let new = match image {
            Some(bytes) => {
                let oid = crypto::random_id();
                object::encrypt_to(self.key(), &oid, Cursor::new(bytes), bytes.len() as u64, &self.vault.object_path(&oid))?;
                Some(oid)
            }
            None => None,
        };
        let old = {
            let mut idx = self.index.lock().unwrap();
            match idx.games.iter_mut().find(|g| g.id == id) {
                Some(g) => std::mem::replace(if cover { &mut g.cover } else { &mut g.icon }, new.clone()),
                None => {
                    drop(idx);
                    if let Some(n) = new {
                        let _ = fs::remove_file(self.vault.object_path(&n));
                    }
                    bail!("game not found");
                }
            }
        };
        self.save_index()?;
        if let Some(o) = old {
            let _ = fs::remove_file(self.vault.object_path(&o));
        }
        Ok(())
    }

    /// Remove a game, its container and images.
    pub fn delete_game(&self, id: &str) -> Result<()> {
        let removed = self.mutate(|idx| {
            let pos = idx.games.iter().position(|g| g.id == id);
            Ok(pos.map(|p| idx.games.remove(p)))
        })?;
        let _ = fs::remove_file(self.vault.object_path(id));
        if let Some(g) = removed {
            for o in g.cover.iter().chain(g.icon.iter()) {
                let _ = fs::remove_file(self.vault.object_path(o));
            }
        }
        Ok(())
    }

    pub fn delete_items(&self, ids: &[String]) -> Result<()> {
        let removed: Vec<Item> = {
            let mut idx = self.index.lock().unwrap();
            let (gone, keep): (Vec<Item>, Vec<Item>) = idx.items.drain(..).partition(|it| ids.contains(&it.id));
            idx.items = keep;
            gone
        };
        self.save_index()?;
        for it in removed {
            let _ = fs::remove_file(self.vault.object_path(&it.id));
            let strip = it.media.as_ref().and_then(|m| m.strip.as_ref());
            for o in it.thumb.iter().chain(strip).chain(it.subs.iter().map(|s| &s.id)) {
                let _ = fs::remove_file(self.vault.object_path(o));
            }
        }
        Ok(())
    }
}

/// Question and answer between an importing thread and the window.
#[derive(Default)]
pub struct PasswordAsk {
    /// Archive being asked about (file name). None: nobody is asking.
    pub archive: Option<String>,
    /// The last password didn't work.
    pub wrong: bool,
    /// Set by the window: Some(Some(pw)) = password, Some(None) = skip this archive.
    pub answer: Option<Option<String>>,
}

pub struct Shared {
    pub config: Mutex<Config>,
    pub config_path: PathBuf,
    /// Public library: open whenever it exists (not encrypted).
    public: RwLock<Option<Arc<Session>>>,
    /// Private vault, open only after the master password.
    private: RwLock<Option<Arc<Session>>>,
    /// The desktop window shows the private vault.
    pub desktop_private: AtomicBool,
    /// The desktop window passed the public login.
    pub importing: AtomicBool,
    pub progress: Mutex<Option<Progress>>,
    /// An import is waiting for the password of an archive; the window answers.
    pub password_ask: Mutex<PasswordAsk>,
    password_cv: Condvar,
    /// Held while one archive is being asked about: the question has one slot, so askers (a media import and a
    /// game scan, say) take turns.
    password_turn: Mutex<()>,
    /// Bumped on every index change; the UI reloads when it differs.
    pub index_version: AtomicU64,
    /// Mounted game containers by game id.
    pub mounts: Mutex<HashMap<String, Mount>>,
    /// Messages from game threads, shown as toasts.
    pub game_msgs: Mutex<Vec<String>>,
    pub last_activity: AtomicU64,
    /// Context of the open window (a new one each time the window is reopened).
    ctx: Mutex<Option<eframe::egui::Context>>,
    /// The window is open (false while running in the background).
    pub window_open: AtomicBool,
    /// `dpersonal --stop` was received.
    pub quit: AtomicBool,
    /// Bumped when the library password changes: every phone logs in again.
    pub web_gen: AtomicU64,
    /// Converted video for phones (see transcode.rs).
    pub transcoder: crate::transcode::Transcoder,
    /// Newer release on GitHub, if any (see update.rs).
    pub updater: crate::update::Updater,
}

impl Shared {
    pub fn new() -> Self {
        let config_path = Config::default_path();
        Self {
            config: Mutex::new(Config::load(&config_path)),
            config_path,
            public: RwLock::new(None),
            private: RwLock::new(None),
            desktop_private: AtomicBool::new(false),
            importing: AtomicBool::new(false),
            progress: Mutex::new(None),
            password_ask: Mutex::new(PasswordAsk::default()),
            password_cv: Condvar::new(),
            password_turn: Mutex::new(()),
            index_version: AtomicU64::new(0),
            mounts: Mutex::new(HashMap::new()),
            game_msgs: Mutex::new(Vec::new()),
            last_activity: AtomicU64::new(now()),
            ctx: Mutex::new(None),
            window_open: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            web_gen: AtomicU64::new(0),
            transcoder: crate::transcode::Transcoder::new(Config::cache_dir().join("transcode")),
            updater: crate::update::Updater::new(),
        }
    }

    /// Test instance with its own config file (never the real one).
    #[cfg(test)]
    pub fn for_test(dir: &std::path::Path) -> Self {
        let mut s = Self::new();
        let cfg = Config { library_path: dir.join("lib"), vault_path: dir.join("old-vault"), ..Default::default() };
        s.config = Mutex::new(cfg);
        s.config_path = dir.join("config.json");
        s.transcoder = crate::transcode::Transcoder::new(dir.join("cache"));
        s
    }

    pub fn set_ctx(&self, ctx: eframe::egui::Context) {
        *self.ctx.lock().unwrap() = Some(ctx);
    }

    /// Wake the UI from another thread.
    pub fn notify(&self) {
        if let Some(c) = self.ctx.lock().unwrap().as_ref() {
            c.request_repaint();
        }
    }

    /// Ask the user for an archive's password. Blocks until they answer; None = skip the archive
    /// (also when there is no window to ask in).
    pub fn ask_password(&self, archive: &str, wrong: bool) -> Option<String> {
        let _turn = self.password_turn.lock().unwrap();
        let mut g = self.password_ask.lock().unwrap();
        *g = PasswordAsk { archive: Some(archive.to_string()), wrong, answer: None };
        self.notify();
        loop {
            if let Some(a) = g.answer.take() {
                *g = PasswordAsk::default();
                return a;
            }
            if !self.window_open.load(Ordering::SeqCst) || self.quit.load(Ordering::SeqCst) {
                *g = PasswordAsk::default();
                return None;
            }
            g = self.password_cv.wait_timeout(g, Duration::from_millis(250)).unwrap().0;
        }
    }

    /// The window's answer to `ask_password`.
    pub fn answer_password(&self, answer: Option<String>) {
        self.password_ask.lock().unwrap().answer = Some(answer);
        self.password_cv.notify_all();
    }

    /// Bring the open window to the front.
    pub fn focus_window(&self) {
        use eframe::egui::ViewportCommand;
        if let Some(c) = self.ctx.lock().unwrap().as_ref() {
            c.send_viewport_cmd(ViewportCommand::Minimized(false));
            c.send_viewport_cmd(ViewportCommand::Visible(true));
            c.send_viewport_cmd(ViewportCommand::Focus);
            // Wayland doesn't let apps raise themselves: highlight it in the taskbar.
            #[cfg(not(windows))]
            c.send_viewport_cmd(ViewportCommand::RequestUserAttention(eframe::egui::UserAttentionType::Informational));
            c.request_repaint();
        }
    }

    pub fn close_window(&self) {
        if let Some(c) = self.ctx.lock().unwrap().as_ref() {
            c.send_viewport_cmd(eframe::egui::ViewportCommand::Close);
            c.request_repaint();
        }
    }

    pub fn bump_index(&self) {
        self.index_version.fetch_add(1, Ordering::SeqCst);
        self.notify();
    }

    /// The private vault (inside the library).
    pub fn vault(&self) -> Vault {
        Vault::new(self.config.lock().unwrap().private_path())
    }

    /// The public library.
    pub fn library(&self) -> Vault {
        Vault::library(self.config.lock().unwrap().library_path.clone())
    }

    /// What the desktop window shows: the private vault when switched to it, else the public library.
    pub fn session(&self) -> Option<Arc<Session>> {
        if self.desktop_private.load(Ordering::SeqCst) {
            self.private()
        } else {
            self.public()
        }
    }

    pub fn public(&self) -> Option<Arc<Session>> {
        self.public.read().unwrap().clone()
    }

    pub fn private(&self) -> Option<Arc<Session>> {
        self.private.read().unwrap().clone()
    }

    /// Open the public library if it exists. No password needed (it gates logins only).
    pub fn open_public(&self) -> Result<bool> {
        let lib = self.library();
        if !lib.exists() {
            *self.public.write().unwrap() = None;
            return Ok(false);
        }
        let index = lib.open_plain()?;
        *self.public.write().unwrap() = Some(Arc::new(Session { vault: lib, master: zeroize::Zeroizing::new([0; 32]), index: Mutex::new(index), subs: Default::default() }));
        self.bump_index();
        Ok(true)
    }

    /// Install an opened library (plain) or vault.
    pub fn set_session(&self, s: Session) {
        let slot = if s.vault.plain { &self.public } else { &self.private };
        *slot.write().unwrap() = Some(Arc::new(s));
        self.touch();
        self.bump_index();
    }

    /// Lock the private vault; the desktop goes back to the public library.
    pub fn lock(&self) {
        *self.private.write().unwrap() = None;
        self.desktop_private.store(false, Ordering::SeqCst);
        crate::games::unmount_all(self);
        self.bump_index();
    }

    pub fn game_msg(&self, text: impl Into<String>) {
        self.game_msgs.lock().unwrap().push(text.into());
        self.notify();
    }

    /// Still the open library / unlocked vault?
    pub fn is_current(&self, s: &Arc<Session>) -> bool {
        let slot = if s.vault.plain { self.public() } else { self.private() };
        slot.is_some_and(|c| Arc::ptr_eq(&c, s))
    }

    pub fn touch(&self) {
        self.last_activity.store(now(), Ordering::Relaxed);
    }

    pub fn idle_secs(&self) -> u64 {
        now().saturating_sub(self.last_activity.load(Ordering::Relaxed))
    }

    pub fn save_config(&self) -> Result<()> {
        let cfg = self.config.lock().unwrap().clone();
        cfg.save(&self.config_path)
    }
}

/// Auto-lock after `auto_lock_minutes` of inactivity. Own thread so it works while minimized.
pub fn spawn_autolock(st: Arc<Shared>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(10));
        let mins = st.config.lock().unwrap().auto_lock_minutes as u64;
        // No auto-lock while importing or while a game drive is mounted.
        if mins == 0 || st.private().is_none() || st.importing.load(Ordering::SeqCst) || !st.mounts.lock().unwrap().is_empty() {
            continue;
        }
        if st.idle_secs() >= mins * 60 {
            st.lock();
        }
    });
}
