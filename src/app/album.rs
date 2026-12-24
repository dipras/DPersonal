//! Album contents: a grid of tiles, or a list of rows.

use super::*;

impl App {
    // ------------------------------------------------------------ album contents

    pub(super) fn ui_album(&mut self, ctx: &egui::Context) {
        let Place::Album(current) = self.place.clone() else { return };
        let album = self.current_album().cloned();
        let title = album.as_ref().map(|a| a.name.clone()).unwrap_or_else(|| "Unsorted".into());

        let mut lock = false;
        let mut back = false;
        let mut export = false;
        let mut transfer = false;
        let mut tags_changed: Option<Vec<String>> = None;
        egui::TopBottomPanel::top("album_bar").frame(bar_frame()).show_separator_line(false).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if back_button(ui, "Back (Esc)").clicked() {
                    back = true;
                }
                if self.in_private {
                    ui.label(RichText::new("Private  /").color(MUTED));
                }
                ui.label(RichText::new(truncate(&title, 40)).size(17.0).strong());
                if let Some(a) = &album {
                    ui.menu_button(RichText::new(icon::MORE).size(16.0), |ui| {
                        ui.set_min_width(150.0);
                        if ui.button("Export album…").on_hover_text("Save copies as normal files").clicked() {
                            export = true;
                            ui.close_menu();
                        }
                        if ui.button("Move album to…").clicked() {
                            transfer = true;
                            ui.close_menu();
                        }
                        if ui.button("Rename").clicked() {
                            self.dialog = Some(Dialog::Rename { id: a.id.clone(), name: a.name.clone(), err: String::new() });
                            ui.close_menu();
                        }
                        if ui.button(RichText::new("Delete album").color(DANGER)).clicked() {
                            self.dialog = Some(Dialog::DeleteAlbum { id: a.id.clone(), name: a.name.clone() });
                            ui.close_menu();
                        }
                    });
                }
                lock = self.toolbar_right(ui);
            });

            ui.add_space(2.0);
            ui.horizontal(|ui| {
                let (p, v) = self.counts;
                // Only a choice when there is one.
                if p > 0 && v > 0 || self.filter != Filter::All {
                    let opts = [(Filter::All, "All".to_string()), (Filter::Image, format!("Photos {p}")), (Filter::Video, format!("Videos {v}"))];
                    if let Some(f) = segmented(ui, self.filter, &opts) {
                        self.filter = f;
                        self.recompute_view();
                    }
                    ui.add_space(8.0);
                } else if p + v > 0 {
                    ui.label(RichText::new(count_label(p, v)).color(MUTED));
                    ui.add_space(8.0);
                }

                if let Some(a) = &album {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let mut tags = a.tags.clone();
                    let mut changed = false;
                    for t in a.tags.iter() {
                        if chip(ui, &format!("#{t}  {}", icon::CLOSE)).on_hover_text("Remove tag").clicked() {
                            tags.retain(|x| x != t);
                            changed = true;
                        }
                    }
                    if let Some(t) = tag_input(ui, &self.all_tags, &a.tags, &mut self.tag_input) {
                        tags.push(t);
                        changed = true;
                    }
                    if changed {
                        tags_changed = Some(tags);
                    }
                }
            });
            if current.is_none() && !self.facets.is_empty() {
                ui.add_space(2.0);
                self.ui_tag_filter(ui, false);
            }
        });
        if lock {
            return self.lock_now(ctx, "");
        }
        if back {
            return self.go_home();
        }
        if let (true, Some(a)) = (transfer, &album) {
            let ids = self.items.iter().filter(|it| it.album.as_ref() == Some(&a.id)).map(|it| it.id.clone()).collect();
            self.open_move(ids, Some((a.id.clone(), a.name.clone())));
        }
        if let (true, Some(a)) = (export, &album) {
            self.export_album(a);
        }
        if let (Some(tags), Some(a)) = (tags_changed, &album) {
            let id = a.id.clone();
            self.op(|s| s.set_album_tags(&id, tags));
        }

        if let Some(a) = self.ui_selection_bar(ctx, current.is_none()) {
            self.apply_selection(a);
        }
        self.ui_progress(ctx);

        let mut click: Option<TileClick> = None;
        egui::CentralPanel::default().frame(body_frame()).show(ctx, |ui| {
            ui.set_opacity(self.page_fade(ctx));
            if self.view.is_empty() {
                if self.counts.0 + self.counts.1 == 0 {
                    self.empty_state(ui, "This album is empty", "Add files, or drop them here.");
                } else {
                    ui.centered_and_justified(|ui| ui.label(RichText::new("Nothing matches.").color(MUTED)));
                }
                return;
            }
            click = match self.library_view {
                crate::config::ViewMode::Grid => self.ui_grid(ui),
                crate::config::ViewMode::List => self.ui_list(ui),
            };
        });
        self.handle_tile_click(click);
        if self.selection_keys(ctx) {
            self.go_home();
        }
    }

    /// All tiles of the view, not virtualized (used inside another scroll area).
    pub(super) fn grid_all(&mut self, ui: &mut egui::Ui) -> Option<TileClick> {
        let (cols, size) = grid_metrics(ui.available_width());
        let mut click = None;
        ui.spacing_mut().item_spacing = vec2(GRID_GAP, GRID_GAP);
        for row in 0..self.view.len().div_ceil(cols) {
            ui.horizontal(|ui| {
                for c in 0..cols {
                    let pos = row * cols + c;
                    if pos >= self.view.len() {
                        break;
                    }
                    if let Some(k) = self.tile(ui, pos, size) {
                        click = Some(k);
                    }
                }
            });
        }
        click
    }
    pub(super) fn ui_grid(&mut self, ui: &mut egui::Ui) -> Option<TileClick> {
        let (cols, size) = grid_metrics(ui.available_width());
        let rows = self.view.len().div_ceil(cols);
        let mut click = None;
        ui.spacing_mut().item_spacing = vec2(GRID_GAP, GRID_GAP);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, size, rows, |ui, range| {
            for row in range {
                ui.horizontal(|ui| {
                    for c in 0..cols {
                        let pos = row * cols + c;
                        if pos >= self.view.len() {
                            break;
                        }
                        if let Some(k) = self.tile(ui, pos, size) {
                            click = Some(k);
                        }
                    }
                });
            }
        });
        click
    }

    pub(super) fn tile(&mut self, ui: &mut egui::Ui, pos: usize, size: f32) -> Option<TileClick> {
        let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::click());
        if !ui.is_rect_visible(rect) {
            return None;
        }
        let (id, name, kind, thumb, strip) = {
            let it = &self.items[self.view[pos]];
            (it.id.clone(), it.name.clone(), it.kind, it.thumb.clone(), it.media.as_ref().and_then(|m| m.strip.clone()))
        };
        let selected = self.selected.contains(&id);
        let ctx = ui.ctx().clone();
        let hover = ctx.animate_bool_with_time(resp.id.with("hover"), resp.hovered(), 0.12);
        let sel = ctx.animate_bool_with_time(egui::Id::new(("selected", &id)), selected, 0.12);
        let r = 6.0;
        let painter = ui.painter_at(rect);
        if sel > 0.0 {
            painter.rect_filled(rect, r, SURFACE2);
        }
        // Selected media steps back from the edge.
        let pic = rect.shrink(8.0 * sel);
        painter.rect_filled(pic, r, SURFACE2);
        let drawn = thumb.is_some_and(|t| self.draw_thumb(&painter, pic, r, &t));
        if !drawn {
            let glyph = if kind == Kind::Video { icon::PLAY } else { icon::IMAGE };
            painter.text(pic.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(28.0), SURFACE3);
        }
        // Videos: the pointer scrubs through the filmstrip.
        if let (Some(s), true) = (strip.as_deref(), resp.hovered() && sel == 0.0) {
            let x = ui.input(|i| i.pointer.hover_pos()).map_or(0.0, |p| ((p.x - pic.left()) / pic.width()).clamp(0.0, 0.999));
            self.draw_strip_frame(&painter, pic, r, s, (x * crate::thumbs::STRIP_FRAMES as f32) as usize);
        }
        if hover > 0.0 {
            // Name over a soft shade.
            let mut shade = egui::Mesh::default();
            let (top, bottom) = (pic.bottom() - 52.0, pic.bottom());
            for (y, a) in [(top, 0.0), (bottom, 190.0)] {
                for x in [pic.left(), pic.right()] {
                    shade.colored_vertex(pos2(x, y), Color32::from_black_alpha((a * hover) as u8));
                }
            }
            shade.add_triangle(0, 1, 2);
            shade.add_triangle(1, 2, 3);
            painter.add(shade);
            let room = pic.width() - if kind == Kind::Video { 36.0 } else { 16.0 };
            let g = one_line(&painter, &name, 12.0, Color32::WHITE.gamma_multiply(hover), room);
            painter.galley(pic.left_bottom() + vec2(8.0, -8.0 - g.size().y), g, Color32::WHITE);
        }
        if kind == Kind::Video && drawn {
            let c = pic.right_bottom() - vec2(16.0, 16.0);
            painter.circle_filled(c, 10.0, Color32::from_black_alpha(130));
            painter.text(c + vec2(1.0, 0.0), Align2::CENTER_CENTER, icon::PLAY, FontId::proportional(9.0), Color32::WHITE);
        }
        // Selection circle: filled when selected, outline under the pointer.
        let c = rect.left_top() + vec2(16.0, 16.0);
        if hover > 0.0 && !selected {
            painter.circle_filled(c, 9.0, Color32::from_black_alpha((90.0 * hover) as u8));
            painter.circle_stroke(c, 9.0, Stroke::new(1.5_f32, Color32::from_white_alpha((200.0 * hover) as u8)));
        }
        if sel > 0.0 {
            painter.circle_filled(c, 9.0 * sel, ACCENT);
            painter.text(c, Align2::CENTER_CENTER, icon::CHECK, FontId::proportional(12.0), Color32::WHITE.gamma_multiply(sel));
        }
        self.item_context_menu(&resp, pos);
        resp.clicked().then(|| click_kind(ui, pos, c))
    }

    /// Right-click on a photo or video (tile or row).
    fn item_context_menu(&mut self, resp: &egui::Response, pos: usize) {
        resp.context_menu(|ui| {
            if ui.button("Details").clicked() {
                let it = self.items[self.view[pos]].clone();
                self.open_media_details(&it);
                ui.close_menu();
            }
        });
    }

    // ------------------------------------------------------------ list view

    /// The media as rows (virtualized, for the album page).
    pub(super) fn ui_list(&mut self, ui: &mut egui::Ui) -> Option<TileClick> {
        let mut click = None;
        ui.spacing_mut().item_spacing = vec2(0.0, ROW_GAP);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, MEDIA_ROW_H, self.view.len(), |ui, range| {
            let (w, cols) = (ui.available_width(), list_columns(ui.available_width()));
            for pos in range {
                if let Some(k) = self.media_row(ui, pos, w, cols) {
                    click = Some(k);
                }
            }
        });
        click
    }

    /// All rows of the view, not virtualized (used inside another scroll area).
    pub(super) fn list_all(&mut self, ui: &mut egui::Ui) -> Option<TileClick> {
        let (w, cols) = (ui.available_width(), list_columns(ui.available_width()));
        let mut click = None;
        ui.spacing_mut().item_spacing = vec2(0.0, ROW_GAP);
        for pos in 0..self.view.len() {
            if let Some(k) = self.media_row(ui, pos, w, cols) {
                click = Some(k);
            }
        }
        click
    }

    /// One media row: select circle, picture, name over what it is, then size and date. Clicks mean the same as on a tile.
    fn media_row(&mut self, ui: &mut egui::Ui, pos: usize, width: f32, cols: (bool, bool)) -> Option<TileClick> {
        let (rect, resp) = ui.allocate_exact_size(vec2(width, MEDIA_ROW_H), Sense::click());
        if !ui.is_rect_visible(rect) {
            return None;
        }
        let (id, name, kind, thumb, size, date, detail) = {
            let it = &self.items[self.view[pos]];
            (it.id.clone(), it.name.clone(), it.kind, it.thumb.clone(), it.size, item_date(it, self.sort_by), media_detail(it))
        };
        let selected = self.selected.contains(&id);
        let ctx = ui.ctx().clone();
        let hover = ctx.animate_bool_with_time(resp.id.with("hover"), resp.hovered(), 0.12);
        let sel = ctx.animate_bool_with_time(egui::Id::new(("selected", &id)), selected, 0.12);
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 8.0, Color32::from_white_alpha((10.0 * hover) as u8));
        if sel > 0.0 {
            painter.rect_filled(rect, 8.0, SURFACE2.gamma_multiply(sel));
        }

        // Select circle: outlined under the pointer (and on every row while selecting), filled when selected.
        let c = pos2(rect.left() + 22.0, rect.center().y);
        let outline = if self.selected.is_empty() { hover } else { 1.0 };
        if outline > 0.0 && !selected {
            painter.circle_stroke(c, 9.0, Stroke::new(1.5_f32, Color32::from_white_alpha((120.0 * outline) as u8)));
        }
        if sel > 0.0 {
            painter.circle_filled(c, 9.0 * sel, ACCENT);
            painter.text(c, Align2::CENTER_CENTER, icon::CHECK, FontId::proportional(12.0), Color32::WHITE.gamma_multiply(sel));
        }

        let pic = Rect::from_min_size(pos2(rect.left() + 44.0, rect.top() + 6.0), vec2(66.0, MEDIA_ROW_H - 12.0));
        painter.rect_filled(pic, 5.0, SURFACE2);
        let drawn = thumb.is_some_and(|t| self.draw_thumb(&painter, pic, 5.0, &t));
        if !drawn {
            let glyph = if kind == Kind::Video { icon::PLAY } else { icon::IMAGE };
            painter.text(pic.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(18.0), SURFACE3);
        } else if kind == Kind::Video {
            let b = pic.right_bottom() - vec2(11.0, 11.0);
            painter.circle_filled(b, 7.0, Color32::from_black_alpha(140));
            painter.text(b + vec2(0.5, 0.0), Align2::CENTER_CENTER, icon::PLAY, FontId::proportional(7.0), Color32::WHITE);
        }

        let text_x = pic.right() + 12.0;
        let room = (rect.right() - columns_width(cols) - 8.0 - text_x).max(40.0);
        let top = rect.center().y - 18.0;
        painter.galley(pos2(text_x, top), one_line(&painter, &name, 14.0, TEXT, room), TEXT);
        painter.galley(pos2(text_x, top + 20.0), one_line(&painter, &detail, 12.5, MUTED, room), MUTED);
        paint_columns(&painter, rect, cols, &fmt_size(size), &fmt_date(date));

        let resp = if resp.hovered() { resp.on_hover_text(name) } else { resp };
        self.item_context_menu(&resp, pos);
        resp.clicked().then(|| click_kind(ui, pos, c))
    }
}

/// What a click on tile or row `pos` means: Shift extends the range, Ctrl or the select circle toggles one, else it opens.
fn click_kind(ui: &egui::Ui, pos: usize, circle: egui::Pos2) -> TileClick {
    let m = ui.input(|i| i.modifiers);
    let on_circle = ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| p.distance(circle) <= 12.0);
    if m.shift {
        TileClick::Range(pos)
    } else if m.command || on_circle {
        TileClick::Toggle(pos)
    } else {
        TileClick::Plain(pos)
    }
}
