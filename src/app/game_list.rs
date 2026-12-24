//! Games page (cover grid or list, own tag filter) and its dialogs.

use super::*;

const VERACRYPT_TITLE: &str = "Install VeraCrypt to add games";
const VERACRYPT_URL: &str = "https://veracrypt.io/en/Downloads.html";

impl App {
    pub(super) fn open_games(&mut self) {
        self.place = Place::Games;
        self.selected.clear();
        self.anchor = None;
        self.vc_ok = games::VeraCrypt::find().is_some();
        self.recompute_view();
    }

    /// Look for VeraCrypt; says so when it has just been installed.
    fn check_veracrypt(&mut self) {
        self.vc_checked = Instant::now();
        let found = games::VeraCrypt::find().is_some();
        if found && !self.vc_ok {
            self.toast("VeraCrypt is ready.");
            if matches!(self.game_dialog, Some(GameDialog::NeedVeraCrypt)) {
                self.game_dialog = None;
            }
        }
        self.vc_ok = found;
    }

    /// Adding a game needs VeraCrypt: without it, show how to get it.
    fn veracrypt_ready(&mut self) -> bool {
        self.vc_ok = games::VeraCrypt::find().is_some();
        if !self.vc_ok {
            self.game_dialog = Some(GameDialog::NeedVeraCrypt);
        }
        self.vc_ok
    }

    fn recheck_veracrypt(&mut self) {
        self.check_veracrypt();
        if !self.vc_ok {
            self.toast("VeraCrypt isn't installed yet.");
        }
    }

    pub(super) fn pick_game_folder(&mut self) {
        if !self.veracrypt_ready() {
            return;
        }
        if let Some(dir) = rfd::FileDialog::new().set_title("Game folder").pick_folder() {
            self.start_game_scan(dir);
        }
    }

    pub(super) fn pick_game_archive(&mut self) {
        if !self.veracrypt_ready() {
            return;
        }
        if let Some(file) = rfd::FileDialog::new().set_title("Game archive").add_filter("ZIP / RAR / 7z", crate::archive::EXTENSIONS).pick_file() {
            self.start_game_scan(file);
        }
    }

    /// A folder full of games: each subfolder and each ZIP/RAR/7z in it is one.
    pub(super) fn pick_games_folder(&mut self) {
        if !self.veracrypt_ready() {
            return;
        }
        let Some(dir) = rfd::FileDialog::new().set_title("Folder with games").pick_folder() else { return };
        match games::children(&dir) {
            Ok(list) if list.is_empty() => self.toast("No game folders or archives in there."),
            Ok(list) => self.start_bulk_scan(list),
            Err(e) => self.toast(format!("{e:#}")),
        }
    }

    pub(super) fn pick_game_archives(&mut self) {
        if !self.veracrypt_ready() {
            return;
        }
        let picker = rfd::FileDialog::new().set_title("Game archives").add_filter("ZIP / RAR / 7z", crate::archive::EXTENSIONS);
        if let Some(files) = picker.pick_files() {
            self.start_bulk_scan(files);
        }
    }

    /// Scan each item as a game in the background; the review dialog fills in as results arrive.
    pub(super) fn start_bulk_scan(&mut self, items: Vec<PathBuf>) {
        if self.shared.importing.load(Ordering::SeqCst) {
            return self.toast("Wait for the current import to finish.");
        }
        if items.is_empty() || !self.veracrypt_ready() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let (st, expect) = (self.shared.clone(), items.len());
        std::thread::spawn(move || {
            // An encrypted archive stops here until the window has its password (or it is skipped).
            games::discover(&items, &mut |name, wrong| st.ask_password(name, wrong), |found| {
                let open = tx.send(found).is_ok();
                st.notify();
                open
            });
        });
        let delete = self.shared.config.lock().unwrap().delete_after_import;
        self.game_dialog =
            Some(GameDialog::Bulk(Bulk { rx: Some(rx), expect, items: Vec::new(), skipped: Vec::new(), tags: Vec::new(), tag_input: String::new(), delete, err: String::new() }));
    }

    pub(super) fn start_game_scan(&mut self, dir: PathBuf) {
        if self.shared.importing.load(Ordering::SeqCst) {
            return self.toast("Wait for the current import to finish.");
        }
        if !self.veracrypt_ready() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let st = self.shared.clone();
        std::thread::spawn(move || {
            let _ = tx.send(games::scan_asking(&dir, &mut |name, wrong| st.ask_password(name, wrong)).map_err(|e| format!("{e:#}")));
            st.notify();
        });
        self.game_dialog = Some(GameDialog::Scanning(rx));
    }

    /// Sort menu of the games page; the choice is saved and applies at once. Separate from the media order.
    fn ui_game_sort(&mut self, ui: &mut egui::Ui) {
        let now = (self.game_sort_by, self.game_sort_desc);
        let Some((by, desc)) = sort_menu(ui, &data::GAME_ORDERS, now) else { return };
        self.game_sort_by = by;
        self.game_sort_desc = desc;
        {
            let mut c = self.shared.config.lock().unwrap();
            c.game_sort_by = by;
            c.game_sort_desc = desc;
        }
        let _ = self.shared.save_config();
        self.reload_items();
    }

    /// Grid | list switch of the games page; saved apart from the one for media.
    fn ui_game_view_toggle(&mut self, ui: &mut egui::Ui) {
        let Some(mode) = view_toggle(ui, self.game_view) else { return };
        self.game_view = mode;
        self.shared.config.lock().unwrap().game_view = mode;
        let _ = self.shared.save_config();
    }

    fn game_visible(&self, g: &Game, q: &str) -> bool {
        let text_ok = q.is_empty() || g.name.to_lowercase().contains(q) || g.tags.iter().any(|t| t.contains(q));
        text_ok && self.game_filter.matches(&g.tags)
    }

    pub(super) fn ui_games(&mut self, ctx: &egui::Context) {
        // Back from the installer: notice it without a click.
        if !self.vc_ok && self.vc_checked.elapsed() > Duration::from_secs(2) && ctx.input(|i| i.focused) {
            self.check_veracrypt();
        }
        let mut lock = false;
        let mut add = false;
        let mut add_archive = false;
        let mut add_folder_of_games = false;
        let mut add_archives = false;
        egui::TopBottomPanel::top("games_bar").frame(bar_frame()).show_separator_line(false).show(ctx, |ui| {
            ui.horizontal(|ui| {
                self.ui_tabs(ui);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ico_button(ui, Ico::Lock, "Lock private").clicked() {
                        lock = true;
                    }
                    if icon_button(ui, icon::SETTINGS, "Settings").clicked() {
                        self.open_settings();
                    }
                    let busy = self.shared.importing.load(Ordering::SeqCst);
                    ui.add_enabled_ui(!busy, |ui| {
                        egui::menu::menu_custom_button(ui, primary("+  Add"), |ui| {
                            if ui.button("From folder…").clicked() {
                                add = true;
                                ui.close_menu();
                            }
                            if ui.button("From ZIP / RAR / 7z…").clicked() {
                                add_archive = true;
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui.button("Many games from a folder…").on_hover_text("Every subfolder and archive in the folder you pick is a game").clicked() {
                                add_folder_of_games = true;
                                ui.close_menu();
                            }
                            if ui.button("Several ZIP / RAR / 7z…").clicked() {
                                add_archives = true;
                                ui.close_menu();
                            }
                        })
                        .response
                        .on_hover_text("Or drop game folders, ZIP, RAR or 7z files here");
                    });
                    self.ui_game_sort(ui);
                    self.ui_game_view_toggle(ui);
                    let find = self.find_pressed(ui.ctx());
                    fold_field(ui, "search_games", Ico::Search, "Search (Ctrl+F)", &mut self.game_query, "Search", 220.0, find);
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
        if add_folder_of_games {
            self.pick_games_folder();
        }
        if add_archives {
            self.pick_game_archives();
        }
        self.ui_progress(ctx);

        let mounts = self.shared.mounts.lock().unwrap().clone();
        let q = self.game_query.trim().to_lowercase();
        let shown: Vec<Game> = self.games.iter().filter(|g| self.game_visible(g, &q)).cloned().collect();
        let mut act: Option<GameAct> = None;
        let mut recheck = false;
        egui::CentralPanel::default().frame(body_frame()).show(ctx, |ui| {
            ui.set_opacity(self.page_fade(ctx));
            if !self.vc_ok && self.games.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() / 2.0 - 170.0).max(10.0));
                    Frame::default().fill(SURFACE).corner_radius(14.0).inner_margin(Margin::same(24)).show(ui, |ui| {
                        ui.set_max_width(420.0);
                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                            modal_title(ui, VERACRYPT_TITLE);
                            recheck = veracrypt_guide(ui);
                        });
                    });
                });
                return;
            }
            if !self.vc_ok {
                Frame::default().fill(Color32::from_rgb(58, 46, 20)).corner_radius(10.0).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Install VeraCrypt to play and add games.").color(WARN));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            veracrypt_download(ui);
                            recheck = ui.add(link("Check again")).clicked();
                        });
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
            if self.game_view == crate::config::ViewMode::List {
                ui.spacing_mut().item_spacing = vec2(0.0, ROW_GAP);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, GAME_ROW_H, shown.len(), |ui, range| {
                    let w = ui.available_width();
                    for g in &shown[range] {
                        if let Some(a) = self.game_row(ui, g, mounts.get(&g.id).copied(), w) {
                            act = Some(a);
                        }
                    }
                });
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
            self.recheck_veracrypt();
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
            GameAct::Details(g) => self.open_game_details(&g),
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

    fn ui_game_tag_filter(&mut self, ui: &mut egui::Ui) {
        let all = self.game_filter.all;
        let facets = self.game_filter.facets(self.games.iter().map(|g| g.tags.as_slice()));
        self.game_filter.ui(ui, &facets, &mut self.game_query);
        if self.game_filter.all != all {
            self.shared.config.lock().unwrap().game_tag_match_all = self.game_filter.all;
            let _ = self.shared.save_config();
        }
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

        self.draw_game_cover(&painter, cover, 10.0, g);

        // Status pill.
        if let Some(m) = mount {
            let (text, color) = mount_status(m);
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

        // ⋯ menu (top right), also on right-click.
        let menu_rect = Rect::from_min_size(pos2(cover.right() - 38.0, cover.top() + 6.0), vec2(32.0, 28.0));
        act = self.game_menus(ui, &resp, g, mount, menu_rect, true).or(act);

        // Title, meta, tags.
        painter.galley(pos2(rect.left(), cover.bottom() + 7.0), one_line(&painter, &g.name, 14.5, TEXT, w), TEXT);
        let mut meta = g.last_played.map(fmt_ago).unwrap_or_else(|| "Never played".into());
        meta += &format!("  ·  {}", fmt_size(g.content));
        if !g.tags.is_empty() {
            meta += &format!("  ·  {}", g.tags.join(", "));
        }
        painter.galley(pos2(rect.left(), cover.bottom() + 27.0), one_line(&painter, &meta, 12.5, MUTED, w), MUTED);
        act
    }

    /// Cover: the chosen image (cropped), else the exe icon on a tinted card, else the initial.
    fn draw_game_cover(&mut self, painter: &egui::Painter, cover: Rect, radius: f32, g: &Game) {
        painter.rect_filled(cover, radius, SURFACE2);
        let mut drawn = g.cover.as_deref().is_some_and(|t| self.draw_thumb(painter, cover, radius, t));
        if !drawn {
            if let Some(t) = g.icon.as_deref() {
                painter.rect_filled(cover, radius, Color32::from_rgb(26, 33, 44));
                let side = (cover.width() * 0.5).min(128.0);
                drawn = self.draw_fit(painter, Rect::from_center_size(cover.center(), vec2(side, side)), t);
            }
        }
        if !drawn {
            let initial = g.name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().to_string()).unwrap_or_default();
            painter.text(cover.center(), Align2::CENTER_CENTER, initial, FontId::proportional(cover.width() * 0.32), SURFACE3);
        }
    }

    /// The ⋯ button (at `menu_rect`), the right-click menu and the double click of a game's card or row.
    /// `dark`: the button sits on a picture.
    fn game_menus(&mut self, ui: &mut egui::Ui, resp: &egui::Response, g: &Game, mount: Option<games::Mount>, menu_rect: Rect, dark: bool) -> Option<GameAct> {
        let mut act = None;
        let (vc_ok, all_tags) = (self.vc_ok, self.game_tags.clone());
        let input = &mut self.game_tag_input;
        ui.scope_builder(egui::UiBuilder::new().max_rect(menu_rect), |ui| {
            ui.visuals_mut().widgets.inactive.weak_bg_fill = if dark { Color32::from_black_alpha(150) } else { Color32::TRANSPARENT };
            // Opens on click and stays until a click elsewhere (a hover-driven menu closed when the pointer left the button).
            let id = ui.make_persistent_id(("game_menu", &g.id));
            let button = ui.add_sized(vec2(32.0, 28.0), egui::Button::new(RichText::new(icon::MORE).size(15.0)));
            if button.clicked() {
                ui.memory_mut(|m| m.toggle_popup(id));
            }
            egui::popup::popup_below_widget(ui, id, &button, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
                ui.set_min_width(150.0);
                if let Some(a) = game_menu(ui, g, mount, vc_ok, &all_tags, input, true) {
                    act = Some(a);
                    ui.memory_mut(|m| m.close_popup());
                }
            });
        });
        resp.context_menu(|ui| {
            if let Some(a) = game_menu(ui, g, mount, vc_ok, &all_tags, &mut self.game_tag_input, false) {
                act = Some(a);
            }
        });
        if resp.double_clicked() && mount.is_none() && self.vc_ok {
            act = Some(GameAct::Play(g.clone()));
        }
        act
    }

    /// A game as a row: small cover, name over last played / size / tags, then its status, Play or Stop, and ⋯.
    fn game_row(&mut self, ui: &mut egui::Ui, g: &Game, mount: Option<games::Mount>, width: f32) -> Option<GameAct> {
        let mut act = None;
        let (rect, resp) = ui.allocate_exact_size(vec2(width, GAME_ROW_H), Sense::click());
        if !ui.is_rect_visible(rect) {
            return None;
        }
        let painter = ui.painter_at(rect);
        let hover = ui.ctx().animate_bool_with_time(resp.id.with("hover"), ui.rect_contains_pointer(rect), 0.12);
        painter.rect_filled(rect, 8.0, Color32::from_white_alpha((10.0 * hover) as u8));

        let cover_h = GAME_ROW_H - 12.0;
        let cover = Rect::from_min_size(pos2(rect.left() + 8.0, rect.top() + 6.0), vec2((cover_h * 0.75).floor(), cover_h));
        self.draw_game_cover(&painter, cover, 6.0, g);

        // Right to left: ⋯, the buttons, the status.
        let more = Rect::from_center_size(pos2(rect.right() - 28.0, rect.center().y), vec2(32.0, 28.0));
        let mut x = more.left() - 8.0;
        let mut place = |w: f32| {
            let r = Rect::from_min_size(pos2(x - w, rect.center().y - 15.0), vec2(w, 30.0));
            x = r.left() - 6.0;
            r
        };
        let state = mount.map(|m| m.state);
        let busy = matches!(state, Some(MountState::Mounting | MountState::Unmounting));
        let open = matches!(state, Some(MountState::Browsing));
        if busy {
            let r = place(30.0);
            painter.text(r.center(), Align2::CENTER_CENTER, "…", FontId::proportional(18.0), MUTED);
        } else if mount.is_some() {
            if ui.put(place(64.0), egui::Button::new("Stop")).on_hover_text("Unmount the game drive").clicked() {
                act = Some(GameAct::Stop(g.id.clone()));
            }
            if open && ui.put(place(80.0), primary(&format!("{} Play", icon::PLAY))).clicked() {
                act = Some(GameAct::Play(g.clone()));
            }
        } else if ui.add_enabled_ui(self.vc_ok, |ui| ui.put(place(92.0), primary(&format!("{}  Play", icon::PLAY)))).inner.clicked() {
            act = Some(GameAct::Play(g.clone()));
        }
        if let Some(m) = mount {
            let (text, color) = mount_status(m);
            let gal = painter.layout_no_wrap(text, FontId::proportional(12.5), color);
            painter.galley(pos2(x - gal.size().x, rect.center().y - gal.size().y / 2.0), gal.clone(), color);
            x -= gal.size().x + 10.0;
        }

        let text_x = cover.right() + 14.0;
        let room = (x - 8.0 - text_x).max(40.0);
        let mut meta = g.last_played.map(fmt_ago).unwrap_or_else(|| "Never played".into());
        meta += &format!("  ·  {}", fmt_size(g.content));
        if !g.tags.is_empty() {
            meta += &format!("  ·  {}", g.tags.join(", "));
        }
        let top = rect.center().y - 19.0;
        painter.galley(pos2(text_x, top), one_line(&painter, &g.name, 14.5, TEXT, room), TEXT);
        painter.galley(pos2(text_x, top + 21.0), one_line(&painter, &meta, 12.5, MUTED, room), MUTED);

        self.game_menus(ui, &resp, g, mount, more, false).or(act)
    }

    /// Draw a texture scaled to fit inside `rect` (no cropping). Requests it if not loaded.
    fn draw_fit(&mut self, painter: &egui::Painter, rect: Rect, tid: &str) -> bool {
        if let Some((tex, used, at)) = self.textures.get_mut(tid) {
            *used = self.frame_no;
            let [w, h] = tex.size();
            let scale = (rect.width() / w as f32).min(rect.height() / h as f32);
            let r = Rect::from_center_size(rect.center(), vec2(w as f32 * scale, h as f32 * scale));
            painter.image(tex.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE.gamma_multiply(fade_since(painter.ctx(), *at, 0.25)));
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
        if matches!(self.game_dialog, Some(GameDialog::Bulk(_))) {
            return self.ui_bulk_dialog(ctx);
        }
        let all_tags = self.game_tags.clone();
        let Some(dialog) = &mut self.game_dialog else { return };
        let title = match dialog {
            GameDialog::Scanning(_) | GameDialog::Add { .. } | GameDialog::Bulk(_) => "Add game",
            GameDialog::Edit { .. } => "Edit game",
            GameDialog::Delete { .. } => "Delete game",
            GameDialog::NeedVeraCrypt => VERACRYPT_TITLE,
        };
        let delete_after = self.shared.config.lock().unwrap().delete_after_import;
        let vault_root = self.shared.vault().root;
        let vc_ok = self.vc_ok;
        let (mut close, mut submit, mut recheck) = (false, false, false);
        modal(ctx, "game_dialog", 440.0, |ui| {
                modal_title(ui, title);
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
                                if game_chip(ui, &format!("{t}  {}", icon::CLOSE)).on_hover_text("Remove").clicked() {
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
                    GameDialog::NeedVeraCrypt => recheck = veracrypt_guide(ui),
                    GameDialog::Bulk(_) => {}
                }
                ui.add_space(8.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let ok = match dialog {
                        GameDialog::Scanning(_) | GameDialog::NeedVeraCrypt | GameDialog::Bulk(_) => None,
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
        if recheck {
            return self.recheck_veracrypt();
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

    /// Review of several games before they are queued: what was found, what was skipped, what to change.
    fn ui_bulk_dialog(&mut self, ctx: &egui::Context) {
        let existing: HashSet<String> = self.games.iter().map(|g| g.name.trim().to_lowercase()).collect();
        let all_tags = self.game_tags.clone();
        let vault_root = self.shared.vault().root;
        let vc_ok = self.vc_ok;
        let Some(GameDialog::Bulk(b)) = &mut self.game_dialog else { return };
        b.poll(&existing);
        let (mut close, mut submit) = (false, false);
        modal(ctx, "game_dialog", 640.0, |ui| {
            modal_title(ui, "Add games");
            let scanning = b.rx.is_some();
            if scanning {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("Scanning… {} of {}", b.items.len() + b.skipped.len(), b.expect));
                });
            } else if b.items.is_empty() {
                ui.label(RichText::new("No games found.").color(MUTED));
            }
            if !b.items.is_empty() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} found", b.items.len())).color(MUTED).small());
                    if ui.add(link("All")).clicked() {
                        b.items.iter_mut().for_each(|i| i.pick = true);
                    }
                    if ui.add(link("None")).clicked() {
                        b.items.iter_mut().for_each(|i| i.pick = false);
                    }
                });
                egui::ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
                    for (n, it) in b.items.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut it.pick, "");
                            ui.add(egui::TextEdit::singleline(&mut it.name).desired_width(200.0).margin(Margin::symmetric(6, 4)));
                            exe_combo_at(ui, ("bulk_exe", n), &it.scan.exes, &mut it.exe, 200.0);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(fmt_size(it.scan.total)).color(MUTED).small());
                            });
                        });
                        if it.dup {
                            ui.horizontal(|ui| {
                                ui.add_space(26.0);
                                ui.label(RichText::new("A game with this name is already added.").color(WARN).small());
                            });
                        }
                    }
                });
            }
            if !b.skipped.is_empty() {
                ui.add_space(4.0);
                ui.collapsing(format!("Skipped ({})", b.skipped.len()), |ui| {
                    for (name, why) in &b.skipped {
                        ui.label(RichText::new(format!("{name}: {why}")).color(MUTED).small());
                    }
                });
            }
            let picked = b.items.iter().filter(|i| i.pick).count();
            if !b.items.is_empty() {
                let content: u64 = b.items.iter().filter(|i| i.pick).map(|i| i.scan.total).sum();
                let need: u64 = b.items.iter().filter(|i| i.pick).map(|i| games::container_size(i.scan.total)).sum();
                let free = games::disk_free(&vault_root);
                let mut line = format!("{picked} selected · {}  →  containers {}", fmt_size(content), fmt_size(need));
                if let Some(f) = free {
                    line.push_str(&format!(" · {} free", fmt_size(f)));
                }
                ui.add_space(6.0);
                ui.label(RichText::new(line).color(MUTED).small());
                if !b.delete && free.is_some_and(|f| f < need) {
                    ui.label(RichText::new("Not enough free space for all of them. The ones that don't fit fail one by one.").color(WARN).small());
                }

                field_label(ui, "Tags for all of them");
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let mut remove = None;
                    for t in b.tags.iter() {
                        if game_chip(ui, &format!("{t}  {}", icon::CLOSE)).on_hover_text("Remove").clicked() {
                            remove = Some(t.clone());
                        }
                    }
                    if let Some(r) = remove {
                        b.tags.retain(|t| *t != r);
                    }
                    if let Some(t) = tag_input(ui, &all_tags, &b.tags, &mut b.tag_input) {
                        b.tags.push(t);
                    }
                });

                ui.add_space(4.0);
                ui.checkbox(&mut b.delete, "Delete the originals once each game is added");
                if b.delete && picked > 0 {
                    ui.label(RichText::new(format!("{picked} folders or archives are deleted after they are copied in. Multi-part RARs are always kept.")).color(WARN).small());
                }
                ui.label(RichText::new("Windows asks for admin permission once per game. Covers can be set afterwards.").color(MUTED).small());
            }
            if !vc_ok && b.err.is_empty() {
                ui.label(RichText::new("VeraCrypt is not installed.").color(DANGER));
            }
            if !b.err.is_empty() {
                ui.label(RichText::new(b.err.as_str()).color(DANGER));
            }
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if picked == 1 { "Add 1 game".to_string() } else { format!("Add {picked} games") };
                if ui.add_enabled(vc_ok && !scanning && picked > 0, primary(&label)).clicked() {
                    submit = true;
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
            return self.start_bulk_add();
        }
        if close {
            self.game_dialog = None;
        }
    }

    /// Queue what is ticked in the review dialog.
    fn start_bulk_add(&mut self) {
        let Some(sess) = self.shared.session() else { return };
        let Some(GameDialog::Bulk(b)) = &mut self.game_dialog else { return };
        let err = if games::VeraCrypt::find().is_none() {
            Some("VeraCrypt is not installed.")
        } else if b.items.iter().any(|i| i.pick && i.name.trim().is_empty()) {
            Some("A name is empty.")
        } else if self.shared.importing.swap(true, Ordering::SeqCst) {
            Some("Another import is running.")
        } else {
            None
        };
        if let Some(e) = err {
            b.err = e.into();
            return;
        }
        let Some(GameDialog::Bulk(Bulk { items, tags, delete, .. })) = self.game_dialog.take() else { return };
        let jobs: Vec<games::Job> = items
            .into_iter()
            .filter(|i| i.pick)
            .map(|i| games::Job { exe: i.scan.exes[i.exe].clone(), name: i.name.trim().to_string(), tags: tags.clone(), scan: i.scan })
            .collect();
        *self.shared.progress.lock().unwrap() = Some(importer::Progress { title: format!("Adding {} games", jobs.len()), ..Default::default() });
        let st = self.shared.clone();
        std::thread::spawn(move || games::add_many(st, sess, jobs, delete));
    }
}

impl Bulk {
    /// Take in what the scan has found so far. A game whose name is already in `existing` starts unticked.
    fn poll(&mut self, existing: &HashSet<String>) {
        let Some(rx) = &self.rx else { return };
        let mut closed = false;
        loop {
            match rx.try_recv() {
                Ok(Found::Game(scan)) => {
                    let dup = existing.contains(&scan.name.trim().to_lowercase());
                    self.items.push(BulkItem { name: scan.name.clone(), exe: 0, pick: !dup, dup, scan });
                }
                Ok(Found::Skipped { name, why }) => self.skipped.push((name, why)),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    closed = true;
                    break;
                }
            }
        }
        if closed {
            self.rx = None;
        }
    }
}

const IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp", "bmp", "gif", "tif", "tiff"];

/// Game cards: (columns, width, cover height, total height). Covers are 3:4.
fn game_metrics(avail: f32) -> (usize, f32, f32, f32) {
    let cols = ((avail + CARD_GAP) / (180.0 + CARD_GAP)).floor().max(1.0) as usize;
    let w = ((avail - CARD_GAP * (cols as f32 - 1.0)) / cols as f32).floor();
    let cover_h = (w * 4.0 / 3.0).floor();
    (cols, w, cover_h, cover_h + 46.0)
}

/// What a mounted game's status pill (or list column) says, and in which colour.
pub(super) fn mount_status(m: games::Mount) -> (String, Color32) {
    match m.state {
        MountState::Mounting => ("Starting…".to_string(), MUTED),
        MountState::Running => (format!("Running · {}:", m.letter), OK),
        MountState::Browsing => (format!("Open · {}:", m.letter), ACCENT),
        MountState::Unmounting => ("Closing…".to_string(), MUTED),
    }
}

/// Game tag chip (no '#', so it doesn't look like a media tag).
fn game_chip(ui: &mut egui::Ui, text: &str) -> egui::Response {
    chip(ui, text)
}

/// Card menu (⋯ and right-click).
fn veracrypt_download(ui: &mut egui::Ui) {
    let r = ui.add(primary("Download VeraCrypt")).on_hover_text(VERACRYPT_URL);
    if r.clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(VERACRYPT_URL));
    }
}

/// Why and how to install it. Returns true for "Check again".
fn veracrypt_guide(ui: &mut egui::Ui) -> bool {
    ui.label(RichText::new("DPersonal keeps each game in its own encrypted container. VeraCrypt is the free app that creates and opens them.").color(MUTED));
    ui.add_space(10.0);
    let steps = [
        "Download the Windows EXE installer from the official website.",
        "Run it, choose Install and keep the default options.",
        "Come back here. DPersonal finds it by itself.",
    ];
    for (n, step) in steps.iter().enumerate() {
        ui.horizontal_top(|ui| {
            ui.label(RichText::new(format!("{}.", n + 1)).color(ACCENT).strong());
            ui.add(egui::Label::new(*step).wrap());
        });
    }
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        veracrypt_download(ui);
        ui.add_space(6.0);
        ui.add(link("Check again")).clicked()
    })
    .inner
}

fn game_menu(ui: &mut egui::Ui, g: &Game, mount: Option<games::Mount>, vc_ok: bool, all_tags: &[String], input: &mut String, inline_tags: bool) -> Option<GameAct> {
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
    if ui.button("Details").clicked() {
        act = Some(GameAct::Details(g.clone()));
        ui.close_menu();
    }
    // In the click popup the tags open in place (a submenu needs a real menu around it).
    let tag = if inline_tags {
        ui.collapsing("Add tag", |ui| tag_picker(ui, all_tags, &g.tags, input)).body_returned.flatten()
    } else {
        tag_menu(ui, "Add tag", all_tags, &g.tags, input)
    };
    if let Some(t) = tag {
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
    let width = ui.available_width();
    exe_combo_at(ui, "game_exe", exes, current, width);
}

/// Same, one of several on the page: `salt` tells them apart.
fn exe_combo_at(ui: &mut egui::Ui, salt: impl std::hash::Hash, exes: &[String], current: &mut usize, width: f32) {
    let text = exes.get(*current).map(|e| truncate(e, (width / 7.0) as usize)).unwrap_or_default();
    egui::ComboBox::from_id_salt(salt).selected_text(text).width(width).show_ui(ui, |ui| {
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

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn bulk(rx: Receiver<Found>) -> Bulk {
        Bulk { rx: Some(rx), expect: 3, items: Vec::new(), skipped: Vec::new(), tags: Vec::new(), tag_input: String::new(), delete: false, err: String::new() }
    }

    #[test]
    fn bulk_poll_collects_results_and_unticks_duplicates() {
        let dir = std::env::temp_dir().join(format!("dpv-bulk-{}", crate::crypto::random_id()));
        for g in ["New Game", "Old Game"] {
            std::fs::create_dir_all(dir.join(g)).unwrap();
            std::fs::write(dir.join(g).join("run.exe"), [1u8; 10]).unwrap();
        }
        std::fs::create_dir_all(dir.join("Empty")).unwrap();

        let (tx, rx) = mpsc::channel();
        games::discover(&games::children(&dir).unwrap(), &mut |_, _| None, |f| tx.send(f).is_ok());
        let mut b = bulk(rx);
        let existing = HashSet::from(["old game".to_string()]);

        // Everything is in, but the sender is still there: keep listening.
        b.poll(&existing);
        assert!(b.rx.is_some());
        assert_eq!(b.skipped.len(), 1);
        let rows: Vec<(&str, bool, bool)> = b.items.iter().map(|i| (i.name.as_str(), i.pick, i.dup)).collect();
        assert_eq!(rows, [("New Game", true, false), ("Old Game", false, true)]);

        // Sender gone: the scan is over.
        drop(tx);
        b.poll(&existing);
        assert!(b.rx.is_none());
        assert_eq!(b.items.len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
