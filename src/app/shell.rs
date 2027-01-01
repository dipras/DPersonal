//! Gallery shell: routing, top-bar tools, tabs, progress, toasts.

use super::*;

impl App {
    // ------------------------------------------------------------ gallery shell

    pub(super) fn ui_gallery(&mut self, ctx: &egui::Context) {
        if self.shared.index_version.load(Ordering::SeqCst) != self.index_version {
            self.reload_items();
        }
        if self.viewer.is_some() {
            self.ui_viewer(ctx);
        } else {
            match self.place {
                Place::Albums => self.ui_albums(ctx),
                Place::Album(_) => self.ui_album(ctx),
                Place::Games => self.ui_games(ctx),
            }
        }
        if self.screen == Screen::Gallery {
            self.ui_dialog(ctx);
            self.ui_game_dialog(ctx);
            self.ui_details(ctx);
            self.ui_settings(ctx);
            self.ui_update(ctx);
            self.poll_update(ctx);
            self.ui_private_prompt(ctx);
            self.ui_toast(ctx);
        }
    }

    /// Right side of the top bar, the same on every page: search, sort, Add, Settings, Lock. Returns true if Lock was clicked.
    pub(super) fn toolbar_right(&mut self, ui: &mut egui::Ui) -> bool {
        enum Add {
            Files,
            Folder,
            Album,
        }
        let (mut lock, mut add) = (false, None);
        let owner = self.shared.private().is_some();
        let home = self.place == Place::Albums;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if owner && ico_button(ui, Ico::Lock, "Lock private").clicked() {
                lock = true;
            }
            if icon_button(ui, icon::SETTINGS, "Settings").clicked() {
                self.open_settings();
            }
            self.update_pill(ui);
            let importing = self.shared.importing.load(Ordering::SeqCst);
            ui.add_enabled_ui(!importing, |ui| {
                egui::menu::menu_custom_button(ui, primary("+  Add"), |ui| {
                    ui.set_min_width(170.0);
                    if ui.button("Files…").on_hover_text("Media, subtitles, ZIP, RAR or 7z. Or drop them in the window.").clicked() {
                        add = Some(Add::Files);
                        ui.close_menu();
                    }
                    if ui.button("Folder…").on_hover_text("A folder becomes an album; its subfolders become albums").clicked() {
                        add = Some(Add::Folder);
                        ui.close_menu();
                    }
                    if home && ui.button("New album…").clicked() {
                        add = Some(Add::Album);
                        ui.close_menu();
                    }
                });
            });
            self.ui_sort(ui);
            self.ui_view_toggle(ui);
            let find = self.find_pressed(ui.ctx());
            let (text, hint) = if home { (&mut self.album_query, "Search") } else { (&mut self.query, "Search files") };
            if fold_field(ui, if home { "search_home" } else { "search_files" }, Ico::Search, "Search (Ctrl+F)", text, hint, 220.0, find).is_some_and(|r| r.changed()) {
                if home {
                    self.refilter();
                } else {
                    self.recompute_view();
                }
            }
        });
        match add {
            Some(Add::Files) => self.pick_files(),
            Some(Add::Folder) => self.pick_folder(),
            Some(Add::Album) => self.dialog = Some(Dialog::NewAlbum { name: String::new(), err: String::new() }),
            None => {}
        }
        lock
    }

    /// Ctrl+F, unless something is open over the page.
    pub(super) fn find_pressed(&self, ctx: &egui::Context) -> bool {
        let covered = self.dialog.is_some() || self.game_dialog.is_some() || self.details.is_some() || self.settings.is_some() || self.private_prompt.is_some();
        !covered && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::F))
    }

    /// Fade for the page content; starts over on every page change.
    pub(super) fn page_fade(&self, ctx: &egui::Context) -> f32 {
        let page = match &self.place {
            Place::Albums => "home",
            Place::Album(id) => id.as_deref().unwrap_or("unsorted"),
            Place::Games => "games",
        };
        appear(ctx, ("page", page, self.in_private), 0.22)
    }

    pub(super) fn open_settings(&mut self) {
        let c = self.shared.config.lock().unwrap().clone();
        let has_net_pw = self.shared.library().has_password();
        // On, but this library has no password yet (it was changed): ask for one.
        let enable_net = c.server_enabled && !has_net_pw;
        self.settings = Some(SettingsForm {
            edit_net: enable_net,
            enable_net,
            focus_net: enable_net,
            edit_master: false,
            auto_lock: c.auto_lock_minutes,
            delete_after: c.delete_after_import,
            skip: c.skip_seconds,
            cache_days: c.transcode_ttl_days,
            cache_mb: c.transcode_cap_mb,
            cache_stat: None,
            cache_at: None,
            check_updates: c.check_updates,
            port_text: c.server_port.to_string(),
            port_msg: String::new(),
            port_ok: false,
            port_task: None,
            has_net_pw,
            net1: String::new(),
            net2: String::new(),
            net_msg: String::new(),
            net_ok: false,
            pwa_step: 0,
            net_task: None,
            old: String::new(),
            new1: String::new(),
            new2: String::new(),
            msg: String::new(),
            ok: false,
            task: None,
        });
    }

    /// Title (5 clicks = private), then Library | Private | Games once private is unlocked.
    pub(super) fn ui_tabs(&mut self, ui: &mut egui::Ui) {
        let title = ui.add(egui::Label::new(RichText::new("DPersonal").size(17.0).strong()).sense(Sense::click()));
        if title.clicked() {
            self.title_clicked();
        }
        if self.shared.private().is_none() {
            return;
        }
        ui.add_space(6.0);
        let cur = if self.place == Place::Games {
            Tab::Games
        } else if self.in_private {
            Tab::Private
        } else {
            Tab::Library
        };
        let mut tabs = vec![(Tab::Library, "Library".to_string()), (Tab::Private, "Private".to_string())];
        if cfg!(windows) {
            tabs.push((Tab::Games, "Games".to_string())); // Windows programs in VeraCrypt containers
        }
        match segmented(ui, cur, &tabs) {
            Some(Tab::Library) => self.switch_space(false),
            Some(Tab::Private) => {
                if self.in_private {
                    self.go_home();
                } else {
                    self.switch_space(true);
                }
            }
            Some(Tab::Games) => {
                if !self.in_private {
                    self.switch_space(true);
                }
                self.open_games();
            }
            None => {}
        }
    }

    /// The importer is waiting for an archive's password: ask for it.
    fn ui_archive_password(&mut self, ctx: &egui::Context) {
        let (name, wrong) = {
            let g = self.shared.password_ask.lock().unwrap();
            match (&g.archive, g.answer.is_some()) {
                (Some(n), false) => (n.clone(), g.wrong),
                _ => {
                    self.archive_pw.clear();
                    return;
                }
            }
        };
        let mut answer: Option<Option<String>> = None;
        // Something else (the games' review dialog) may be open and clicked on: the question must stay in front,
        // since the scan or import waits for the answer.
        ctx.move_to_top(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("archive_password")));
        modal(ctx, "archive_password", 380.0, |ui| {
            modal_title(ui, "Password needed");
            ui.label(RichText::new(truncate(&name, 44)).color(MUTED));
            ui.add_space(8.0);
            let r = password_hint(ui, &mut self.archive_pw, "Archive password");
            r.request_focus();
            if wrong {
                ui.add_space(4.0);
                ui.label(RichText::new("That password doesn't open the archive.").color(DANGER).small());
            }
            ui.add_space(10.0);
            let submit = ctx.input(|i| i.key_pressed(Key::Enter));
            ui.horizontal(|ui| {
                if (ui.add_enabled(!self.archive_pw.is_empty(), primary("Open")).clicked() || submit) && !self.archive_pw.is_empty() {
                    answer = Some(Some(std::mem::take(&mut self.archive_pw)));
                }
                if ui.button("Skip this archive").clicked() || ctx.input(|i| i.key_pressed(Key::Escape)) {
                    answer = Some(None);
                }
            });
        });
        if let Some(a) = answer {
            self.archive_pw.clear();
            self.shared.answer_password(a);
        }
    }

    /// One quiet line at the bottom while something is imported, exported or moved. Details on hover.
    pub(super) fn ui_progress(&mut self, ctx: &egui::Context) {
        self.ui_archive_password(ctx);
        let current = self.shared.progress.lock().unwrap().clone();
        let shown = current.is_some();
        let p = current.unwrap_or_default();
        let running = !p.finished && p.total > 0;
        let mut dismiss = false;
        // Done without errors: goes away by itself.
        if shown && p.finished && p.errors.is_empty() && on_screen(ctx, "progress_done") > 4.0 {
            dismiss = true;
        }
        egui::TopBottomPanel::bottom("progress").frame(bar_frame()).show_separator_line(false).show_animated(ctx, shown, |ui| {
            let title = if !p.title.is_empty() {
                p.title.clone()
            } else if !p.finished {
                if p.total == 0 {
                    "Scanning…".to_string()
                } else {
                    format!("Importing {} of {}", (p.done + 1).min(p.total), p.total)
                }
            } else if p.total == 0 && p.errors.is_empty() {
                "No media found".to_string()
            } else {
                let mut parts = vec![format!("{} imported", p.imported)];
                if p.duplicates > 0 {
                    parts.push(format!("{} duplicates skipped", p.duplicates));
                }
                if !p.errors.is_empty() {
                    parts.push(format!("{} failed", p.errors.len()));
                }
                parts.join("  ·  ")
            };
            let row = ui.horizontal(|ui| {
                ui.set_min_height(22.0);
                ui.label(RichText::new(title).size(13.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if p.finished {
                        if ui.add(egui::Button::new(RichText::new(icon::CLOSE).size(12.0).color(MUTED)).min_size(vec2(24.0, 22.0))).on_hover_text("Dismiss").clicked() {
                            dismiss = true;
                        }
                    } else if running {
                        let mut info = format!("{:.0}%", p.total_fraction() * 100.0);
                        if let Some(e) = p.eta() {
                            info += &format!("  ·  {} left", fmt_eta(e));
                        }
                        ui.label(RichText::new(info).size(13.0).color(MUTED));
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add(egui::Label::new(RichText::new(&p.current).size(13.0).color(MUTED)).truncate());
                        });
                    }
                });
            });
            if running {
                row.response.on_hover_ui(|ui| {
                    if !p.phase.is_empty() {
                        ui.label(format!("{}: {} of {}", p.phase, fmt_size(p.file_work.min(2 * p.file_size) / 2), fmt_size(p.file_size)));
                    }
                    let speed = p.speed().map(|s| format!("  ·  {}/s", fmt_size(s as u64))).unwrap_or_default();
                    ui.label(format!("Total: {} of {}{speed}", fmt_size(p.processed()), fmt_size(p.bytes_total)));
                });
            }
            if !p.errors.is_empty() {
                egui::ScrollArea::vertical().max_height(96.0).show(ui, |ui| {
                    for e in &p.errors {
                        ui.label(RichText::new(e).color(DANGER).small());
                    }
                });
            }
            let (fraction, color) = match (p.finished, p.errors.is_empty()) {
                (true, true) => (Some(1.0), OK),
                (true, false) => (Some(1.0), DANGER),
                _ => (running.then(|| p.total_fraction()), ACCENT),
            };
            progress_line(ui, ui.max_rect().expand2(vec2(16.0, 8.0)), fraction, color);
        });
        if dismiss {
            *self.shared.progress.lock().unwrap() = None;
        }
    }

    pub(super) fn ui_toast(&mut self, ctx: &egui::Context) {
        const SHOW: f32 = 3.0;
        let Some((text, at)) = &self.toast else { return };
        let age = at.elapsed().as_secs_f32();
        if age > SHOW {
            self.toast = None;
            return;
        }
        let t = fade_since(ctx, *at, 0.2) * ((SHOW - age) / 0.25).min(1.0);
        // Over the controls of a video: on Windows its own window would cover the toast.
        let video = self.viewer.as_ref().is_some_and(|v| matches!(v.content, Content::Mpv));
        let up = if video { 9.0 } else { 64.0 };
        egui::Area::new(egui::Id::new("toast"))
            .anchor(Align2::CENTER_BOTTOM, [0.0, -up + 10.0 * (1.0 - t)])
            .order(egui::Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                ui.set_opacity(t);
                ui.set_max_width(ctx.screen_rect().width() - 40.0); // one line if it fits
                Frame::default().fill(SURFACE3).corner_radius(16.0).inner_margin(Margin::symmetric(14, 7)).show(ui, |ui| {
                    ui.label(RichText::new(text.as_str()).size(13.5).color(Color32::WHITE));
                });
            });
        // Wake up for the fade-out.
        if age < SHOW - 0.25 {
            ctx.request_repaint_after(Duration::from_secs_f32(SHOW - 0.25 - age));
        } else {
            ctx.request_repaint();
        }
    }

    /// Draw a cover-cropped thumbnail; requests it if not loaded. Returns true if drawn.
    pub(super) fn draw_thumb(&mut self, painter: &egui::Painter, rect: Rect, rounding: f32, tid: &str) -> bool {
        if let Some((tex, used, at)) = self.textures.get_mut(tid) {
            *used = self.frame_no;
            let [w, h] = tex.size();
            let (w, h) = (w as f32, h as f32);
            let target = rect.width() / rect.height();
            let uv = if w / h > target {
                let m = (1.0 - (h * target) / w) / 2.0;
                Rect::from_min_max(pos2(m, 0.0), pos2(1.0 - m, 1.0))
            } else {
                let m = (1.0 - w / (h * target)) / 2.0;
                Rect::from_min_max(pos2(0.0, m), pos2(1.0, 1.0 - m))
            };
            let img = egui::epaint::RectShape::filled(rect, rounding, Color32::WHITE.gamma_multiply(fade_since(painter.ctx(), *at, 0.25))).with_texture(tex.id(), uv);
            painter.add(img);
            return true;
        }
        if !self.pending.contains(tid) && !self.failed.contains(tid) {
            self.pending.insert(tid.to_string());
            self.loader.thumb(tid.to_string());
        }
        false
    }

    /// One frame of a filmstrip (square frames side by side), if it has loaded; requests it otherwise.
    pub(super) fn draw_strip_frame(&mut self, painter: &egui::Painter, rect: Rect, rounding: f32, tid: &str, frame: usize) {
        let n = crate::thumbs::STRIP_FRAMES as f32;
        if let Some((tex, used, _)) = self.textures.get_mut(tid) {
            *used = self.frame_no;
            let uv = Rect::from_min_max(pos2(frame as f32 / n, 0.0), pos2((frame as f32 + 1.0) / n, 1.0));
            painter.add(egui::epaint::RectShape::filled(rect, rounding, Color32::WHITE).with_texture(tex.id(), uv));
        } else if !self.pending.contains(tid) && !self.failed.contains(tid) {
            self.pending.insert(tid.to_string());
            self.loader.thumb(tid.to_string());
        }
    }

    pub(super) fn empty_state(&mut self, ui: &mut egui::Ui, title: &str, hint: &str) {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() / 2.0 - 90.0).max(20.0));
            ui.label(RichText::new(icon::ALBUM).size(44.0).color(SURFACE3));
            ui.add_space(4.0);
            ui.label(RichText::new(title).size(17.0).strong());
            ui.label(RichText::new(hint).color(MUTED));
            ui.add_space(10.0);
            if ui.add(link("Add files")).clicked() {
                self.pick_files();
            }
        });
    }
}
