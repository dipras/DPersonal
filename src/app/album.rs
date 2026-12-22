//! Album contents: grid and tiles.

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
        egui::TopBottomPanel::top("album_bar").frame(bar_frame()).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if icon_button(ui, icon::BACK, "Back (Esc)").clicked() {
                    back = true;
                }
                if ui.add(link(if self.in_private { "Private" } else { "Library" })).clicked() {
                    back = true;
                }
                ui.label(RichText::new("/").color(MUTED));
                ui.label(RichText::new(&title).size(19.0).strong());
                if let Some(a) = &album {
                    ui.menu_button(RichText::new(icon::MORE).size(16.0), |ui| {
                        ui.set_min_width(150.0);
                        if ui.button("Export album…").on_hover_text("Save copies as normal files").clicked() {
                            export = true;
                            ui.close_menu();
                        }
                        if self.shared.private().is_none() {
                            return;
                        }
                        if ui.button(format!("Move album to {}", self.other_name())).clicked() {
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
                let opts = [(Filter::All, format!("All {}", p + v)), (Filter::Image, format!("Photos {p}")), (Filter::Video, format!("Videos {v}"))];
                if let Some(f) = segmented(ui, self.filter, &opts) {
                    self.filter = f;
                    self.recompute_view();
                }
                ui.add_space(8.0);
                if search_box(ui, &mut self.query, "Search files", 200.0).changed() {
                    self.recompute_view();
                }
                ui.add_space(6.0);
                self.ui_sort(ui);

                if let Some(a) = &album {
                    ui.add_space(8.0);
                    ui.separator();
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let mut tags = a.tags.clone();
                    let mut changed = false;
                    for t in a.tags.iter() {
                        if chip(ui, &format!("#{t}  {}", icon::CLOSE), false).on_hover_text("Remove tag").clicked() {
                            tags.retain(|x| x != t);
                            changed = true;
                        }
                    }
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut self.tag_input)
                            .hint_text("+ Add tag")
                            .desired_width(110.0)
                            .margin(Margin::symmetric(8, 5)),
                    );
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        if let Some(t) = normalize_tag(&self.tag_input) {
                            if !tags.contains(&t) {
                                tags.push(t);
                                changed = true;
                            }
                        }
                        self.tag_input.clear();
                        r.request_focus();
                    }
                    if let Some(prefix) = normalize_tag(&self.tag_input) {
                        let suggestions: Vec<String> = search_tags(self.all_tags.iter().filter(|t| !tags.contains(t)), &prefix).into_iter().take(5).cloned().collect();
                        for s in suggestions {
                            if chip(ui, &format!("#{s}"), false).clicked() {
                                tags.push(s);
                                changed = true;
                                self.tag_input.clear();
                            }
                        }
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
            self.transfer(ctx, Moving { ids, target: MoveTarget::New(a.name.clone()), album: Some(a.id.clone()) });
        }
        if let (true, Some(a)) = (export, &album) {
            self.export_album(a);
        }
        if let (Some(tags), Some(a)) = (tags_changed, &album) {
            let id = a.id.clone();
            self.op(|s| s.set_album_tags(&id, tags));
        }

        if let Some(a) = self.ui_selection_bar(ctx, current.as_deref(), current.is_none()) {
            self.apply_selection(ctx, a);
        }
        self.ui_progress(ctx);

        let mut click: Option<TileClick> = None;
        egui::CentralPanel::default().frame(body_frame()).show(ctx, |ui| {
            if self.view.is_empty() {
                if self.counts.0 + self.counts.1 == 0 {
                    self.empty_state(ui, "This album is empty", "Add files, or drop them here.");
                } else {
                    ui.centered_and_justified(|ui| ui.label(RichText::new("Nothing matches.").color(MUTED)));
                }
                return;
            }
            click = self.ui_grid(ui);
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
        let (id, name, kind, thumb) = {
            let it = &self.items[self.view[pos]];
            (it.id.clone(), it.name.clone(), it.kind, it.thumb.clone())
        };
        let r = 8.0;
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, r, SURFACE2);
        let drawn = thumb.is_some_and(|t| self.draw_thumb(&painter, rect, r, &t));
        if !drawn {
            let glyph = if kind == Kind::Video { icon::PLAY } else { icon::IMAGE };
            painter.text(rect.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(28.0), SURFACE3);
        }
        if kind == Kind::Video && drawn {
            let c = rect.center();
            painter.circle_filled(c, 18.0, Color32::from_black_alpha(140));
            painter.text(c + vec2(2.0, 0.0), Align2::CENTER_CENTER, icon::PLAY, FontId::proportional(15.0), Color32::WHITE);
        }
        let selected = self.selected.contains(&id);
        if resp.hovered() && !selected {
            painter.rect_filled(rect, r, Color32::from_white_alpha(12));
        }
        if resp.hovered() {
            let band = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 26.0), rect.right_bottom());
            painter.rect_filled(band, egui::CornerRadius { nw: 0, ne: 0, sw: r as u8, se: r as u8 }, Color32::from_black_alpha(170));
            painter.text(
                band.left_center() + vec2(8.0, 0.0),
                Align2::LEFT_CENTER,
                truncate(&name, (size / 7.0) as usize),
                FontId::proportional(12.0),
                Color32::WHITE,
            );
        }
        // Selection circle: filled when selected, outline on hover while selecting.
        let c = rect.left_top() + vec2(16.0, 16.0);
        if selected {
            painter.rect_stroke(rect, r, Stroke::new(3.0_f32, ACCENT), egui::StrokeKind::Inside);
            painter.circle_filled(c, 10.0, ACCENT);
            painter.text(c, Align2::CENTER_CENTER, icon::CHECK, FontId::proportional(13.0), Color32::WHITE);
        } else if resp.hovered() || !self.selected.is_empty() {
            painter.circle_filled(c, 10.0, Color32::from_black_alpha(90));
            painter.circle_stroke(c, 10.0, Stroke::new(1.5_f32, Color32::from_white_alpha(200)));
        }
        if !resp.clicked() {
            return None;
        }
        let m = ui.input(|i| i.modifiers);
        let on_circle = ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| p.distance(c) <= 12.0);
        Some(if m.shift {
            TileClick::Range(pos)
        } else if m.command || on_circle {
            TileClick::Toggle(pos)
        } else {
            TileClick::Plain(pos)
        })
    }
}
