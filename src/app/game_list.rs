//! Games page (cover grid, own tag filter) and its dialogs.

use super::*;

impl App {
    pub(super) fn open_games(&mut self) {
        self.place = Place::Games;
        self.selected.clear();
        self.anchor = None;
        self.vc_ok = games::VeraCrypt::find().is_some();
        self.recompute_view();
    }

    pub(super) fn pick_game_folder(&mut self) {
        if let Some(dir) = rfd::FileDialog::new().set_title("Game folder").pick_folder() {
            self.start_game_scan(dir);
        }
    }

    pub(super) fn pick_game_archive(&mut self) {
        if let Some(file) = rfd::FileDialog::new().set_title("Game archive").add_filter("ZIP / RAR", crate::archive::EXTENSIONS).pick_file() {
            self.start_game_scan(file);
        }
    }

    pub(super) fn start_game_scan(&mut self, dir: PathBuf) {
        if self.shared.importing.load(Ordering::SeqCst) {
            return self.toast("Wait for the current import to finish.");
        }
        let (tx, rx) = mpsc::channel();
        let st = self.shared.clone();
        std::thread::spawn(move || {
            let _ = tx.send(games::scan(&dir).map_err(|e| format!("{e:#}")));
            st.notify();
        });
        self.game_dialog = Some(GameDialog::Scanning(rx));
    }

    fn game_filter_active(&self) -> bool {
        !self.game_tag_inc.is_empty() || !self.game_tag_exc.is_empty()
    }

    fn game_visible(&self, g: &Game, q: &str) -> bool {
        let text_ok = q.is_empty() || g.name.to_lowercase().contains(q) || g.tags.iter().any(|t| t.contains(q));
        text_ok && tags_match(&self.game_tag_inc, &self.game_tag_exc, self.game_match_all, &g.tags)
    }

    pub(super) fn ui_games(&mut self, ctx: &egui::Context) {
        let mut lock = false;
        let mut add = false;
        let mut add_archive = false;
        egui::TopBottomPanel::top("games_bar").frame(bar_frame()).show(ctx, |ui| {
            ui.horizontal(|ui| {
                self.ui_tabs(ui);
                ui.label(RichText::new(self.games.len().to_string()).color(MUTED));
                ui.add_space(12.0);
                search_box(ui, &mut self.game_query, "Search", 220.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(ui, icon::LOCK, "Lock").clicked() {
                        lock = true;
                    }
                    if icon_button(ui, icon::SETTINGS, "Settings").clicked() {
                        self.open_settings();
                    }
                    ui.add_space(6.0);
                    let busy = self.shared.importing.load(Ordering::SeqCst);
                    ui.add_enabled_ui(!busy, |ui| {
                        ui.menu_button(RichText::new("Add game  ▾").color(Color32::WHITE), |ui| {
                            if ui.button("From folder…").clicked() {
                                add = true;
                                ui.close_menu();
                            }
                            if ui.button("From ZIP / RAR…").clicked() {
                                add_archive = true;
                                ui.close_menu();
                            }
                        })
                        .response
                        .on_hover_text("Or drop a game folder, ZIP or RAR here");
                    });
                });
            });
            if !self.game_tags.is_empty() {
                ui.add_space(2.0);
                self.ui_game_tag_filter(ui);
            }
        });
        if lock {
            return self.lock_now(ctx, "");
        }
        if std::mem::take(&mut add) {
            self.pick_game_folder();
        }
        if add_archive {
            self.pick_game_archive();
        }
        self.ui_progress(ctx);

        let mounts = self.shared.mounts.lock().unwrap().clone();
        let q = self.game_query.trim().to_lowercase();
        let shown: Vec<Game> = self.games.iter().filter(|g| self.game_visible(g, &q)).cloned().collect();
        let mut act: Option<GameAct> = None;
        let mut recheck = false;
        egui::CentralPanel::default().frame(body_frame()).show(ctx, |ui| {
            if !self.vc_ok {
                Frame::default().fill(Color32::from_rgb(58, 46, 20)).corner_radius(10.0).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("VeraCrypt is required for games. Install it from veracrypt.io.").color(WARN));
                        if ui.button("Check again").clicked() {
                            recheck = true;
                        }
                    });
                });
                ui.add_space(10.0);
            }
            if self.games.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() / 2.0 - 80.0).max(20.0));
                    ui.label(RichText::new(icon::PLAY).size(40.0).color(SURFACE3));
                    ui.label(RichText::new("No games yet").size(17.0).strong());
                    ui.label(RichText::new("Each game gets its own encrypted VeraCrypt container.").color(MUTED));
                    ui.add_space(8.0);
                    if ui.add(primary("Add game")).clicked() {
                        add = true;
                    }
                });
                return;
            }
            if shown.is_empty() {
                ui.centered_and_justified(|ui| ui.label(RichText::new("No matching games.").color(MUTED)));
                return;
            }
            let (cols, w, cover_h, h) = game_metrics(ui.available_width());
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(CARD_GAP, CARD_GAP);
                for row in shown.chunks(cols) {
                    ui.horizontal(|ui| {
                        for g in row {
                            if let Some(a) = self.game_card(ui, g, mounts.get(&g.id).copied(), w, cover_h, h) {
                                act = Some(a);
                            }
                        }
                    });
                }
            });
        });
        if recheck {
            self.vc_ok = games::VeraCrypt::find().is_some();
        }
        if add {
            self.pick_game_folder();
        }
        if let Some(a) = act {
            self.game_action(a);
        }
    }

    fn game_action(&mut self, act: GameAct) {
        let Some(sess) = self.shared.session() else { return };
        match act {
            GameAct::Play(g) => games::play(self.shared.clone(), g),
            GameAct::Stop(id) => games::stop(self.shared.clone(), id),
            GameAct::Browse(g) => games::browse(self.shared.clone(), g),
            GameAct::Edit(g) => {
                let mut exes = g.exes.clone();
                if !exes.contains(&g.exe) {
                    exes.insert(0, g.exe.clone());
                }
                let exe = exes.iter().position(|e| *e == g.exe).unwrap_or(0);
                let letters = games::letter_choices(&sess, &g.id);
                let letter = g.letter.or_else(|| letters.iter().rev().find(|l| !l.1).map(|l| l.0)).unwrap_or('Z');
                self.game_dialog = Some(GameDialog::Edit {
                    id: g.id,
                    name: g.name,
                    exes,
                    exe,
                    letters,
                    letter,
                    tags: g.tags,
                    tag_input: String::new(),
                    err: String::new(),
                });
            }
            GameAct::Delete(g) => self.game_dialog = Some(GameDialog::Delete { id: g.id, name: g.name }),
            GameAct::SetCover(id) => {
                if let Some(path) = rfd::FileDialog::new().set_title("Cover image").add_filter("Image", IMAGE_EXTS).pick_file() {
                    match games::set_cover_from_file(&sess, &id, &path) {
                        Ok(()) => self.shared.bump_index(),
                        Err(e) => self.toast(format!("{e:#}")),
                    }
                }
            }
            GameAct::RemoveCover(id) => {
                if let Err(e) = sess.set_game_image(&id, true, None) {
                    self.toast(format!("{e:#}"));
                }
                self.shared.bump_index();
            }
            GameAct::Tag(g, tag) => {
                let mut tags = g.tags.clone();
                if !tags.contains(&tag) {
                    tags.push(tag);
                }
                let letter = g.letter.unwrap_or('Z');
                if let Err(e) = sess.edit_game(&g.id, &g.name, &g.exe, letter, tags) {
                    self.toast(format!("{e:#}"));
                }
                self.shared.bump_index();
            }
        }
    }

    /// Game tag chips: click = must have, right-click = exclude. Separate from media tags.
    fn ui_game_tag_filter(&mut self, ui: &mut egui::Ui) {
        let tags = self.game_tags.clone();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for t in &tags {
                let state = if self.game_tag_inc.contains(t) {
                    1
                } else if self.game_tag_exc.contains(t) {
                    2
                } else {
                    0
                };
                let r = game_filter_chip(ui, t, state).on_hover_text("Click: must have   ·   Right-click: exclude");
                if r.secondary_clicked() || (r.clicked() && ui.input(|i| i.modifiers.command)) {
                    self.game_tag_inc.remove(t);
                    if !self.game_tag_exc.remove(t) {
                        self.game_tag_exc.insert(t.clone());
                    }
                } else if r.clicked() {
                    self.game_tag_exc.remove(t);
                    if !self.game_tag_inc.remove(t) {
                        self.game_tag_inc.insert(t.clone());
                    }
                }
            }
            if self.game_tag_inc.len() >= 2 {
                ui.add_space(4.0);
                let opts = [(true, "Match all".to_string()), (false, "Match any".to_string())];
                if let Some(all) = segmented(ui, self.game_match_all, &opts) {
                    self.game_match_all = all;
                    self.shared.config.lock().unwrap().game_tag_match_all = all;
                    let _ = self.shared.save_config();
                }
            }
            if self.game_filter_active() && ui.add(link("Clear")).clicked() {
                self.game_tag_inc.clear();
                self.game_tag_exc.clear();
            }
        });
    }

    /// Cover-art card: image, title, last played, tags. Play/Stop on hover (or while mounted).
    fn game_card(&mut self, ui: &mut egui::Ui, g: &Game, mount: Option<games::Mount>, w: f32, cover_h: f32, h: f32) -> Option<GameAct> {
        let mut act = None;
        let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
        if !ui.is_rect_visible(rect) {
            return None;
        }
        let hovered = ui.rect_contains_pointer(rect);
        let painter = ui.painter_at(rect.expand(2.0));
        let cover = Rect::from_min_size(rect.min, vec2(w, cover_h));

        // Cover: chosen image (cropped), else the exe icon on a tinted card, else the initial.
        painter.rect_filled(cover, 10.0, SURFACE2);
        let mut drawn = g.cover.as_deref().is_some_and(|t| self.draw_thumb(&painter, cover, 10.0, t));
        if !drawn {
            if let Some(t) = g.icon.as_deref() {
                painter.rect_filled(cover, 10.0, Color32::from_rgb(26, 33, 44));
                let side = (cover.width() * 0.5).min(128.0);
                drawn = self.draw_fit(&painter, Rect::from_center_size(cover.center(), vec2(side, side)), t);
            }
        }
        if !drawn {
            let initial = g.name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().to_string()).unwrap_or_default();
            painter.text(cover.center(), Align2::CENTER_CENTER, initial, FontId::proportional(cover.width() * 0.32), SURFACE3);
        }

        // Status pill.
        if let Some(m) = mount {
            let (text, color) = match m.state {
                MountState::Mounting => ("Starting…".to_string(), MUTED),
                MountState::Running => (format!("Running · {}:", m.letter), OK),
                MountState::Browsing => (format!("Open · {}:", m.letter), ACCENT),
                MountState::Unmounting => ("Closing…".to_string(), MUTED),
            };
            let gal = painter.layout_no_wrap(text, FontId::proportional(12.0), color);
            let r = Rect::from_min_size(cover.min + vec2(8.0, 8.0), gal.size() + vec2(14.0, 6.0));
            painter.rect_filled(r, r.height() / 2.0, Color32::from_black_alpha(200));
            painter.galley(r.min + vec2(7.0, 3.0), gal, color);
        }

        // Hover / mounted: action band at the bottom of the cover.
        if hovered || mount.is_some() {
            let band = Rect::from_min_max(pos2(cover.left(), cover.bottom() - 46.0), cover.max);
            let cr = egui::CornerRadius { nw: 0, ne: 0, sw: 10, se: 10 };
            painter.rect_filled(band, cr, Color32::from_black_alpha(170));
            let busy = matches!(mount.map(|m| m.state), Some(MountState::Mounting | MountState::Unmounting));
            let running = matches!(mount.map(|m| m.state), Some(MountState::Running));
            let open = matches!(mount.map(|m| m.state), Some(MountState::Browsing));
            let bw = (band.width() - 24.0).min(150.0);
            if busy {
                painter.text(band.center(), Align2::CENTER_CENTER, "…", FontId::proportional(18.0), MUTED);
            } else if running || open {
                let n = if open { 2.0 } else { 1.0 };
                let each = (bw - 6.0 * (n - 1.0)) / n;
                let mut x = band.center().x - bw / 2.0;
                if open {
                    let r = Rect::from_min_size(pos2(x, band.center().y - 15.0), vec2(each, 30.0));
                    if ui.put(r, primary(&format!("{} Play", icon::PLAY))).clicked() {
                        act = Some(GameAct::Play(g.clone()));
                    }
                    x += each + 6.0;
                }
                let r = Rect::from_min_size(pos2(x, band.center().y - 15.0), vec2(each, 30.0));
                if ui.put(r, egui::Button::new("Stop")).on_hover_text("Unmount the game drive").clicked() {
                    act = Some(GameAct::Stop(g.id.clone()));
                }
            } else {
                let r = Rect::from_center_size(band.center(), vec2(bw, 30.0));
                if ui.add_enabled_ui(self.vc_ok, |ui| ui.put(r, primary(&format!("{}  Play", icon::PLAY)))).inner.clicked() {
                    act = Some(GameAct::Play(g.clone()));
                }
            }
        }
        if hovered {
            painter.rect_stroke(cover, 10.0, Stroke::new(2.0_f32, ACCENT), egui::StrokeKind::Outside);
        }

        // ⋯ menu (top right), also on right-click.
        let menu_rect = Rect::from_min_size(pos2(cover.right() - 38.0, cover.top() + 6.0), vec2(32.0, 28.0));
        let (vc_ok, all_tags) = (self.vc_ok, self.game_tags.clone());
        let input = &mut self.game_tag_input;
        ui.scope_builder(egui::UiBuilder::new().max_rect(menu_rect), |ui| {
            ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::from_black_alpha(150);
            ui.menu_button(RichText::new(icon::MORE).size(15.0), |ui| {
                if let Some(a) = game_menu(ui, g, mount, vc_ok, &all_tags, input) {
                    act = Some(a);
                }
            });
        });
        resp.context_menu(|ui| {
            if let Some(a) = game_menu(ui, g, mount, vc_ok, &all_tags, &mut self.game_tag_input) {
                act = Some(a);
            }
        });
        if resp.double_clicked() && mount.is_none() && self.vc_ok {
            act = Some(GameAct::Play(g.clone()));
        }

        // Title, meta, tags.
        let mut y = cover.bottom() + 8.0;
        let font = FontId::proportional(15.0);
        let title = if painter.layout_no_wrap(g.name.clone(), font.clone(), TEXT).size().x > w {
            truncate(&g.name, (w / 8.0) as usize)
        } else {
            g.name.clone()
        };
        painter.text(pos2(rect.left(), y), Align2::LEFT_TOP, title, font, TEXT);
        y += 21.0;
        let played = g.last_played.map(|t| fmt_ago(t)).unwrap_or_else(|| "Never played".into());
        painter.text(pos2(rect.left(), y), Align2::LEFT_TOP, format!("{played}  ·  {}", fmt_size(g.content)), FontId::proportional(12.5), MUTED);
        y += 19.0;
        let mut x = rect.left();
        for t in &g.tags {
            let gal = painter.layout_no_wrap(t.clone(), FontId::proportional(11.5), GAME_TEXT);
            let size = gal.size() + vec2(12.0, 4.0);
            if x + size.x > rect.right() {
                break;
            }
            let r = Rect::from_min_size(pos2(x, y), size);
            painter.rect_filled(r, 4.0, GAME_SOFT);
            painter.galley(r.min + vec2(6.0, 2.0), gal, GAME_TEXT);
            x += size.x + 5.0;
        }
        act
    }

    /// Draw a texture scaled to fit inside `rect` (no cropping). Requests it if not loaded.
    fn draw_fit(&mut self, painter: &egui::Painter, rect: Rect, tid: &str) -> bool {
        if let Some((tex, used)) = self.textures.get_mut(tid) {
            *used = self.frame_no;
            let [w, h] = tex.size();
            let scale = (rect.width() / w as f32).min(rect.height() / h as f32);
            let r = Rect::from_center_size(rect.center(), vec2(w as f32 * scale, h as f32 * scale));
            painter.image(tex.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            return true;
        }
        if !self.pending.contains(tid) && !self.failed.contains(tid) {
            self.pending.insert(tid.to_string());
            self.loader.thumb(tid.to_string());
        }
        false
    }

    pub(super) fn ui_game_dialog(&mut self, ctx: &egui::Context) {
        if let Some(GameDialog::Scanning(rx)) = &self.game_dialog {
            match rx.try_recv() {
                Ok(Ok(scan)) => {
                    let name = scan.name.clone();
                    self.game_dialog = Some(GameDialog::Add { scan, name, exe: 0, cover: None, err: String::new() });
                }
                Ok(Err(e)) => {
                    self.game_dialog = None;
                    return self.toast(e);
                }
                Err(mpsc::TryRecvError::Disconnected) => self.game_dialog = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let all_tags = self.game_tags.clone();
        let Some(dialog) = &mut self.game_dialog else { return };
        let title = match dialog {
            GameDialog::Scanning(_) | GameDialog::Add { .. } => "Add game",
            GameDialog::Edit { .. } => "Edit game",
            GameDialog::Delete { .. } => "Delete game",
        };
        let delete_after = self.shared.config.lock().unwrap().delete_after_import;
        let vault_root = self.shared.vault().root;
        let vc_ok = self.vc_ok;
        let (mut close, mut submit) = (false, false);
        modal_backdrop(ctx);
        egui::Window::new(RichText::new(title).strong())
            .order(egui::Order::Foreground)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .fixed_size([440.0, 0.0])
            .frame(Frame::window(&ctx.style()).inner_margin(Margin::same(18)))
            .show(ctx, |ui| {
                match dialog {
                    GameDialog::Scanning(_) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Scanning folder…");
                        });
                    }
                    GameDialog::Add { scan, name, exe, cover, err } => {
                        field_label(ui, "Name");
                        ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY).margin(Margin::symmetric(8, 6)));
                        field_label(ui, "Main exe");
                        exe_combo(ui, &scan.exes, exe);
                        field_label(ui, "Cover image");
                        ui.horizontal(|ui| {
                            let label = cover.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string());
                            if ui.button(if label.is_some() { "Change…" } else { "Choose…" }).clicked() {
                                if let Some(p) = rfd::FileDialog::new().set_title("Cover image").add_filter("Image", IMAGE_EXTS).pick_file() {
                                    *cover = Some(p);
                                }
                            }
                            match label {
                                Some(n) => {
                                    ui.label(RichText::new(truncate(&n, 36)).color(MUTED));
                                    if ui.add(link("Remove")).clicked() {
                                        *cover = None;
                                    }
                                }
                                None => {
                                    ui.label(RichText::new("Optional · default: the exe icon").color(MUTED).small());
                                }
                            }
                        });
                        let size = games::container_size(scan.total);
                        let free = games::disk_free(&vault_root);
                        let mut line = format!("{} files · {}  →  container {}", scan.files.len(), fmt_size(scan.total), fmt_size(size));
                        if let Some(f) = free {
                            line.push_str(&format!(" · {} free", fmt_size(f)));
                        }
                        ui.add_space(4.0);
                        ui.label(RichText::new(line).color(MUTED).small());
                        if free.is_some_and(|f| f < size) {
                            ui.label(RichText::new("Not enough disk space.").color(DANGER));
                        }
                        ui.label(RichText::new("Windows asks for admin permission to create the container.").color(MUTED).small());
                        if delete_after {
                            let what = if scan.is_archive() { "archive" } else { "folder" };
                            ui.label(RichText::new(format!("The original {what} is deleted afterwards: {}", scan.root.display())).color(WARN).small());
                        }
                        if !vc_ok && err.is_empty() {
                            ui.label(RichText::new("VeraCrypt is not installed.").color(DANGER));
                        }
                        if !err.is_empty() {
                            ui.label(RichText::new(err.as_str()).color(DANGER));
                        }
                    }
                    GameDialog::Edit { name, exes, exe, letters, letter, tags, tag_input: input, err, .. } => {
                        field_label(ui, "Name");
                        ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY).margin(Margin::symmetric(8, 6)));
                        field_label(ui, "Main exe");
                        exe_combo(ui, exes, exe);
                        field_label(ui, "Drive letter");
                        egui::ComboBox::from_id_salt("game_letter").selected_text(format!("{letter}:")).width(90.0).show_ui(ui, |ui| {
                            for (l, used) in letters.iter() {
                                let text = if *used { format!("{l}:  (in use)") } else { format!("{l}:") };
                                ui.selectable_value(letter, *l, text);
                            }
                        });
                        ui.label(RichText::new("Used the next time the game is mounted.").color(MUTED).small());
                        field_label(ui, "Tags");
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let mut remove = None;
                            for t in tags.iter() {
                                if game_filter_chip(ui, &format!("{t}  {}", icon::CLOSE), 0).on_hover_text("Remove").clicked() {
                                    remove = Some(t.clone());
                                }
                            }
                            if let Some(r) = remove {
                                tags.retain(|t| *t != r);
                            }
                            if let Some(t) = tag_input(ui, &all_tags, tags, input) {
                                tags.push(t);
                            }
                        });
                        if !err.is_empty() {
                            ui.label(RichText::new(err.as_str()).color(DANGER));
                        }
                    }
                    GameDialog::Delete { name, .. } => {
                        ui.label(format!("Delete \"{name}\"?"));
                        ui.label(RichText::new("Its container is deleted, including saves stored in it.").color(MUTED));
                    }
                }
                ui.add_space(8.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let ok = match dialog {
                        GameDialog::Scanning(_) => None,
                        GameDialog::Add { .. } if !vc_ok => None,
                        GameDialog::Add { .. } => Some(primary("Add")),
                        GameDialog::Edit { .. } => Some(primary("Save")),
                        GameDialog::Delete { .. } => Some(danger("Delete")),
                    };
                    if let Some(b) = ok {
                        if ui.add(b).clicked() {
                            submit = true;
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            close = true;
        }
        if submit {
            let Some(sess) = self.shared.session() else { return };
            match self.game_dialog.take() {
                Some(GameDialog::Add { scan, name, exe, cover, .. }) => {
                    let err = if games::VeraCrypt::find().is_none() {
                        Some("VeraCrypt is not installed.")
                    } else if name.trim().is_empty() {
                        Some("Name is empty.")
                    } else if self.shared.importing.swap(true, Ordering::SeqCst) {
                        Some("Another import is running.")
                    } else {
                        None
                    };
                    if let Some(e) = err {
                        self.game_dialog = Some(GameDialog::Add { scan, name, exe, cover, err: e.into() });
                        return;
                    }
                    let exe_path = scan.exes[exe].clone();
                    *self.shared.progress.lock().unwrap() = Some(importer::Progress { title: format!("Adding {name}"), ..Default::default() });
                    let st = self.shared.clone();
                    std::thread::spawn(move || games::add(st, sess, scan, name, exe_path, cover, delete_after));
                }
                Some(GameDialog::Edit { id, name, exes, exe, letters, letter, tags, tag_input, .. }) => {
                    if let Err(e) = sess.edit_game(&id, &name, &exes[exe], letter, tags.clone()) {
                        let err = format!("{e:#}");
                        self.game_dialog = Some(GameDialog::Edit { id, name, exes, exe, letters, letter, tags, tag_input, err });
                        return;
                    }
                    self.shared.bump_index();
                }
                Some(GameDialog::Delete { id, .. }) => {
                    if self.shared.mounts.lock().unwrap().contains_key(&id) {
                        self.toast("Stop the game first.");
                    } else if let Err(e) = sess.delete_game(&id) {
                        self.toast(format!("{e:#}"));
                    } else {
                        self.shared.bump_index();
                    }
                }
                other => self.game_dialog = other,
            }
            return;
        }
        if close {
            self.game_dialog = None;
        }
    }
}

const IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp", "bmp", "gif", "tif", "tiff"];

/// Game cards: (columns, width, cover height, total height). Covers are 3:4.
fn game_metrics(avail: f32) -> (usize, f32, f32, f32) {
    let cols = ((avail + CARD_GAP) / (180.0 + CARD_GAP)).floor().max(1.0) as usize;
    let w = ((avail - CARD_GAP * (cols as f32 - 1.0)) / cols as f32).floor();
    let cover_h = (w * 4.0 / 3.0).floor();
    (cols, w, cover_h, cover_h + 70.0)
}

/// No excluded tag, and all (or any) included tags.
pub(super) fn tags_match(inc: &BTreeSet<String>, exc: &BTreeSet<String>, all: bool, tags: &[String]) -> bool {
    if exc.iter().any(|t| tags.contains(t)) {
        return false;
    }
    inc.is_empty() || if all { inc.iter().all(|t| tags.contains(t)) } else { inc.iter().any(|t| tags.contains(t)) }
}

/// Game tag chip (teal, square-ish, no '#', so it doesn't look like a media tag). 0 off, 1 must have, 2 excluded.
fn game_filter_chip(ui: &mut egui::Ui, tag: &str, state: u8) -> egui::Response {
    let text = RichText::new(tag).size(13.0);
    let (text, fill) = match state {
        1 => (text.color(Color32::WHITE), GAME),
        2 => (text.color(Color32::from_rgb(255, 150, 160)).strikethrough(), Color32::from_rgb(78, 32, 40)),
        _ => (text.color(GAME_TEXT), GAME_SOFT),
    };
    ui.add(egui::Button::new(text).fill(fill).corner_radius(5.0).min_size(vec2(0.0, 26.0)))
}

/// Card menu (⋯ and right-click).
fn game_menu(ui: &mut egui::Ui, g: &Game, mount: Option<games::Mount>, vc_ok: bool, all_tags: &[String], input: &mut String) -> Option<GameAct> {
    let mut act = None;
    let busy = matches!(mount.map(|m| m.state), Some(MountState::Mounting | MountState::Unmounting));
    let open_label = if mount.is_some() { "Open in Explorer" } else { "Open files" };
    if ui.add_enabled(vc_ok && !busy, egui::Button::new(open_label)).clicked() {
        act = Some(GameAct::Browse(g.clone()));
        ui.close_menu();
    }
    if ui.button("Edit…").clicked() {
        act = Some(GameAct::Edit(g.clone()));
        ui.close_menu();
    }
    if let Some(t) = tag_menu(ui, "Add tag", all_tags, &g.tags, input) {
        act = Some(GameAct::Tag(g.clone(), t));
    }
    if ui.button("Set cover image…").clicked() {
        act = Some(GameAct::SetCover(g.id.clone()));
        ui.close_menu();
    }
    if g.cover.is_some() && ui.button("Remove cover").clicked() {
        act = Some(GameAct::RemoveCover(g.id.clone()));
        ui.close_menu();
    }
    ui.separator();
    if ui.add_enabled(mount.is_none(), egui::Button::new(RichText::new("Delete…").color(DANGER))).clicked() {
        act = Some(GameAct::Delete(g.clone()));
        ui.close_menu();
    }
    act
}

pub(super) fn exe_combo(ui: &mut egui::Ui, exes: &[String], current: &mut usize) {
    let text = exes.get(*current).map(|e| truncate(e, 56)).unwrap_or_default();
    egui::ComboBox::from_id_salt("game_exe").selected_text(text).width(ui.available_width()).show_ui(ui, |ui| {
        for (i, e) in exes.iter().enumerate() {
            ui.selectable_value(current, i, e.as_str());
        }
    });
}

pub(super) fn fmt_ago(ts: u64) -> String {
    let s = crate::shared::now().saturating_sub(ts);
    match s {
        0..=59 => "Played just now".into(),
        60..=3599 => format!("Played {} min ago", s / 60),
        3600..=86_399 => format!("Played {} h ago", s / 3600),
        86_400..=172_799 => "Played yesterday".into(),
        _ => format!("Played {} days ago", s / 86_400),
    }
}
