//! Photo/video viewer and mpv polling.

use super::seek_preview::{self, SeekHover};
use super::*;
use crate::player::{MouseButton, VideoKey};
use crate::subs;

/// How long its "±10 s" is on screen, in seconds.
const JUMP_ANIMATION: f32 = 0.7;
/// The share of the video's width, from either edge, where a double click jumps; between them is the middle.
const SIDE_AREA: f64 = 0.38;
/// Where in a video not watched yet its poster is taken, in seconds: the very start is often black.
const POSTER_AT: u32 = 2;
/// How much one notch of the wheel changes the volume, in percent.
const WHEEL_VOLUME: f64 = 5.0;
/// How long the fullscreen controls stay after the mouse stops.
const CONTROLS_LINGER: Duration = Duration::from_millis(2500);

/// A mouse click on the viewed media.
#[derive(Clone, Copy)]
struct Click {
    button: MouseButton,
    double: bool,
    /// How far across the viewing area, 0 to 1.
    share: f64,
    /// Where in the window, for the menu.
    at: egui::Pos2,
}

/// The clicks egui saw on the media this frame.
fn collect_clicks(resp: &egui::Response, out: &mut Vec<Click>) {
    let Some(at) = resp.interact_pointer_pos() else { return };
    let share = ((at.x - resp.rect.left()) / resp.rect.width()) as f64;
    // egui counts on past two: on the sides further quick clicks keep jumping, in the middle they don't
    // flip fullscreen back.
    let side = !(SIDE_AREA..=1.0 - SIDE_AREA).contains(&share);
    for (b, button) in [(PointerButton::Primary, MouseButton::Left), (PointerButton::Secondary, MouseButton::Right), (PointerButton::Middle, MouseButton::Middle)] {
        if resp.clicked_by(b) {
            out.push(Click { button, double: false, share, at });
        }
        if resp.double_clicked_by(b) || (side && resp.triple_clicked_by(b)) {
            out.push(Click { button, double: true, share, at });
        }
    }
}

impl App {
    pub(super) fn poll_player(&mut self, ctx: &egui::Context) {
        let mut events = Vec::new();
        if let Some(p) = &self.player {
            while let Ok(e) = p.events.try_recv() {
                events.push(e);
            }
        }
        for e in events {
            match e {
                PlayerEvent::Close => {
                    if self.menu.take().is_none() {
                        self.back(ctx);
                    }
                }
                PlayerEvent::Key(key) => self.video_key(key),
                PlayerEvent::Next => self.step(1),
                PlayerEvent::Prev => self.step(-1),
                PlayerEvent::Fullscreen => self.toggle_fullscreen(ctx),
                PlayerEvent::Mouse(button, double) => {
                    // mpv sends these on Windows only, where its window knows where the pointer is.
                    #[cfg(windows)]
                    let share = self.player.as_ref().map_or(0.5, |p| p.pointer_share());
                    #[cfg(not(windows))]
                    let share = 0.5;
                    #[cfg(windows)]
                    let at = self.player.as_ref().map_or(egui::Pos2::ZERO, |p| {
                        let [x, y] = p.pointer();
                        pos2(x as f32, y as f32) / ctx.pixels_per_point()
                    });
                    #[cfg(not(windows))]
                    let at = egui::Pos2::ZERO;
                    self.video_mouse(ctx, Click { button, double, share, at });
                }
                PlayerEvent::Wheel(notches) => self.video_wheel(notches as f64),
                PlayerEvent::FileLoaded => {
                    if let Some(v) = &mut self.viewer {
                        v.loaded_at = Some(Instant::now());
                        if let (true, Some(p)) = (v.poster && matches!(v.content, Content::Mpv), &self.player) {
                            p.show_play_sign();
                        }
                        // The first added file is shown; the player picks among the video's own tracks.
                        if let (Content::Mpv, Some(p)) = (&v.content, &self.player) {
                            for (i, s) in v.item.subs.iter().enumerate() {
                                let _ = p.add_sub(&s.id, &subs::file_label(&v.item.name, &s.name), i == 0);
                            }
                        }
                    }
                }
                PlayerEvent::EndFileError => {
                    if let Some(v) = &mut self.viewer {
                        if matches!(v.content, Content::Mpv) {
                            v.content = Content::Failed("Can't play this file.".into());
                        }
                    }
                }
                PlayerEvent::Shutdown => self.player = None,
            }
        }

        let showing_video = self.viewer.as_ref().is_some_and(|v| matches!(v.content, Content::Mpv));
        if showing_video {
            if let Some(p) = &self.player {
                self.video = p.state();
            }
            ctx.request_repaint_after(Duration::from_millis(250));
        }

        // Playback counts as activity for auto-lock.
        if self.last_play_check.elapsed() > Duration::from_secs(5) {
            self.last_play_check = Instant::now();
            if showing_video && !self.video.paused {
                self.shared.touch();
            }
        }
        if self.position_saved.elapsed() > Duration::from_secs(20) {
            self.position_saved = Instant::now();
            if showing_video && !self.video.paused {
                self.save_position();
            }
        }

        // Video thumbnail: grab a frame ~2 s into first playback.
        let wants_thumb = self.viewer.as_ref().is_some_and(|v| {
            v.item.kind == Kind::Video
                && v.item.thumb.is_none()
                && !v.thumb_requested
                && matches!(v.content, Content::Mpv)
                && v.loaded_at.is_some_and(|t| t.elapsed() > Duration::from_secs(2))
        });
        if wants_thumb {
            if let (Some(v), Some(p)) = (&mut self.viewer, &self.player) {
                v.thumb_requested = true;
                let (handle, st, id) = (p.handle(), self.shared.clone(), v.item.id.clone());
                std::thread::spawn(move || {
                    let Some((w, h, rgb)) = handle.screenshot_rgb() else { return };
                    let Some(img) = image::RgbImage::from_raw(w, h, rgb) else { return };
                    let Some(jpeg) = thumbs::jpeg_thumb(&image::DynamicImage::ImageRgb8(img)) else { return };
                    if let Some(sess) = st.session() {
                        if sess.set_thumb(&id, &jpeg).is_ok() {
                            st.bump_index();
                        }
                    }
                });
            }
        }
    }

    // ------------------------------------------------------------ viewer

    /// Remember where the playing video is.
    pub(super) fn save_position(&mut self) {
        let Some(v) = &self.viewer else { return };
        // Right after loading the player may not be at the start position yet.
        let settled = v.loaded_at.is_some_and(|t| t.elapsed() > Duration::from_secs(2));
        // A poster isn't watching.
        if v.poster || v.item.kind != Kind::Video || !matches!(v.content, Content::Mpv) || !settled || self.video.duration <= 0.0 {
            return;
        }
        let Some(sess) = self.shared.session() else { return };
        let id = v.item.id.clone();
        if let Err(e) = sess.set_position(&id, self.video.pos, self.video.duration) {
            return self.toast(format!("{e:#}"));
        }
        let resume = sess.find(&id).and_then(|it| it.resume);
        if let Some(it) = self.items.iter_mut().find(|it| it.id == id) {
            it.resume = resume;
        }
    }

    pub(super) fn open_viewer(&mut self, pos: usize) {
        let Some(&idx) = self.view.get(pos) else { return };
        self.viewer = Some(Viewer {
            pos,
            item: self.items[idx].clone(),
            content: Content::Loading,
            delete_armed: None,
            poster: false,
            play_from: None,
            started: None,
            loaded_at: None,
            thumb_requested: false,
        });
        self.load_current();
    }

    pub(super) fn load_current(&mut self) {
        if let Some(p) = &mut self.player {
            p.stop();
            p.set_rect(None);
        }
        self.menu = None;
        self.jump = None;
        self.seek_drag = None;
        self.video.pos = 0.0;
        self.video.duration = 0.0;
        self.release_seek_preview();
        let Some(v) = &mut self.viewer else { return };
        v.loaded_at = None;
        v.thumb_requested = false;
        v.delete_armed = None;
        match v.item.kind {
            Kind::Image => {
                v.content = Content::Loading;
                self.loader.full(v.item.id.clone(), self.max_texture);
            }
            Kind::Video => self.show_in_mpv(),
        }
    }

    pub(super) fn show_in_mpv(&mut self) {
        if self.player.is_none() && self.player_error.is_none() {
            match self.host {
                Some(h) => match Player::new(h, self.shared.clone()) {
                    Ok(p) => self.player = Some(p),
                    Err(e) => self.player_error = Some(format!("{e:#}")),
                },
                None => self.player_error = Some("window not ready".into()),
            }
        }
        let Some(v) = &mut self.viewer else { return };
        let resume = v.item.resume.map(|r| r.pos);
        let poster = v.poster && v.item.kind == Kind::Video;
        v.poster = poster;
        v.started = None;
        v.play_from = (poster && resume.is_none()).then_some(0.0);
        let start = resume.or_else(|| poster.then_some(POSTER_AT));
        v.content = match (&self.player, &self.player_error) {
            (Some(p), _) => match p.load(&v.item.id, start, poster) {
                Ok(()) => Content::Mpv,
                Err(e) => Content::Failed(format!("{e:#}")),
            },
            (None, Some(err)) => Content::Failed(format!("Player unavailable: {err}")),
            (None, None) => Content::Failed("Player unavailable.".into()),
        };
        if let (Some(s), Content::Mpv, false) = (resume, &v.content, poster) {
            self.toast(format!("Continuing at {}", fmt_time(s as f64)));
        }
    }

    pub(super) fn close_viewer(&mut self, ctx: &egui::Context) {
        if self.viewer.is_some() {
            self.save_position();
            self.shared.bump_index(); // refreshes "Continue watching"
        }
        if let Some(p) = &mut self.player {
            p.stop();
            p.set_rect(None);
        }
        self.viewer = None;
        self.release_seek_preview();
        if self.fullscreen {
            self.fullscreen = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        }
    }

    /// Whether a video is playing (or paused) in its player, not just shown as a poster.
    fn in_player(&self) -> bool {
        self.viewer.as_ref().is_some_and(|v| v.item.kind == Kind::Video && !v.poster && matches!(v.content, Content::Mpv))
    }

    /// Esc, or the back button: from fullscreen to the window, from the player to the video's poster, from
    /// there (or a photo) to the gallery.
    pub(super) fn back(&mut self, ctx: &egui::Context) {
        if self.fullscreen {
            return self.toggle_fullscreen(ctx);
        }
        if !self.in_player() {
            return self.close_viewer(ctx);
        }
        self.jump = None;
        self.save_position();
        self.shared.bump_index();
        if let (Some(v), Some(p)) = (&mut self.viewer, &self.player) {
            v.poster = true;
            v.play_from = None;
            p.set_paused(true);
            p.show_play_sign();
        }
    }

    /// Start the video shown as a poster.
    pub(super) fn play_poster(&mut self) {
        let (Some(v), Some(p)) = (&mut self.viewer, &self.player) else { return };
        if !v.poster || !matches!(v.content, Content::Mpv) {
            return;
        }
        v.poster = false;
        v.started = Some(Instant::now());
        v.loaded_at = Some(Instant::now()); // the position settles again
        p.clear_text();
        match v.play_from.take() {
            Some(at) => p.seek(at),
            // Left at the very end: again from the start.
            None if self.video.duration > 0.0 && self.video.pos >= self.video.duration - 0.25 => p.seek(0.0),
            None => {}
        }
        p.set_paused(false);
    }

    /// Space and the arrows, pressed in mpv's window.
    fn video_key(&mut self, key: VideoKey) {
        let poster = self.viewer.as_ref().is_some_and(|v| v.poster);
        match (key, poster) {
            (VideoKey::Space, true) => self.play_poster(),
            (VideoKey::Left, true) => self.step(-1),
            (VideoKey::Right, true) => self.step(1),
            _ => {
                let Some(p) = &self.player else { return };
                match key {
                    VideoKey::Space => p.toggle_pause(),
                    VideoKey::Left => p.seek_by(-5.0),
                    VideoKey::Right => p.seek_by(5.0),
                }
            }
        }
    }

    pub(super) fn step(&mut self, d: i32) {
        self.save_position();
        // From the player to the next video in the player; from a photo or a poster to a poster.
        let playing = self.in_player();
        let n = self.view.len() as i32;
        let Some(v) = &mut self.viewer else { return };
        if n == 0 {
            return;
        }
        let pos = (v.pos as i32 + d).rem_euclid(n) as usize;
        v.pos = pos;
        v.item = self.items[self.view[pos]].clone();
        v.poster = !playing;
        self.load_current();
    }

    pub(super) fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        self.fullscreen = !self.fullscreen;
        self.controls.moved = Instant::now();
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
    }

    /// A click on the photo or video. A right click opens the menu. With the left button: on a video a double
    /// click on either side jumps and a click in the middle pauses; on a photo a click on either side turns to
    /// the previous or next one; a double click in the middle is fullscreen. The second click of a double
    /// click comes as a single one too, first, so a double click leaves pause as it was.
    fn video_mouse(&mut self, ctx: &egui::Context, click: Click) {
        let Click { button, double, share, at } = click;
        let Some(kind) = self.viewer.as_ref().map(|v| v.item.kind) else { return };
        if button == MouseButton::Right {
            if !double {
                self.open_context_menu(at);
            }
            return;
        }
        // A click beside the open menu only closes it.
        if self.menu.take().is_some() {
            return;
        }
        let side = if share < SIDE_AREA {
            Some(-1)
        } else if share > 1.0 - SIDE_AREA {
            Some(1)
        } else {
            None
        };
        // A poster is clicked through like a photo; the middle starts it.
        if self.viewer.as_ref().is_some_and(|v| v.poster) {
            match (button, side, double) {
                (MouseButton::Left, Some(d), false) => self.step(d),
                (MouseButton::Left, None, false) => self.play_poster(),
                _ => {}
            }
            return;
        }
        // The rest of a double click that started the video.
        if side.is_none() && self.viewer.as_ref().and_then(|v| v.started).is_some_and(|t| t.elapsed() < Duration::from_millis(800)) {
            return;
        }
        if kind == Kind::Image {
            match (button, side, double) {
                (MouseButton::Left, Some(d), false) => self.step(d),
                (MouseButton::Left, None, true) => self.toggle_fullscreen(ctx),
                _ => {}
            }
            return;
        }
        let Some(p) = &self.player else { return };
        match (button, side, double) {
            (MouseButton::Left, Some(d), true) => {
                let secs = f64::from(self.shared.config.lock().unwrap().skip_seconds) * d as f64;
                p.seek_by(secs);
                self.jump = Some((secs, Instant::now()));
                ctx.request_repaint();
            }
            (MouseButton::Left, None, false) | (MouseButton::Middle, _, false) => p.toggle_pause(),
            (MouseButton::Left, None, true) => self.toggle_fullscreen(ctx),
            _ => {}
        }
    }

    /// The wheel over the video turns the volume up and down; `notches` may be a fraction (touchpads).
    fn video_wheel(&mut self, notches: f64) {
        if self.viewer.as_ref().is_some_and(|v| v.poster) {
            return;
        }
        let Some(p) = &self.player else { return };
        self.video.volume = (self.video.volume + notches * WHEEL_VOLUME).clamp(0.0, 130.0);
        p.set_volume(self.video.volume);
        self.jump = None; // the volume takes its place
        p.show_text(&format!("Volume {:.0}%", self.video.volume));
    }

    /// Whether the controls lie over the video now: in fullscreen they come with the mouse and go again
    /// when it rests away from them.
    fn controls_shown(&mut self, ctx: &egui::Context) -> bool {
        let c = &mut self.controls;
        #[cfg(windows)]
        {
            // mpv's window takes the mouse events, so ask where the pointer is.
            let at = crate::player::cursor_pos();
            if at != c.cursor {
                c.cursor = at;
                c.moved = Instant::now();
            }
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let (moved, over) = ctx.input(|i| (i.pointer.delta() != egui::Vec2::ZERO, i.pointer.hover_pos().is_some_and(|p| c.rect.is_some_and(|r| r.contains(p)))));
        if moved {
            c.moved = Instant::now();
        }
        let idle = c.moved.elapsed();
        let shown = over || c.held || self.seek_drag.is_some() || idle < CONTROLS_LINGER;
        if shown {
            ctx.request_repaint_after(CONTROLS_LINGER.saturating_sub(idle).max(Duration::from_millis(100)));
        }
        shown
    }

    /// The viewed item is gone from the view: show the next one, or close.
    pub(super) fn after_removed_from_view(&mut self, ctx: &egui::Context, pos: usize) {
        if self.view.is_empty() {
            self.close_viewer(ctx);
            return;
        }
        let pos = pos.min(self.view.len() - 1);
        if let Some(v) = &mut self.viewer {
            v.poster = v.poster || v.item.kind != Kind::Video;
            v.pos = pos;
            v.item = self.items[self.view[pos]].clone();
        }
        self.load_current();
    }

    pub(super) fn delete_current(&mut self, ctx: &egui::Context) {
        let Some(v) = &self.viewer else { return };
        let (id, pos) = (v.item.id.clone(), v.pos);
        if let Some(p) = &mut self.player {
            p.stop();
            p.set_rect(None);
        }
        if self.op(|s| s.delete_items(&[id])) {
            self.after_removed_from_view(ctx, pos);
        } else {
            self.load_current(); // still there
        }
    }

    /// Add subtitle files to the playing video and show the last one.
    pub(super) fn add_subs(&mut self, paths: &[PathBuf]) {
        let Some((id, video)) = self.viewer.as_ref().map(|v| (v.item.id.clone(), v.item.name.clone())) else { return };
        for path in paths {
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let mut added = None;
            let ok = self.op(|s| {
                if std::fs::metadata(path)?.len() > subs::MAX_SIZE {
                    anyhow::bail!("Subtitle file is too big");
                }
                added = s.add_sub(&id, &name, &std::fs::read(path)?)?;
                Ok(())
            });
            match (added, &self.player) {
                (Some(sub), Some(p)) => {
                    if let Err(e) = p.add_sub(&sub.id, &subs::file_label(&video, &sub.name), true) {
                        self.toast(format!("{e:#}"));
                    }
                }
                (None, _) if ok => self.toast("This video already has that subtitle."),
                _ => {}
            }
        }
    }

    /// Whether the menu of a `ui.menu_button` made in the Ui with this id is open. The button's own
    /// `inner` can't tell: egui only fills it in the frame the menu closes, never while it is open.
    fn menu_is_open(ctx: &egui::Context, bar_id: egui::Id) -> bool {
        egui::menu::BarState::load(ctx, bar_id).is_some()
    }

    /// Subtitle menu: off, the tracks, add a file. Also returns whether it is open.
    fn ui_subs_menu(p: &Player, ui: &mut egui::Ui) -> (Option<Action>, bool) {
        let mut action = None;
        let bar_id = ui.id();
        let menu = ui.menu_button("CC", |ui| {
            ui.set_min_width(220.0);
            let tracks = p.sub_tracks();
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                if ui.selectable_label(!tracks.iter().any(|t| t.selected), "Off").clicked() {
                    p.select_sub(None);
                    ui.close_menu();
                }
                for t in &tracks {
                    ui.horizontal(|ui| {
                        if ui.selectable_label(t.selected, truncate(&t.label, 40)).clicked() {
                            p.select_sub(Some(t.id));
                            ui.close_menu();
                        }
                        if let Some(f) = &t.file {
                            if ui.add(egui::Button::new(RichText::new(icon::CLOSE).color(MUTED)).frame(false)).on_hover_text("Remove from this video").clicked() {
                                action = Some(Action::RemoveSub(t.id, f.clone()));
                                ui.close_menu();
                            }
                        }
                    });
                }
            });
            ui.separator();
            if ui.add(egui::Button::new("Add subtitle file…").frame(false)).clicked() {
                action = Some(Action::AddSub);
                ui.close_menu();
            }
        });
        menu.response.on_hover_text("Subtitles (J)");
        (action, Self::menu_is_open(ui.ctx(), bar_id))
    }

    // ------------------------------------------------------------ viewer UI

    pub(super) fn ui_viewer(&mut self, ctx: &egui::Context) {
        let Some(v) = &self.viewer else { return };
        let mut action: Option<Action> = None;
        // egui's any_popup_open() doesn't know about menu buttons, so they report it themselves.
        let mut menu_open = false;
        let armed = v.delete_armed.is_some_and(|t| t.elapsed() < Duration::from_secs(3));
        let item_album = Self::album_of(&self.album_ids, &v.item).map(str::to_string);
        let is_video = matches!(v.content, Content::Mpv);
        // The controls belong to a playing video, not to a poster.
        let poster = v.poster;
        let controls = is_video && !poster;
        let dims = v.item.media.as_ref().and_then(|m| m.describe()).map(|d| format!("{d}  ·  ")).unwrap_or_default();
        let (name, meta) = (v.item.name.clone(), format!("{dims}{}  ·  {} of {}", fmt_size(v.item.size), v.pos + 1, self.view.len()));
        let item_tags = v.item.tags.clone();

        if !self.fullscreen {
            egui::TopBottomPanel::top("viewer_top").frame(bar_frame().fill(Color32::BLACK)).show_separator_line(false).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if back_button(ui, "Back (Esc)").clicked() {
                        action = Some(Action::Close);
                    }
                    ui.add_space(4.0);
                    ui.label(truncate(&name, 60));
                    ui.label(RichText::new(&meta).color(MUTED).small());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let del = if armed { ui.add(danger("Confirm delete")) } else { ico_button(ui, Ico::Trash, "Delete (Del)") };
                        if del.clicked() {
                            action = Some(Action::Delete);
                        }
                        if icon_button(ui, icon::FULLSCREEN, "Fullscreen (F)").clicked() {
                            action = Some(Action::ToggleFullscreen);
                        }
                        let bar_id = ui.id();
                        ui.menu_button(RichText::new(icon::MORE).size(16.0), |ui| {
                            ui.set_min_width(180.0);
                            if ui.button("Save as…").on_hover_text("Save a copy as a normal file (Ctrl+S)").clicked() {
                                action = Some(Action::SaveAs);
                                ui.close_menu();
                            }
                            if item_album.is_some() && ui.button("Set as cover").clicked() {
                                action = Some(Action::SetCover);
                                ui.close_menu();
                            }
                            if ui.button("Move to…").clicked() {
                                action = Some(Action::Move);
                                ui.close_menu();
                            }
                            if ui.button("Details").clicked() {
                                action = Some(Action::Details);
                                ui.close_menu();
                            }
                        });
                        menu_open |= Self::menu_is_open(ui.ctx(), bar_id);
                    });
                });
                // Unsorted media has its own tags.
                if item_album.is_none() {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        for t in &item_tags {
                            if chip(ui, &format!("#{t}  {}", icon::CLOSE)).on_hover_text("Remove tag").clicked() {
                                action = Some(Action::Untag(t.clone()));
                            }
                        }
                        if let Some(t) = tag_input(ui, &self.all_tags, &item_tags, &mut self.item_tag_input) {
                            action = Some(Action::Tag(t));
                        }
                    });
                }
            });
        }

        // Under the video in the window; over it in fullscreen, so the picture has the whole screen.
        let mut seek_hover = None;
        let overlay = controls && self.fullscreen && self.controls_shown(ctx);
        self.controls.rect = None;
        if controls && (!self.fullscreen || overlay) {
            let frame = bar_frame().fill(Color32::BLACK);
            let mut held = false;
            let mut bar = |ui: &mut egui::Ui| {
                let (a, subs_open, hover) = self.ui_video_controls(ui);
                action = a.or(action.take());
                held = subs_open;
                seek_hover = hover;
            };
            if overlay {
                let width = ctx.screen_rect().width() - frame.inner_margin.sum().x;
                let area = egui::Area::new(egui::Id::new("video_overlay")).anchor(Align2::LEFT_BOTTOM, vec2(0.0, 0.0)).fade_in(false);
                let shown = area.show(ctx, |ui| {
                    frame.show(ui, |ui| {
                        ui.set_width(width);
                        bar(ui);
                    });
                });
                self.controls.rect = Some(shown.response.rect);
            } else {
                egui::TopBottomPanel::bottom("video_controls").frame(frame).show_separator_line(false).show(ctx, bar);
            }
            menu_open |= held;
            self.controls.held = held;
        } else {
            self.controls.held = false;
        }

        let ppp = ctx.pixels_per_point();
        let mut video_rect: Option<[i32; 4]> = None;
        // What egui saw clicked. (Over the video on Windows, mpv reports the clicks instead.)
        let mut mouse: Vec<Click> = Vec::new();
        #[cfg_attr(windows, allow(unused_mut))]
        let mut wheel = 0.0;
        egui::CentralPanel::default().frame(Frame::default().fill(Color32::BLACK)).show(ctx, |ui| {
            let rect = ui.max_rect();
            let v = self.viewer.as_ref().unwrap();
            match &v.content {
                Content::Loading => {
                    ui.put(Rect::from_center_size(rect.center(), vec2(40.0, 40.0)), egui::Spinner::new().size(32.0).color(MUTED));
                }
                Content::Image(tex) => {
                    let [w, h] = tex.size();
                    let natural = vec2(w as f32, h as f32) / ppp;
                    let scale = (rect.width() / natural.x).min(rect.height() / natural.y).min(1.0);
                    let r = Rect::from_center_size(rect.center(), natural * scale);
                    let resp = ui.allocate_rect(rect, Sense::click());
                    ui.painter().image(tex.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE.gamma_multiply(v.loaded_at.map_or(1.0, |t| fade_since(ctx, t, 0.18))));
                    collect_clicks(&resp, &mut mouse);
                }
                Content::Mpv => {
                    video_rect = Some([
                        (rect.left() * ppp).round() as i32,
                        (rect.top() * ppp).round() as i32,
                        (rect.width() * ppp).round() as i32,
                        (rect.height() * ppp).round() as i32,
                    ]);
                    // Drawn by egui here, so clicks come to us too (on Windows mpv's window gets them).
                    #[cfg(not(windows))]
                    if let Some(p) = &self.player {
                        ui.painter().add(p.shape(rect));
                        let resp = ui.allocate_rect(rect, Sense::click());
                        collect_clicks(&resp, &mut mouse);
                        if resp.hovered() {
                            // egui gives points; a notch of a mouse wheel is this many.
                            let notch = ui.ctx().options(|o| o.line_scroll_speed);
                            wheel = (ui.input(|i| i.raw_scroll_delta.y) / notch) as f64;
                        }
                        // Out of the way along with the controls.
                        if self.fullscreen && !poster && !overlay && self.menu.is_none() && resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::None);
                        }
                    }
                }
                Content::Failed(msg) => {
                    let resp = ui.allocate_rect(rect, Sense::click());
                    ui.painter().text(rect.center(), Align2::CENTER_CENTER, msg, FontId::proportional(15.0), MUTED);
                    collect_clicks(&resp, &mut mouse);
                }
            }
        });
        for click in mouse {
            self.video_mouse(ctx, click);
        }
        if let (Some((secs, at)), Some(p)) = (self.jump, &self.player) {
            let t = at.elapsed().as_secs_f32() / JUMP_ANIMATION;
            if t < 1.0 {
                p.show_jump(secs, t as f64);
                ctx.request_repaint_after(Duration::from_millis(16));
            } else {
                p.clear_text();
                self.jump = None;
            }
        }
        let (picked, menu_rect) = self.ui_context_menu(ctx);
        action = picked.or(action);
        // The card over the seek bar lies over the video as well, and so do the menu and the fullscreen controls.
        let mut holes: Vec<[i32; 4]> = self.controls.rect.map(|r| seek_preview::physical(r, ppp)).into_iter().collect();
        holes.extend(menu_rect.map(|r| seek_preview::physical(r, ppp)));
        if let Some(h) = seek_hover {
            holes.push(seek_preview::physical(self.ui_seek_preview(ctx, h).expand(1.0), ppp));
        }
        // An open menu or dialog would be hidden behind the video window. The card and the controls aren't:
        // the video window gets holes where they are, and the video stays.
        let covered = menu_open || ctx.memory(|m| m.any_popup_open()) || self.dialog.is_some() || self.details.is_some();
        if let Some(p) = &mut self.player {
            p.set_rect(if covered { None } else { video_rect });
            p.set_cutouts(if covered { &[] } else { &holes });
        }

        if !ctx.wants_keyboard_input() && self.dialog.is_none() && self.details.is_none() && self.settings.is_none() {
            let player = self.player.as_ref().filter(|_| controls);
            let mut play = false;
            ctx.input(|i| {
                if i.pointer.button_pressed(PointerButton::Extra1) {
                    action = Some(Action::Step(-1));
                } else if i.pointer.button_pressed(PointerButton::Extra2) {
                    action = Some(Action::Step(1));
                }
                if i.key_pressed(Key::Escape) && self.menu.is_some() {
                    self.menu = None;
                } else if i.key_pressed(Key::Escape) {
                    action = Some(Action::Close);
                } else if i.key_pressed(Key::PageUp) {
                    action = Some(Action::Step(-1));
                } else if i.key_pressed(Key::PageDown) {
                    action = Some(Action::Step(1));
                } else if i.key_pressed(Key::F) || i.key_pressed(Key::F11) {
                    action = Some(Action::ToggleFullscreen);
                } else if i.modifiers.command && i.key_pressed(Key::S) {
                    action = Some(Action::SaveAs);
                } else if i.key_pressed(Key::Delete) {
                    action = Some(Action::Delete);
                } else if let Some(p) = player {
                    if i.key_pressed(Key::Space) || i.key_pressed(Key::K) {
                        p.toggle_pause();
                    } else if i.key_pressed(Key::ArrowLeft) {
                        p.seek_by(-5.0);
                    } else if i.key_pressed(Key::ArrowRight) {
                        p.seek_by(5.0);
                    } else if i.key_pressed(Key::ArrowUp) {
                        p.set_volume(self.video.volume + 5.0);
                    } else if i.key_pressed(Key::ArrowDown) {
                        p.set_volume(self.video.volume - 5.0);
                    } else if i.key_pressed(Key::M) {
                        p.toggle_mute();
                    } else if i.key_pressed(Key::J) {
                        p.cycle_sub();
                    }
                } else if i.key_pressed(Key::ArrowLeft) {
                    action = Some(Action::Step(-1));
                } else if i.key_pressed(Key::ArrowRight) {
                    action = Some(Action::Step(1));
                } else if poster && (i.key_pressed(Key::Space) || i.key_pressed(Key::K) || i.key_pressed(Key::Enter)) {
                    play = true;
                }
            });
            if play {
                self.play_poster();
            }
        }

        if wheel != 0.0 {
            self.video_wheel(wheel);
        }
        match action {
            Some(Action::Close) => self.back(ctx),
            Some(Action::Step(d)) => self.step(d),
            Some(Action::ToggleFullscreen) => self.toggle_fullscreen(ctx),
            Some(Action::Delete) => {
                if armed {
                    self.delete_current(ctx);
                } else if let Some(v) = &mut self.viewer {
                    v.delete_armed = Some(Instant::now());
                }
            }
            Some(Action::Move) => {
                if let Some(id) = self.viewer.as_ref().map(|v| v.item.id.clone()) {
                    self.open_move(vec![id], None);
                }
            }
            Some(Action::SaveAs) => self.save_current_as(),
            Some(Action::Details) => {
                if let Some(it) = self.viewer.as_ref().map(|v| v.item.clone()) {
                    self.open_media_details(&it);
                }
            }
            Some(Action::AddSub) => {
                if let Some(files) = rfd::FileDialog::new().set_title("Subtitles").add_filter("Subtitles", subs::EXTENSIONS).pick_files() {
                    self.add_subs(&files);
                }
            }
            Some(Action::RemoveSub(track, file)) => {
                if let Some(id) = self.viewer.as_ref().map(|v| v.item.id.clone()) {
                    if let Some(p) = &self.player {
                        p.remove_sub(track);
                    }
                    self.op(|s| s.remove_sub(&id, &file));
                            }
            }
            Some(Action::Tag(t)) => self.tag_current(ctx, &[t], &[]),
            Some(Action::Untag(t)) => self.tag_current(ctx, &[], &[t]),
            Some(Action::SetCover) => {
                if let (Some(album), Some(id)) = (item_album, self.viewer.as_ref().map(|v| v.item.id.clone())) {
                    if self.op(|s| s.set_album_cover(&album, &id)) {
                        self.toast("Cover set");
                    }
                }
            }
            None => {}
        }
    }

    /// Add/remove tags on the viewed item; it may drop out of a tag-filtered view.
    pub(super) fn tag_current(&mut self, ctx: &egui::Context, add: &[String], remove: &[String]) {
        let Some((id, pos)) = self.viewer.as_ref().map(|v| (v.item.id.clone(), v.pos)) else { return };
        if self.op(|s| s.tag_items(std::slice::from_ref(&id), add, remove)) && !self.view.iter().any(|&i| self.items[i].id == id) {
            self.after_removed_from_view(ctx, pos);
        }
    }

    /// Play/pause, seek bar, time, volume, prev/next. Also returns whether the subtitle menu is open, and
    /// where the pointer is on the seek bar if it is there.
    pub(super) fn ui_video_controls(&mut self, ui: &mut egui::Ui) -> (Option<Action>, bool, Option<SeekHover>) {
        let Some(p) = &self.player else { return (None, false, None) };
        let st = self.video;
        let mut action = None;
        let mut subs_open = false;
        let mut hover = None;
        ui.horizontal(|ui| {
            if icon_button(ui, icon::PREV, "Previous (PgUp)").clicked() {
                action = Some(Action::Step(-1));
            }
            let play = if st.paused { icon::PLAY } else { icon::PAUSE };
            let btn = egui::Button::new(RichText::new(play).size(18.0).color(Color32::WHITE)).min_size(vec2(38.0, 34.0));
            if ui.add(btn).on_hover_text("Play / pause (Space)").clicked() {
                p.toggle_pause();
            }
            if icon_button(ui, icon::NEXT, "Next (PgDn)").clicked() {
                action = Some(Action::Step(1));
            }
            ui.add_space(6.0);

            let shown = self.seek_drag.unwrap_or(st.pos);
            ui.label(RichText::new(fmt_time(shown)).monospace().color(TEXT));

            // Right side first so the seek bar takes what's left.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mut vol = st.volume;
                ui.spacing_mut().slider_width = 90.0;
                if ui.add(egui::Slider::new(&mut vol, 0.0..=100.0).show_value(false)).changed() {
                    p.set_volume(vol);
                }
                let vi = if st.muted || st.volume <= 0.0 { icon::MUTED } else { icon::VOLUME };
                if icon_button(ui, vi, "Mute (M)").clicked() {
                    p.toggle_mute();
                }
                let (a, open) = Self::ui_subs_menu(p, ui);
                action = a.or(action.take());
                subs_open = open;
                ui.add_space(6.0);
                ui.label(RichText::new(fmt_time(st.duration)).monospace().color(MUTED));

                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let dur = st.duration.max(0.01);
                    let mut pos = shown.clamp(0.0, dur);
                    ui.spacing_mut().slider_width = (ui.available_width() - 8.0).max(60.0);
                    let r = ui.add(egui::Slider::new(&mut pos, 0.0..=dur).show_value(false).trailing_fill(true));
                    if r.dragged() {
                        self.seek_drag = Some(pos);
                    }
                    if r.drag_stopped() || (r.changed() && !r.dragged()) {
                        p.seek(pos);
                        self.video.pos = pos;
                        self.seek_drag = None;
                    }
                    // Nothing to point at in a video that hasn't loaded yet.
                    if st.duration > 0.0 && (r.hovered() || r.dragged()) {
                        if let Some(at) = ui.input(|i| i.pointer.latest_pos()) {
                            hover = Some(SeekHover { x: at.x, bar_top: r.rect.top(), frac: seek_preview::rail_fraction(at.x, r.rect) });
                        }
                    }
                });
            });
        });
        (action, subs_open, hover)
    }
}
