//! egui UI. App state lives here; each screen is its own file (auth, albums, album, viewer, game_list, settings, …).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, FontId, Frame, Key, Layout, Margin, PointerButton, Rect, RichText, Sense, Stroke,
    TextureHandle,
};
#[cfg(not(windows))]
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
#[cfg(windows)]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use zeroize::Zeroize;

use crate::fonts::{self, icon};
use crate::games::{self, Found, MountState, Scan};
use crate::importer;
use crate::index::{normalize_tag, Album, Game, Item, Kind};
use crate::loader::{Done, Loader};
use crate::player::{Player, PlayerEvent, VideoHost, VideoState};
use crate::shared::{Session, Shared};
use crate::thumbs;
use crate::vault::Vault;

mod album;
mod albums;
mod context_menu;
mod auth;
mod data;
mod details;
mod dialogs;
mod game_list;
mod import;
mod motion;
mod move_to;
mod seek_preview;
mod settings;
mod shell;
mod updates;
mod tag_filter;
mod theme;
mod viewer;
mod widgets;
#[cfg(all(test, not(windows)))]
mod window_test;

use import::BUSY;
use motion::*;
use move_to::MoveDialog;
use tag_filter::*;
use theme::*;
use widgets::*;

// ------------------------------------------------------------ state

#[derive(PartialEq, Clone, Copy)]
enum Screen {
    Setup,
    Gallery,
}

/// Albums home, the contents of one album (None = Unsorted), or games.
#[derive(PartialEq, Clone)]
enum Place {
    Albums,
    Album(Option<String>),
    Games,
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Library,
    Private,
    Games,
}

/// Hidden private unlock (or first-time create).
#[derive(Default)]
struct PrivatePrompt {
    create: bool,
    pw1: String,
    pw2: String,
    msg: String,
    task: Option<Task>,
}

enum GameDialog {
    Scanning(Receiver<Result<Scan, String>>),
    Add { scan: Scan, name: String, exe: usize, cover: Option<PathBuf>, err: String },
    Edit {
        id: String,
        name: String,
        exes: Vec<String>,
        exe: usize,
        letters: Vec<(char, bool)>,
        letter: char,
        tags: Vec<String>,
        tag_input: String,
        err: String,
    },
    Delete { id: String, name: String },
    /// How to get it; closes by itself once it is installed.
    NeedVeraCrypt,
    /// Several games at once: scanned one after the other, reviewed here, then added in a queue.
    Bulk(Bulk),
}

struct Bulk {
    /// Results still arriving while it scans; None once all are in.
    rx: Option<Receiver<Found>>,
    /// How many things are being scanned.
    expect: usize,
    items: Vec<BulkItem>,
    /// Name and reason for what is not a game.
    skipped: Vec<(String, String)>,
    /// Tags every added game starts with.
    tags: Vec<String>,
    tag_input: String,
    delete: bool,
    err: String,
}

struct BulkItem {
    scan: Scan,
    name: String,
    exe: usize,
    pick: bool,
    /// A game with this name is already there (unticked to start with).
    dup: bool,
}

enum GameAct {
    Play(Game),
    Stop(String),
    Browse(Game),
    Edit(Game),
    Details(Game),
    Delete(Game),
    SetCover(String),
    RemoveCover(String),
    Tag(Game, String),
}

#[derive(PartialEq, Clone, Copy)]
enum Filter {
    All,
    Image,
    Video,
}

struct AlbumCard {
    id: Option<String>,
    name: String,
    tags: Vec<String>,
    photos: usize,
    videos: usize,
    /// Thumbnail object id of the cover.
    cover: Option<String>,
    /// Added time of the cover candidate (the newest item with a thumbnail).
    cover_at: u64,
    /// Newest added / file date of its media.
    latest: u64,
    latest_date: u64,
}

enum Content {
    Loading,
    Image(TextureHandle),
    /// Shown by mpv (videos, or images we can't decode).
    Mpv,
    Failed(String),
}

struct Viewer {
    pos: usize,
    item: Item,
    content: Content,
    delete_armed: Option<Instant>,
    /// A video that is shown but not started: its frame with a play sign, browsed past like a photo.
    poster: bool,
    /// The poster isn't where playing begins: jump there when it starts.
    play_from: Option<f64>,
    /// When it was started from the poster.
    started: Option<Instant>,
    loaded_at: Option<Instant>,
    thumb_requested: bool,
}

/// The video controls while they lie over a fullscreen video.
struct Controls {
    /// When the mouse last moved.
    moved: Instant,
    /// Where they were drawn last frame.
    rect: Option<Rect>,
    /// A menu of theirs is open.
    held: bool,
    /// Pointer position on the screen.
    #[cfg(windows)]
    cursor: [i32; 2],
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            moved: Instant::now(),
            rect: None,
            held: false,
            #[cfg(windows)]
            cursor: [0; 2],
        }
    }
}

#[derive(Clone)]
enum MoveTarget {
    To(Option<String>),
    New(String),
}

enum Action {
    Close,
    Step(i32),
    ToggleFullscreen,
    Delete,
    Move,
    SetCover,
    SaveAs,
    Details,
    Tag(String),
    Untag(String),
    AddSub,
    /// Player track, object id.
    RemoveSub(i64, String),
}

enum SelAction {
    Export,
    Move,
    Delete,
    Tag(String),
    Untag(String),
}

/// Media to move to another space.
struct Moving {
    ids: Vec<String>,
    target: MoveTarget,
    /// The whole album.
    album: Option<String>,
    to: Arc<Session>,
    /// `to` belongs to another library folder.
    outside: bool,
    /// Name of the destination.
    place: String,
}

enum Dialog {
    Move(Box<MoveDialog>),
    /// Private → a library: not encrypted from then on.
    Publish { moving: Moving, what: String },
    NewAlbum { name: String, err: String },
    Rename { id: String, name: String, err: String },
    DeleteAlbum { id: String, name: String },
}

enum TileClick {
    Plain(usize),
    Toggle(usize),
    Range(usize),
}

type Task = Receiver<Result<(), String>>;

struct SettingsForm {
    /// Password fields are folded away until asked for.
    edit_net: bool,
    edit_master: bool,
    auto_lock: u32,
    delete_after: bool,
    skip: u32,
    /// Phone video: days kept, size limit in MB (0 = none), and what is stored now (files, bytes).
    cache_days: u32,
    cache_mb: u64,
    cache_stat: Option<(u64, u64)>,
    cache_at: Option<std::time::Instant>,
    check_updates: bool,
    /// Port as typed; applied with the Save button next to it.
    port_text: String,
    port_msg: String,
    port_ok: bool,
    /// Linux: the password dialog for a low port is open; the port is saved when it is allowed.
    port_task: Option<(u16, Task)>,
    /// The library has a network password.
    has_net_pw: bool,
    /// Phone access was switched on without a network password: it starts once that is set.
    enable_net: bool,
    /// Put the cursor in the network password field.
    focus_net: bool,
    net1: String,
    net2: String,
    net_msg: String,
    net_ok: bool,
    /// "Install as app": which of the two QR codes is shown (one at a time).
    pwa_step: u8,
    net_task: Option<Task>,
    old: String,
    new1: String,
    new2: String,
    msg: String,
    ok: bool,
    task: Option<Task>,
}

struct Closing {
    started: Instant,
    locked: Receiver<()>,
    lock_done: bool,
}

pub struct App {
    shared: Arc<Shared>,
    screen: Screen,
    /// What the player draws on.
    host: Option<VideoHost>,
    /// Closing: waiting for mpv to shut down and the vault to lock before the window goes.
    closing: Option<Closing>,
    close_ready: bool,

    // setup / unlock
    path: String,
    msg: String,
    msg_ok: bool,
    task: Option<Task>,
    move_old: bool,

    // private space
    in_private: bool,
    private_prompt: Option<PrivatePrompt>,
    title_clicks: Vec<Instant>,

    // data
    items: Vec<Item>,
    albums: Vec<Album>,
    album_ids: HashSet<String>,
    index_version: u64,

    // albums home
    place: Place,
    cards: Vec<AlbumCard>,
    card_view: Vec<usize>,
    album_query: String,
    /// Tag filter (home and Unsorted), and the tags it offers here.
    tags: TagFilter,
    facets: Vec<Facet>,
    sort_by: crate::config::SortBy,
    sort_desc: bool,
    /// Albums and media (public and private): picture grid, or one row each.
    library_view: crate::config::ViewMode,
    all_tags: Vec<String>,
    item_tag_input: String,

    // games
    games: Vec<Game>,
    game_sort_by: crate::config::GameSortBy,
    game_sort_desc: bool,
    game_view: crate::config::ViewMode,
    game_dialog: Option<GameDialog>,
    game_query: String,
    vc_ok: bool,
    /// Last look for VeraCrypt while it is missing.
    vc_checked: Instant,
    /// Game tags (own list and filter, separate from media tags).
    game_tags: Vec<String>,
    game_filter: TagFilter,
    game_tag_input: String,

    // album contents
    filter: Filter,
    query: String,
    view: Vec<usize>,
    counts: (usize, usize),
    selected: HashSet<String>,
    anchor: Option<usize>,
    delete_sel_armed: Option<Instant>,
    tag_input: String,

    // thumbnails
    /// Texture, frame it was last drawn, when it was loaded (it fades in).
    textures: HashMap<String, (TextureHandle, u64, Instant)>,
    pending: HashSet<String>,
    failed: HashSet<String>,
    frame_no: u64,
    loader: Loader,
    max_texture: u32,

    // viewer
    viewer: Option<Viewer>,
    fullscreen: bool,
    controls: Controls,
    /// The "±10 s" being animated over the video: the jump and when it was made.
    jump: Option<(f64, Instant)>,
    /// Open by a right click on the viewed media.
    menu: Option<context_menu::ContextMenu>,
    player: Option<Player>,
    player_error: Option<String>,
    last_play_check: Instant,
    /// When the position of the playing video was last saved.
    position_saved: Instant,
    /// Videos to continue, last watched first (positions in `items`).
    unfinished: Vec<usize>,
    video: VideoState,
    seek_drag: Option<f64>,

    dialog: Option<Dialog>,
    /// The details of a photo, a video or a game (right-click, or ⋯).
    details: Option<details::Details>,
    /// The picture over the video seek bar (and the hidden mpv that makes it).
    seek_preview: seek_preview::SeekPreview,
    settings: Option<SettingsForm>,
    toast: Option<(String, Instant)>,
    /// Password being typed for an archive the importer asked about.
    archive_pw: String,
    /// The "new version" window is open, and the version already announced with a toast.
    update_open: bool,
    update_seen: Option<String>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, shared: Arc<Shared>) -> Self {
        style(&cc.egui_ctx);
        shared.set_ctx(cc.egui_ctx.clone());

        let lib = shared.library();
        // No desktop login: the library opens directly (its password is only for network access).
        let screen = if lib.exists() && shared.public().is_some() { Screen::Gallery } else { Screen::Setup };
        shared.desktop_private.store(false, Ordering::SeqCst);
        let max_texture = cc.egui_ctx.input(|i| i.max_texture_side).min(8192) as u32;
        let (match_all, game_match_all, sort_by, sort_desc, game_sort_by, game_sort_desc, library_view, game_view) = {
            let c = shared.config.lock().unwrap();
            (c.tag_match_all, c.game_tag_match_all, c.sort_by, c.sort_desc, c.game_sort_by, c.game_sort_desc, c.library_view, c.game_view)
        };
        let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 6);

        let mut app = Self {
            loader: Loader::new(shared.clone(), workers),
            path: lib.root.display().to_string(),
            shared,
            screen,
            host: None,
            closing: None,
            close_ready: false,
            msg: String::new(),
            msg_ok: false,
            task: None,
            move_old: true,
            in_private: false,
            private_prompt: None,
            title_clicks: Vec::new(),
            items: Vec::new(),
            albums: Vec::new(),
            album_ids: HashSet::new(),
            index_version: u64::MAX,
            place: Place::Albums,
            cards: Vec::new(),
            card_view: Vec::new(),
            album_query: String::new(),
            tags: TagFilter::new(match_all, false),
            facets: Vec::new(),
            sort_by,
            sort_desc,
            library_view,
            all_tags: Vec::new(),
            item_tag_input: String::new(),
            games: Vec::new(),
            game_sort_by,
            game_sort_desc,
            game_view,
            game_dialog: None,
            game_query: String::new(),
            vc_ok: false,
            vc_checked: Instant::now(),
            game_tags: Vec::new(),
            game_filter: TagFilter::new(game_match_all, true),
            game_tag_input: String::new(),
            filter: Filter::All,
            query: String::new(),
            view: Vec::new(),
            counts: (0, 0),
            selected: HashSet::new(),
            anchor: None,
            delete_sel_armed: None,
            tag_input: String::new(),
            textures: HashMap::new(),
            pending: HashSet::new(),
            failed: HashSet::new(),
            frame_no: 0,
            max_texture,
            viewer: None,
            fullscreen: false,
            controls: Controls::default(),
            jump: None,
            menu: None,
            player: None,
            player_error: None,
            last_play_check: Instant::now(),
            position_saved: Instant::now(),
            unfinished: Vec::new(),
            video: VideoState::default(),
            seek_drag: None,
            dialog: None,
            details: None,
            seek_preview: Default::default(),
            settings: None,
            toast: None,
            archive_pw: String::new(),
            update_open: false,
            update_seen: None,
        };
        if app.screen == Screen::Gallery {
            app.enter_gallery();
        }
        app
    }

    fn set_msg(&mut self, text: impl Into<String>, ok: bool) {
        self.msg = text.into();
        self.msg_ok = ok;
    }

    fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now()));
    }

    // ------------------------------------------------------------ background polling

    fn poll_loader(&mut self, ctx: &egui::Context) {
        while let Ok(done) = self.loader.rx.try_recv() {
            match done {
                Done::Thumb(tid, Some(img)) => {
                    self.pending.remove(&tid);
                    let tex = ctx.load_texture(format!("t{tid}"), img, egui::TextureOptions::LINEAR);
                    self.textures.insert(tid, (tex, self.frame_no, Instant::now()));
                }
                Done::Thumb(tid, None) => {
                    self.pending.remove(&tid);
                    self.failed.insert(tid);
                }
                Done::Full(id, res) => {
                    let Some(v) = &mut self.viewer else { continue };
                    if v.item.id != id || !matches!(v.content, Content::Loading) {
                        continue;
                    }
                    match res {
                        Ok(img) => {
                            v.loaded_at = Some(Instant::now());
                            v.content = Content::Image(ctx.load_texture(format!("f{id}"), img, egui::TextureOptions::LINEAR));
                        }
                        // HEIC, AVIF etc. → let mpv try.
                        Err(_) => self.show_in_mpv(),
                    }
                }
            }
        }
        if self.textures.len() > 1200 {
            let cutoff = self.frame_no.saturating_sub(300);
            self.textures.retain(|_, (_, f, _)| *f >= cutoff);
        }
    }

    fn poll_task(task: &mut Option<Task>) -> Option<Result<(), String>> {
        let res = task.as_ref()?.try_recv().ok()?;
        *task = None;
        Some(res)
    }
}

#[cfg(windows)]
fn video_host(frame: &eframe::Frame) -> Option<VideoHost> {
    match frame.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(w) => Some(w.hwnd.get()),
        _ => None,
    }
}

#[cfg(not(windows))]
fn video_host(frame: &eframe::Frame) -> Option<VideoHost> {
    Some(match frame.display_handle().ok()?.as_raw() {
        RawDisplayHandle::Wayland(d) => VideoHost::Wayland(d.display.as_ptr()),
        RawDisplayHandle::Xlib(d) => d.display.map_or(VideoHost::Other, |p| VideoHost::X11(p.as_ptr())),
        _ => VideoHost::Other,
    })
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.frame_no += 1;
        if self.host.is_none() {
            self.host = video_host(frame);
        }

        // The mpv video window is a child of ours, run by mpv's thread: destroying our window
        // while mpv is still shutting down hangs the UI thread. Stop mpv and lock the vault
        // (VeraCrypt unmount can take seconds) first, keep pumping messages, then close.
        if ctx.input(|i| i.viewport().close_requested()) && !self.close_ready {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.closing.is_none() {
                self.save_position();
                if let Some(p) = &self.player {
                    p.quit();
                }
                let (tx, rx) = mpsc::channel();
                let st = self.shared.clone();
                std::thread::spawn(move || {
                    st.lock();
                    let _ = tx.send(());
                });
                self.closing = Some(Closing { started: Instant::now(), locked: rx, lock_done: false });
            }
        }
        if self.closing.is_some() {
            self.poll_player(ctx); // drops the player on its Shutdown event
            let c = self.closing.as_mut().unwrap();
            if !c.lock_done && c.locked.try_recv().is_ok() {
                c.lock_done = true;
            }
            let player_done = self.player.is_none() || c.started.elapsed() > Duration::from_secs(3);
            if (c.lock_done && player_done) || c.started.elapsed() > Duration::from_secs(20) {
                self.close_ready = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.centered_and_justified(|ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Closing…");
                    });
                });
            });
            ctx.request_repaint_after(Duration::from_millis(50));
            return;
        }

        if ctx.input(|i| !i.events.is_empty() || i.pointer.is_moving()) {
            self.shared.touch();
        }

        if self.in_private && self.shared.private().is_none() {
            self.lock_now(ctx, "Private locked.");
        }

        crate::tray::refresh();
        self.poll_player(ctx);
        self.poll_loader(ctx);
        let msgs: Vec<String> = self.shared.game_msgs.lock().unwrap().drain(..).collect();
        if let Some(m) = msgs.into_iter().last() {
            self.toast(m);
        }

        match self.screen {
            Screen::Setup => self.ui_setup(ctx),
            Screen::Gallery => self.ui_gallery(ctx),
        }
        if self.screen == Screen::Gallery {
            self.handle_drop(ctx);
        }

        ctx.request_repaint_after(Duration::from_secs(1));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.player = None;
        self.shared.window_open.store(false, Ordering::SeqCst);
        // Closing the window locks the private vault.
        self.shared.lock();
    }
}
