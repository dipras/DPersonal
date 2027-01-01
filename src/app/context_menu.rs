//! The menu of a right click on the photo or video being viewed.
//!
//! Its own popup rather than egui's `context_menu`: on Windows the click reaches mpv's window, not egui, and
//! the video has to be given a hole of the menu's size.

use super::*;

const SPEEDS: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

pub(super) struct ContextMenu {
    at: egui::Pos2,
    /// The frame it opened in: the click that opened it must not close it.
    frame: u64,
}

impl App {
    pub(super) fn open_context_menu(&mut self, at: egui::Pos2) {
        self.menu = Some(ContextMenu { at, frame: self.frame_no });
    }

    /// Draw it if it is open. Gives what was picked and the rect it covers.
    pub(super) fn ui_context_menu(&mut self, ctx: &egui::Context) -> (Option<Action>, Option<Rect>) {
        let (Some(menu), Some(v)) = (&self.menu, &self.viewer) else { return (None, None) };
        let (at, opened) = (menu.at, menu.frame);
        let poster = v.poster;
        let video = v.item.kind == Kind::Video && !poster && matches!(v.content, Content::Mpv);
        let in_album = Self::album_of(&self.album_ids, &v.item).is_some();
        let armed = v.delete_armed.is_some_and(|t| t.elapsed() < Duration::from_secs(3));
        let (paused, fullscreen) = (self.video.paused, self.fullscreen);
        let player = self.player.as_ref().filter(|_| video);
        let mut action = None;
        let mut close = false;
        let mut play = false;

        let area = egui::Area::new(egui::Id::new("viewer_menu")).order(egui::Order::Foreground).fixed_pos(at).constrain(true).fade_in(false);
        let shown = area.show(ctx, |ui| {
            Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(250.0);
                ui.spacing_mut().button_padding.y = 4.0;
                let mut row = |ui: &mut egui::Ui, label: &str, key: &str| {
                    let button = egui::Button::new(label).shortcut_text(RichText::new(key).color(MUTED).small()).frame(false).min_size(vec2(ui.available_width(), 0.0));
                    ui.add(button).clicked()
                };
                let mut pick = None;
                if let Some(p) = player {
                    if row(ui, if paused { "Play" } else { "Pause" }, "Space") {
                        p.toggle_pause();
                        close = true;
                    }
                }
                if poster && row(ui, "Play", "Space") {
                    play = true;
                    close = true;
                }
                if row(ui, "Previous", "PgUp") {
                    pick = Some(Action::Step(-1));
                }
                if row(ui, "Next", "PgDn") {
                    pick = Some(Action::Step(1));
                }
                if row(ui, if fullscreen { "Exit fullscreen" } else { "Fullscreen" }, "F") {
                    pick = Some(Action::ToggleFullscreen);
                }
                if let Some(p) = player {
                    ui.separator();
                    let speed = p.speed();
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        ui.label(RichText::new("Speed").color(MUTED));
                        for s in SPEEDS {
                            if ui.selectable_label((speed - s).abs() < 0.01, format!("{s}×")).clicked() {
                                p.set_speed(s);
                            }
                        }
                    });
                    let mut repeat = p.repeats();
                    if ui.checkbox(&mut repeat, "Repeat this video").changed() {
                        p.set_repeat(repeat);
                    }
                    ui.collapsing("Subtitles", |ui| {
                        let tracks = p.sub_tracks();
                        if ui.selectable_label(!tracks.iter().any(|t| t.selected), "Off").clicked() {
                            p.select_sub(None);
                            close = true;
                        }
                        for t in &tracks {
                            if ui.selectable_label(t.selected, truncate(&t.label, 32)).clicked() {
                                p.select_sub(Some(t.id));
                                close = true;
                            }
                        }
                        if row(ui, "Add subtitle file…", "") {
                            pick = Some(Action::AddSub);
                        }
                    });
                }
                ui.separator();
                if row(ui, "Save as…", "Ctrl+S") {
                    pick = Some(Action::SaveAs);
                }
                if row(ui, "Move to…", "") {
                    pick = Some(Action::Move);
                }
                if in_album && row(ui, "Set as album cover", "") {
                    pick = Some(Action::SetCover);
                }
                if row(ui, "Details", "") {
                    pick = Some(Action::Details);
                }
                ui.separator();
                // Twice to delete, as with the button: the menu stays for the second one.
                if row(ui, if armed { "Confirm delete" } else { "Delete" }, "Del") {
                    action = Some(Action::Delete);
                    close = armed;
                }
                if pick.is_some() {
                    action = pick;
                    close = true;
                }
            });
        });

        let rect = shown.response.rect;
        if play {
            self.play_poster();
        }
        if close || (opened != self.frame_no && shown.response.clicked_elsewhere()) {
            self.menu = None;
        }
        (action, Some(rect))
    }
}
