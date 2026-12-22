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
            self.ui_settings(ctx);
            self.ui_private_prompt(ctx);
            self.ui_toast(ctx);
        }
    }

    /// Add files / Import folder / Settings / Lock. Returns true if Lock was clicked.
    pub(super) fn toolbar_right(&mut self, ui: &mut egui::Ui) -> bool {
        let mut lock = false;
        let owner = self.shared.private().is_some();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if owner && icon_button(ui, icon::LOCK, "Lock private").clicked() {
                lock = true;
            }
            if icon_button(ui, icon::SETTINGS, "Settings").clicked() {
                self.open_settings();
            }
            ui.add_space(6.0);
            let importing = self.shared.importing.load(Ordering::SeqCst);
            if ui.add_enabled(!importing, primary("Add files")).on_hover_text("Media, ZIP or RAR. Or drop them here.").clicked() {
                self.pick_files();
            }
            if ui
                .add_enabled(!importing, egui::Button::new("Import folder"))
                .on_hover_text("A folder becomes an album; its subfolders become albums")
                .clicked()
            {
                self.pick_folder();
            }
        });
        lock
    }

    pub(super) fn open_settings(&mut self) {
        let c = self.shared.config.lock().unwrap().clone();
        self.settings = Some(SettingsForm {
            auto_lock: c.auto_lock_minutes,
            delete_after: c.delete_after_import,
            port: c.server_port,
            has_net_pw: self.shared.library().has_password(),
            net1: String::new(),
            net2: String::new(),
            net_msg: String::new(),
            net_ok: false,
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

    pub(super) fn ui_progress(&mut self, ctx: &egui::Context) {
        let Some(p) = self.shared.progress.lock().unwrap().clone() else { return };
        let mut dismiss = false;
        let running = !p.finished && p.total > 0;
        egui::TopBottomPanel::bottom("progress").frame(bar_frame()).show(ctx, |ui| {
            // Header: what's happening + speed / time left.
            ui.horizontal(|ui| {
                let title = if !p.title.is_empty() {
                    p.title.clone()
                } else if !p.finished {
                    if p.total == 0 {
                        "Scanning…".to_string()
                    } else {
                        format!("Importing {} of {}", (p.done + 1).min(p.total), p.total)
                    }
                } else if p.total == 0 && p.errors.is_empty() {
                    "No media found.".to_string()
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
                ui.label(RichText::new(title).strong());
                if running {
                    ui.label(RichText::new(truncate(&p.current, 70)).color(MUTED));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if p.finished {
                        if icon_button(ui, icon::CLOSE, "Dismiss").clicked() {
                            dismiss = true;
                        }
                    } else if running {
                        let mut info = Vec::new();
                        if let Some(s) = p.speed() {
                            info.push(format!("{}/s", fmt_size(s as u64)));
                        }
                        if let Some(e) = p.eta() {
                            info.push(format!("{} left", fmt_eta(e)));
                        }
                        ui.label(RichText::new(info.join("  ·  ")).color(MUTED));
                    }
                });
            });

            if running {
                // Current file.
                let f = p.file_fraction();
                let file_text = format!(
                    "{:.0}%   {} / {}",
                    f * 100.0,
                    fmt_size(p.file_work.min(2 * p.file_size) / 2),
                    fmt_size(p.file_size)
                );
                progress_row(ui, if p.phase.is_empty() { "File" } else { p.phase }, f, file_text, ACCENT);
                // Everything.
                let t = p.total_fraction();
                let total_text = format!("{:.0}%   {} / {}", t * 100.0, fmt_size(p.processed()), fmt_size(p.bytes_total));
                progress_row(ui, "Total", t, total_text, Color32::from_rgb(70, 110, 210));
            } else if p.finished && p.total > 0 {
                progress_row(ui, "Done", 1.0, format!("{} files  ·  {}", p.total, fmt_size(p.bytes_total)), OK);
            }
            if !p.errors.is_empty() {
                egui::ScrollArea::vertical().max_height(110.0).show(ui, |ui| {
                    for e in &p.errors {
                        ui.label(RichText::new(e).color(DANGER).small());
                    }
                });
            }
        });
        if dismiss {
            *self.shared.progress.lock().unwrap() = None;
        }
    }

    pub(super) fn ui_toast(&mut self, ctx: &egui::Context) {
        let Some((text, at)) = &self.toast else { return };
        if at.elapsed() > Duration::from_secs(3) {
            self.toast = None;
            return;
        }
        egui::Area::new(egui::Id::new("toast"))
            .anchor(Align2::CENTER_BOTTOM, [0.0, -72.0])
            .order(egui::Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                Frame::default()
                    .fill(SURFACE3)
                    .corner_radius(20.0)
                    .inner_margin(Margin::symmetric(16, 8))
                    .shadow(ui.visuals().popup_shadow)
                    .show(ui, |ui| {
                        ui.label(RichText::new(text.as_str()).color(Color32::WHITE));
                    });
            });
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    /// Draw a cover-cropped thumbnail; requests it if not loaded. Returns true if drawn.
    pub(super) fn draw_thumb(&mut self, painter: &egui::Painter, rect: Rect, rounding: f32, tid: &str) -> bool {
        if let Some((tex, used)) = self.textures.get_mut(tid) {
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
            let img = egui::epaint::RectShape::filled(rect, rounding, Color32::WHITE).with_texture(tex.id(), uv);
            painter.add(img);
            return true;
        }
        if !self.pending.contains(tid) && !self.failed.contains(tid) {
            self.pending.insert(tid.to_string());
            self.loader.thumb(tid.to_string());
        }
        false
    }

    pub(super) fn empty_state(&mut self, ui: &mut egui::Ui, title: &str, hint: &str) {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() / 2.0 - 90.0).max(20.0));
            ui.label(RichText::new(icon::ALBUM).size(44.0).color(SURFACE3));
            ui.add_space(4.0);
            ui.label(RichText::new(title).size(17.0).strong());
            ui.label(RichText::new(hint).color(MUTED));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let w = 230.0;
                ui.add_space((ui.available_width() - w) / 2.0);
                if ui.add(primary("Add files")).clicked() {
                    self.pick_files();
                }
                if ui.button("Import folder").clicked() {
                    self.pick_folder();
                }
            });
        });
    }
}
