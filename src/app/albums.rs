//! Albums home: cards, tag filter, selection.

use super::*;

impl App {
    // ------------------------------------------------------------ albums home

    /// Sort menu + direction; the choice is saved and applies to albums and media.
    pub(super) fn ui_sort(&mut self, ui: &mut egui::Ui) {
        use crate::config::SortBy;
        let label = |s: SortBy| match s {
            SortBy::Added => "Recently added",
            SortBy::Date => "Date",
            SortBy::Name => "Name",
        };
        let (mut by, mut desc) = (self.sort_by, self.sort_desc);
        egui::ComboBox::from_id_salt(("sort", ui.id())).width(130.0).selected_text(label(by)).show_ui(ui, |ui| {
            for s in [SortBy::Added, SortBy::Date, SortBy::Name] {
                if ui.selectable_value(&mut by, s, label(s)).clicked() {
                    desc = s != SortBy::Name; // newest first, names A→Z
                }
            }
        });
        let (arrow, tip) = match (by == SortBy::Name, desc) {
            (true, false) => ("A→Z", "Z→A"),
            (true, true) => ("Z→A", "A→Z"),
            (false, true) => ("Newest", "Oldest first"),
            (false, false) => ("Oldest", "Newest first"),
        };
        if ui.button(arrow).on_hover_text(format!("Switch to {tip}")).clicked() {
            desc = !desc;
        }
        if (by, desc) != (self.sort_by, self.sort_desc) {
            self.sort_by = by;
            self.sort_desc = desc;
            {
                let mut c = self.shared.config.lock().unwrap();
                c.sort_by = by;
                c.sort_desc = desc;
            }
            let _ = self.shared.save_config();
            self.reload_items();
        }
    }

    pub(super) fn ui_albums(&mut self, ctx: &egui::Context) {
        let mut lock = false;
        let mut new_album = false;
        egui::TopBottomPanel::top("albums_bar").frame(bar_frame()).show(ctx, |ui| {
            ui.horizontal(|ui| {
                self.ui_tabs(ui);
                ui.label(RichText::new(self.card_view.len().to_string()).color(MUTED));
                ui.add_space(12.0);
                if search_box(ui, &mut self.album_query, "Search", 220.0).changed() {
                    self.refilter();
                }
                ui.add_space(6.0);
                self.ui_sort(ui);
                if self.shared.private().is_some() && ui.button("+ New album").clicked() {
                    new_album = true;
                }
                lock = self.toolbar_right(ui);
            });
            if !self.facets.is_empty() {
                ui.add_space(2.0);
                self.ui_tag_filter(ui, true);
            }
        });
        if lock {
            return self.lock_now(ctx, "");
        }
        if new_album {
            self.dialog = Some(Dialog::NewAlbum { name: String::new(), err: String::new() });
        }

        // Media section (tag filter active) supports selection like an album page.
        if let Some(a) = self.ui_selection_bar(ctx, None, true) {
            self.apply_selection(ctx, a);
        }
        self.ui_progress(ctx);

        let mut open: Option<Option<String>> = None;
        let mut resume: Option<String> = None;
        let mut click: Option<TileClick> = None;
        egui::CentralPanel::default().frame(body_frame()).show(ctx, |ui| {
            if self.cards.is_empty() && !self.filter_active() {
                return self.empty_state(ui, "No albums yet", "Add files, import a folder or a ZIP/RAR, or drop them here.");
            }
            let (cols, w, cover_h, h) = card_metrics(ui.available_width());

            if self.filter_active() {
                // Albums + Unsorted media matching the tags.
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    section_label(ui, &format!("Albums  {}", self.card_view.len()));
                    if self.card_view.is_empty() {
                        ui.label(RichText::new("No matching albums.").color(MUTED));
                    } else {
                        ui.spacing_mut().item_spacing = vec2(CARD_GAP, CARD_GAP);
                        for row in 0..self.card_view.len().div_ceil(cols) {
                            ui.horizontal(|ui| {
                                for c in 0..cols {
                                    let Some(&ci) = self.card_view.get(row * cols + c) else { break };
                                    if self.album_card(ui, ci, w, cover_h, h) {
                                        open = Some(self.cards[ci].id.clone());
                                    }
                                }
                            });
                        }
                    }
                    ui.add_space(16.0);
                    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                    section_label(ui, &format!("Media  {}", self.view.len()));
                    if self.view.is_empty() {
                        ui.label(RichText::new("No matching media.").color(MUTED));
                    } else {
                        click = self.grid_all(ui);
                    }
                });
                return;
            }

            if self.card_view.is_empty() {
                ui.centered_and_justified(|ui| ui.label(RichText::new("No matching albums.").color(MUTED)));
                return;
            }
            if self.album_query.trim().is_empty() {
                resume = self.ui_unfinished(ui);
            }
            let rows = self.card_view.len().div_ceil(cols);
            ui.spacing_mut().item_spacing = vec2(CARD_GAP, CARD_GAP);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, h, rows, |ui, range| {
                for row in range {
                    ui.horizontal(|ui| {
                        for c in 0..cols {
                            let Some(&ci) = self.card_view.get(row * cols + c) else { break };
                            if self.album_card(ui, ci, w, cover_h, h) {
                                open = Some(self.cards[ci].id.clone());
                            }
                        }
                    });
                }
            });
        });
        if let Some(id) = resume {
            return self.open_unfinished(&id);
        }
        if let Some(id) = open {
            return self.open_album(id);
        }
        self.handle_tile_click(click);
        if self.selection_keys(ctx) && self.filter_active() {
            self.tags.clear();
            self.refilter();
        }
    }

    /// "Continue watching": one row of videos left in the middle. Returns the clicked one.
    fn ui_unfinished(&mut self, ui: &mut egui::Ui) -> Option<String> {
        if self.unfinished.is_empty() {
            return None;
        }
        let (mut open, mut forget) = (None, None);
        const W: f32 = 176.0;
        let (cover_h, h) = (W * 9.0 / 16.0, W * 9.0 / 16.0 + 24.0);
        let fit = ((ui.available_width() + 12.0) / (W + 12.0)).floor().max(1.0) as usize;
        section_label(ui, "Continue watching");
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            for i in self.unfinished.iter().copied().take(fit).collect::<Vec<_>>() {
                let (id, name, thumb, r) = {
                    let it = &self.items[i];
                    let Some(r) = it.resume else { continue };
                    (it.id.clone(), it.name.clone(), it.thumb.clone(), r)
                };
                let (rect, resp) = ui.allocate_exact_size(vec2(W, h), Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(&name);
                let cover = Rect::from_min_size(rect.min, vec2(W, cover_h));
                let painter = ui.painter_at(rect.expand(2.0));
                painter.rect_filled(cover, 8.0, SURFACE2);
                if let Some(t) = thumb {
                    self.draw_thumb(&painter, cover, 8.0, &t);
                }
                painter.circle_filled(cover.center(), 18.0, Color32::from_black_alpha(140));
                painter.text(cover.center() + vec2(2.0, 0.0), Align2::CENTER_CENTER, icon::PLAY, FontId::proportional(15.0), Color32::WHITE);
                // How far, inside the rounded corners.
                let bar = Rect::from_min_max(cover.left_bottom() + vec2(8.0, -9.0), cover.right_bottom() - vec2(8.0, 5.0));
                painter.rect_filled(bar, 2.0, Color32::from_black_alpha(170));
                let done = r.pos as f32 / r.dur.max(1) as f32;
                painter.rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * done.min(1.0), bar.height())), 2.0, ACCENT);
                if resp.hovered() {
                    painter.rect_stroke(cover, 8.0, Stroke::new(2.0_f32, ACCENT), egui::StrokeKind::Outside);
                }
                painter.text(cover.left_bottom() + vec2(0.0, 6.0), Align2::LEFT_TOP, truncate(&name, 24), FontId::proportional(12.5), TEXT);
                if resp.clicked() {
                    open = Some(id.clone());
                }
                resp.context_menu(|ui| {
                    if ui.button("Remove from this list").clicked() {
                        forget = Some(id.clone());
                        ui.close_menu();
                    }
                });
            }
        });
        ui.add_space(14.0);
        section_label(ui, "Albums");
        if let (Some(id), Some(sess)) = (forget, self.shared.session()) {
            match sess.set_position(&id, 0.0, 0.0) {
                Ok(()) => self.shared.bump_index(),
                Err(e) => self.toast(format!("{e:#}")),
            }
        }
        open
    }

    /// Tag filter of the home page and Unsorted.
    pub(super) fn ui_tag_filter(&mut self, ui: &mut egui::Ui, home: bool) {
        let all = self.tags.all;
        let text = if home { &mut self.album_query } else { &mut self.query };
        if !self.tags.ui(ui, &self.facets, text) {
            return;
        }
        if self.tags.all != all {
            self.shared.config.lock().unwrap().tag_match_all = self.tags.all;
            let _ = self.shared.save_config();
        }
        self.selected.clear();
        self.refilter();
    }

    /// Bottom bar while items are selected. `taggable`: the items are Unsorted (own tags).
    pub(super) fn ui_selection_bar(&mut self, ctx: &egui::Context, current: Option<&str>, taggable: bool) -> Option<SelAction> {
        if self.selected.is_empty() {
            return None;
        }
        let armed = self.delete_sel_armed.is_some_and(|t| t.elapsed() < Duration::from_secs(3));
        let sel_tags: Vec<String> = if taggable {
            self.items
                .iter()
                .filter(|it| self.selected.contains(&it.id))
                .flat_map(|it| it.tags.iter().cloned())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect()
        } else {
            Vec::new()
        };
        let mut out = None;
        egui::TopBottomPanel::bottom("selection").frame(bar_frame().fill(ACCENT_SOFT)).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if icon_button(ui, icon::CLOSE, "Clear selection (Esc)").clicked() {
                    self.selected.clear();
                }
                ui.label(RichText::new(format!("{} selected", self.selected.len())).strong().color(Color32::WHITE));
                ui.add_space(8.0);
                if ui.button("Select all").clicked() {
                    self.selected = self.view.iter().map(|&i| self.items[i].id.clone()).collect();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let del = if armed { "Confirm delete" } else { "Delete" };
                    if ui.add(danger(del)).clicked() {
                        if armed {
                            out = Some(SelAction::Delete);
                        } else {
                            self.delete_sel_armed = Some(Instant::now());
                        }
                    }
                    if ui.button("Export…").on_hover_text("Save copies as normal files").clicked() {
                        out = Some(SelAction::Export);
                    }
                    if self.shared.private().is_some() {
                        let label = format!("Move to {}…", self.other_name());
                        if let Some(t) = move_menu(ui, &label, &self.other_albums, None, true, &mut self.new_album_name) {
                            out = Some(SelAction::Transfer(t));
                        }
                    }
                    if let Some(t) = move_menu(ui, "Move to…", &self.albums, current, current.is_some(), &mut self.new_album_name) {
                        out = Some(SelAction::Move(t));
                    }
                    if taggable {
                        if !sel_tags.is_empty() {
                            ui.menu_button("− Tag", |ui| {
                                ui.set_min_width(160.0);
                                for t in &sel_tags {
                                    if ui.add(egui::Button::new(format!("#{t}")).frame(false)).clicked() {
                                        out = Some(SelAction::Untag(t.clone()));
                                        ui.close_menu();
                                    }
                                }
                            });
                        }
                        if let Some(t) = tag_menu(ui, "+ Tag", &self.all_tags, &[], &mut self.item_tag_input) {
                            out = Some(SelAction::Tag(t));
                        }
                    }
                });
            });
        });
        out
    }

    pub(super) fn apply_selection(&mut self, ctx: &egui::Context, action: SelAction) {
        let ids: Vec<String> = self.selected.iter().cloned().collect();
        let n = ids.len();
        match action {
            SelAction::Export => self.export_selected(),
            SelAction::Move(t) => self.move_items(ctx, ids, t),
            SelAction::Transfer(target) => self.transfer(ctx, Moving { ids, target, album: None }),
            SelAction::Delete => {
                self.delete_sel_armed = None;
                if self.op(|s| s.delete_items(&ids)) {
                    self.selected.clear();
                    self.toast(format!("Deleted {n}"));
                }
            }
            SelAction::Tag(t) => {
                if self.op(|s| s.tag_items(&ids, std::slice::from_ref(&t), &[])) {
                    self.toast(format!("Tagged {n} with #{t}"));
                }
            }
            SelAction::Untag(t) => {
                if self.op(|s| s.tag_items(&ids, &[], std::slice::from_ref(&t))) {
                    self.toast(format!("Removed #{t} from {n}"));
                }
            }
        }
    }

    pub(super) fn handle_tile_click(&mut self, click: Option<TileClick>) {
        match click {
            Some(TileClick::Plain(pos)) if self.selected.is_empty() => self.open_viewer(pos),
            Some(TileClick::Plain(pos)) | Some(TileClick::Toggle(pos)) => {
                let id = self.items[self.view[pos]].id.clone();
                if !self.selected.remove(&id) {
                    self.selected.insert(id);
                }
                self.anchor = Some(pos);
            }
            Some(TileClick::Range(pos)) => {
                let a = self.anchor.unwrap_or(pos).min(self.view.len() - 1);
                let (lo, hi) = (a.min(pos), a.max(pos));
                for p in lo..=hi {
                    self.selected.insert(self.items[self.view[p]].id.clone());
                }
            }
            None => {}
        }
    }

    /// Ctrl+A / Esc / mouse back. Returns true when Esc (or back) was pressed with nothing selected.
    pub(super) fn selection_keys(&mut self, ctx: &egui::Context) -> bool {
        if ctx.wants_keyboard_input() || self.dialog.is_some() || self.settings.is_some() {
            return false;
        }
        let (esc, all, back_btn) = ctx.input(|i| {
            (i.key_pressed(Key::Escape), i.modifiers.command && i.key_pressed(Key::A), i.pointer.button_pressed(PointerButton::Extra1))
        });
        if all {
            self.selected = self.view.iter().map(|&i| self.items[i].id.clone()).collect();
        } else if esc || back_btn {
            if self.selected.is_empty() {
                return true;
            }
            self.selected.clear();
        }
        false
    }
    pub(super) fn album_card(&mut self, ui: &mut egui::Ui, ci: usize, w: f32, cover_h: f32, h: f32) -> bool {
        let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
        if !ui.is_rect_visible(rect) {
            return false;
        }
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        let painter = ui.painter_at(rect.expand(2.0));
        let cover = Rect::from_min_size(rect.min, vec2(w, cover_h));
        painter.rect_filled(cover, 10.0, SURFACE2);
        let (name, tags, photos, videos, tid, unsorted) = {
            let c = &self.cards[ci];
            (c.name.clone(), c.tags.clone(), c.photos, c.videos, c.cover.clone(), c.id.is_none())
        };
        let drawn = tid.is_some_and(|t| self.draw_thumb(&painter, cover, 10.0, &t));
        if !drawn {
            let glyph = if unsorted { icon::IMAGE } else { icon::ALBUM };
            painter.text(cover.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(36.0), SURFACE3);
        }
        if resp.hovered() {
            painter.rect_filled(cover, 10.0, Color32::from_white_alpha(10));
            painter.rect_stroke(cover, 10.0, Stroke::new(2.0_f32, ACCENT), egui::StrokeKind::Outside);
        }

        let mut y = cover.bottom() + 8.0;
        let name_color = if unsorted { MUTED } else { TEXT };
        let galley = painter.layout(name, FontId::proportional(15.0), name_color, w);
        let name_g = if galley.rows.len() > 1 {
            painter.layout_no_wrap(truncate(&self.cards[ci].name, (w / 8.0) as usize), FontId::proportional(15.0), name_color)
        } else {
            galley
        };
        painter.galley(pos2(rect.left(), y), name_g, name_color);
        y += 21.0;
        painter.text(pos2(rect.left(), y), Align2::LEFT_TOP, count_label(photos, videos), FontId::proportional(12.5), MUTED);
        y += 19.0;
        let mut x = rect.left();
        for t in &tags {
            let g = painter.layout_no_wrap(format!("#{t}"), FontId::proportional(11.5), ACCENT);
            let size = g.size() + vec2(12.0, 4.0);
            if x + size.x > rect.right() {
                break;
            }
            let r = Rect::from_min_size(pos2(x, y), size);
            painter.rect_filled(r, size.y / 2.0, ACCENT_SOFT);
            painter.galley(r.min + vec2(6.0, 2.0), g, ACCENT);
            x += size.x + 5.0;
        }
        resp.clicked()
    }
}
