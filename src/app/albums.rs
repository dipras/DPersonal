//! Albums home: cards, tag filter, selection.

use super::*;

impl App {
    // ------------------------------------------------------------ albums home

    /// Sort menu; the choice is saved and applies to albums and media.
    pub(super) fn ui_sort(&mut self, ui: &mut egui::Ui) {
        use crate::config::SortBy::{Added, Date, Name};
        const ORDERS: [(crate::config::SortBy, bool, &str); 6] = [
            (Added, true, "Recently added"),
            (Added, false, "First added"),
            (Date, true, "Newest"),
            (Date, false, "Oldest"),
            (Name, false, "Name A–Z"),
            (Name, true, "Name Z–A"),
        ];
        let now = (self.sort_by, self.sort_desc);
        if let Some((by, desc)) = sort_menu(ui, &ORDERS, now) {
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

    /// Grid | list switch for albums and media; the choice is saved and applies to the library and to private.
    pub(super) fn ui_view_toggle(&mut self, ui: &mut egui::Ui) {
        let Some(mode) = view_toggle(ui, self.library_view) else { return };
        self.library_view = mode;
        self.shared.config.lock().unwrap().library_view = mode;
        let _ = self.shared.save_config();
    }

    pub(super) fn ui_albums(&mut self, ctx: &egui::Context) {
        let mut lock = false;
        egui::TopBottomPanel::top("albums_bar").frame(bar_frame()).show_separator_line(false).show(ctx, |ui| {
            ui.horizontal(|ui| {
                self.ui_tabs(ui);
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

        // Media section (tag filter active) supports selection like an album page.
        if let Some(a) = self.ui_selection_bar(ctx, true) {
            self.apply_selection(a);
        }
        self.ui_progress(ctx);

        let mut open: Option<Option<String>> = None;
        let mut resume: Option<String> = None;
        let mut click: Option<TileClick> = None;
        egui::CentralPanel::default().frame(body_frame()).show(ctx, |ui| {
            ui.set_opacity(self.page_fade(ctx));
            if self.cards.is_empty() && !self.filter_active() {
                return self.empty_state(ui, "No albums yet", "Add files, import a folder or a ZIP/RAR/7z, or drop them here.");
            }
            let (cols, w, cover_h, h) = card_metrics(ui.available_width());
            let list = self.library_view == crate::config::ViewMode::List;

            if self.filter_active() {
                // Albums + Unsorted media matching the tags.
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    section_label(ui, &format!("Albums ({})", self.card_view.len()));
                    if self.card_view.is_empty() {
                        ui.label(RichText::new("No matching albums.").color(MUTED));
                    } else if list {
                        let (rw, rcols) = (ui.available_width(), list_columns(ui.available_width()));
                        ui.spacing_mut().item_spacing = vec2(0.0, ROW_GAP);
                        for i in 0..self.card_view.len() {
                            let ci = self.card_view[i];
                            if self.album_row(ui, ci, rw, rcols) {
                                open = Some(self.cards[ci].id.clone());
                            }
                        }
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
                    section_label(ui, &format!("Media ({})", self.view.len()));
                    if self.view.is_empty() {
                        ui.label(RichText::new("No matching media.").color(MUTED));
                    } else if list {
                        click = self.list_all(ui);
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
            if list {
                ui.spacing_mut().item_spacing = vec2(0.0, ROW_GAP);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, ALBUM_ROW_H, self.card_view.len(), |ui, range| {
                    let (rw, rcols) = (ui.available_width(), list_columns(ui.available_width()));
                    for i in range {
                        let ci = self.card_view[i];
                        if self.album_row(ui, ci, rw, rcols) {
                            open = Some(self.cards[ci].id.clone());
                        }
                    }
                });
                return;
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

    /// "Continue watching": one row of videos left in the middle, folded to its title by a click on it (kept in the
    /// settings). Returns the clicked video.
    fn ui_unfinished(&mut self, ui: &mut egui::Ui) -> Option<String> {
        if self.unfinished.is_empty() {
            return None;
        }
        let (mut open, mut forget) = (None, None);
        const W: f32 = 176.0;
        let (cover_h, h) = (W * 9.0 / 16.0, W * 9.0 / 16.0 + 24.0);
        let fit = ((ui.available_width() + 12.0) / (W + 12.0)).floor().max(1.0) as usize;

        let collapsed = self.shared.config.lock().unwrap().continue_collapsed;
        let unfolded = ease(ui.ctx().animate_bool_with_time(egui::Id::new("continue_unfolded"), !collapsed, 0.18));
        // Folded, the title says how many are waiting.
        let title = if collapsed { format!("Continue watching · {}", self.unfinished.len()) } else { "Continue watching".to_string() };
        if collapse_label(ui, &title, unfolded, if collapsed { "Show" } else { "Hide" }).clicked() {
            self.shared.config.lock().unwrap().continue_collapsed = !collapsed;
            let _ = self.shared.save_config();
        }
        if unfolded > 0.0 {
            // The row slides open and shut inside a clipped box of growing height.
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h * unfolded), Sense::hover());
            let area = Rect::from_min_size(rect.min, vec2(rect.width(), h));
            let mut row = ui.new_child(egui::UiBuilder::new().max_rect(area).layout(Layout::left_to_right(Align::Min)));
            row.set_clip_rect(rect.intersect(ui.clip_rect()));
            row.set_opacity(unfolded);
            row.spacing_mut().item_spacing.x = 12.0;
            let ui = &mut row;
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
                let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.12);
                painter.rect_filled(cover, 8.0, Color32::from_black_alpha((70.0 * hover) as u8));
                painter.text(cover.center() + vec2(2.0, 0.0), Align2::CENTER_CENTER, icon::PLAY, FontId::proportional(20.0), Color32::WHITE.gamma_multiply(hover));
                // How far, inside the rounded corners.
                let bar = Rect::from_min_max(cover.left_bottom() + vec2(8.0, -8.0), cover.right_bottom() - vec2(8.0, 6.0));
                painter.rect_filled(bar, 2.0, Color32::from_black_alpha(170));
                let done = r.pos as f32 / r.dur.max(1) as f32;
                painter.rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * done.min(1.0), bar.height())), 2.0, ACCENT);
                let g = one_line(&painter, &name, 13.0, TEXT, W);
                painter.galley(cover.left_bottom() + vec2(0.0, 6.0), g, TEXT);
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
        }
        ui.add_space(8.0 + 6.0 * unfolded);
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
    pub(super) fn ui_selection_bar(&mut self, ctx: &egui::Context, taggable: bool) -> Option<SelAction> {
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
        let shown = !self.selected.is_empty();
        egui::TopBottomPanel::bottom("selection").frame(bar_frame().fill(SURFACE)).show_separator_line(false).show_animated(ctx, shown, |ui| {
            ui.horizontal(|ui| {
                if icon_button(ui, icon::CLOSE, "Clear selection (Esc)").clicked() {
                    self.selected.clear();
                }
                ui.label(format!("{} selected", self.selected.len()));
                if ui.button("Select all").clicked() {
                    self.selected = self.view.iter().map(|&i| self.items[i].id.clone()).collect();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let del = if armed { danger("Confirm delete") } else { egui::Button::new(RichText::new("Delete").color(DANGER)) };
                    if ui.add(del).clicked() {
                        if armed {
                            out = Some(SelAction::Delete);
                        } else {
                            self.delete_sel_armed = Some(Instant::now());
                        }
                    }
                    if ui.button("Export…").on_hover_text("Save copies as normal files").clicked() {
                        out = Some(SelAction::Export);
                    }
                    if ui.button("Move to…").clicked() {
                        out = Some(SelAction::Move);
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

    pub(super) fn apply_selection(&mut self, action: SelAction) {
        let ids: Vec<String> = self.selected.iter().cloned().collect();
        let n = ids.len();
        match action {
            SelAction::Export => self.export_selected(),
            SelAction::Move => self.open_move(ids, None),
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
        if ctx.wants_keyboard_input() || self.dialog.is_some() || self.details.is_some() || self.settings.is_some() {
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
        let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.14);
        painter.rect_filled(cover, 10.0, Color32::from_white_alpha((22.0 * hover) as u8));

        let name_color = if unsorted { MUTED } else { TEXT };
        painter.galley(pos2(rect.left(), cover.bottom() + 7.0), one_line(&painter, &name, 14.5, name_color, w), name_color);
        let mut meta = count_label(photos, videos);
        if !tags.is_empty() {
            meta += &format!("  ·  {}", tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join("  "));
        }
        painter.galley(pos2(rect.left(), cover.bottom() + 27.0), one_line(&painter, &meta, 12.5, MUTED, w), MUTED);
        resp.clicked()
    }

    /// An album as a row: small cover, name over its count and tags, and the date of its newest media.
    pub(super) fn album_row(&mut self, ui: &mut egui::Ui, ci: usize, width: f32, cols: (bool, bool)) -> bool {
        let (rect, resp) = ui.allocate_exact_size(vec2(width, ALBUM_ROW_H), Sense::click());
        if !ui.is_rect_visible(rect) {
            return false;
        }
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        let painter = ui.painter_at(rect);
        let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.14);
        painter.rect_filled(rect, 8.0, Color32::from_white_alpha((10.0 * hover) as u8));

        let (name, tags, photos, videos, tid, unsorted, date) = {
            let c = &self.cards[ci];
            (c.name.clone(), c.tags.clone(), c.photos, c.videos, c.cover.clone(), c.id.is_none(), if self.sort_by == crate::config::SortBy::Added { c.latest } else { c.latest_date })
        };
        let cover = Rect::from_min_size(pos2(rect.left() + 8.0, rect.top() + 8.0), vec2(64.0, ALBUM_ROW_H - 16.0));
        painter.rect_filled(cover, 6.0, SURFACE2);
        if !tid.is_some_and(|t| self.draw_thumb(&painter, cover, 6.0, &t)) {
            let glyph = if unsorted { icon::IMAGE } else { icon::ALBUM };
            painter.text(cover.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(20.0), SURFACE3);
        }

        // Only the date column: an album's size would mean reading all of its items.
        let cols = (false, cols.1);
        let text_x = cover.right() + 14.0;
        let room = (rect.right() - columns_width(cols) - 8.0 - text_x).max(40.0);
        let name_color = if unsorted { MUTED } else { TEXT };
        let mut meta = count_label(photos, videos);
        if !tags.is_empty() {
            meta += &format!("  ·  {}", tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join("  "));
        }
        let top = rect.center().y - 19.0;
        painter.galley(pos2(text_x, top), one_line(&painter, &name, 14.5, name_color, room), name_color);
        painter.galley(pos2(text_x, top + 21.0), one_line(&painter, &meta, 12.5, MUTED, room), MUTED);
        paint_columns(&painter, rect, cols, "", &fmt_date(date));
        resp.clicked()
    }
}
