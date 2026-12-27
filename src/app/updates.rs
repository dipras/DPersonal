//! A newer version on GitHub: a button in the top bar, a window with what changed, and the Settings rows.

use super::settings::row;
use super::*;
use crate::update::{self, Release, State};

/// What the user chose in the update window.
#[derive(Default, Debug, PartialEq)]
pub(super) struct Act {
    install: bool,
    page: bool,
    later: bool,
    skip: bool,
    /// Open the full notes in the browser (the window stays).
    notes: bool,
}

/// Body text of the notes: a step softer than the bold parts.
const NOTE: Color32 = Color32::from_rgb(178, 185, 201);

fn note_job(spans: &[update::Span], size: f32) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    use update::Span;
    let mut job = LayoutJob::default();
    let base = |color| TextFormat { font_id: FontId::proportional(size), color, line_height: Some(size * 1.55), ..Default::default() };
    for s in spans {
        match s {
            Span::Plain(t) => job.append(t, 0.0, base(NOTE)),
            Span::Bold(t) => job.append(t, 0.0, base(TEXT)),
            Span::Code(t) => job.append(t, 0.0, TextFormat { font_id: FontId::monospace(size - 1.0), background: SURFACE3, ..base(TEXT) }),
        }
    }
    job
}

/// The notes straight on the window: sections, bullets with their bold lead-in, code.
fn draw_notes(ui: &mut egui::Ui, notes: &[update::Note]) {
    use update::Note;
    let mut first = true;
    for n in notes {
        match n {
            Note::Heading(t) => {
                if !first {
                    ui.add_space(6.0);
                }
                ui.label(RichText::new(t.to_uppercase()).size(11.5).strong().color(ACCENT));
                ui.add_space(3.0);
            }
            Note::Bullet(level, spans) => {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.add_space(16.0 * *level as f32 + 2.0);
                    ui.label(RichText::new("•").size(13.5).color(MUTED));
                    ui.add(egui::Label::new(note_job(spans, 13.5)).wrap());
                });
                ui.add_space(3.0);
            }
            Note::Text(spans) => {
                ui.add(egui::Label::new(note_job(spans, 13.5)).wrap());
                ui.add_space(3.0);
            }
            Note::Gap => ui.add_space(4.0),
        }
        first = false;
    }
}

/// The window: what changed, and Update / Later / Skip (or the progress).
fn update_window(ctx: &egui::Context, state: &State, release: &Release) -> Act {
    let mut act = Act::default();
    let width = (ctx.screen_rect().width() - 48.0).clamp(320.0, 580.0);
    modal(ctx, "update", width, |ui| {
        ui.label(RichText::new("UPDATE AVAILABLE").size(11.5).strong().color(ACCENT));
        ui.label(RichText::new(format!("DPersonal {}", release.version)).size(22.0).strong());
        ui.label(RichText::new(format!("You have {}", update::CURRENT)).color(MUTED));
        ui.add_space(12.0);

        ui.horizontal(|ui| {
            ui.label(RichText::new("What's new").strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                act.notes = ui.add(link("Full notes on GitHub ↗")).clicked();
            });
        });
        ui.add_space(2.0);
        ui.separator();
        let notes = update::notes(&release.notes);
        // Only as tall as the notes, up to most of the window; it scrolls past that. (min_scrolled_height:
        // without it the window's own free height, which is small, would cut the area short.)
        let room = (ctx.screen_rect().height() - 330.0).clamp(160.0, 560.0);
        egui::ScrollArea::vertical().max_height(room).min_scrolled_height(room).auto_shrink([false, true]).show(ui, |ui| {
            egui::Frame::default().inner_margin(Margin { right: 14, top: 4, bottom: 4, left: 0 }).show(ui, |ui| {
                ui.set_width(ui.available_width());
                if notes.is_empty() {
                    ui.label(RichText::new("No release notes.").color(MUTED));
                } else {
                    draw_notes(ui, &notes);
                }
            });
        });
        ui.separator();
        ui.add_space(6.0);
        match state {
            State::Downloading { done, total, .. } => {
                let frac = if *total > 0 { (*done as f32 / *total as f32).clamp(0.0, 1.0) } else { 0.0 };
                // A thin bar; the percentage goes in the line under it (it wouldn't fit inside).
                ui.add(egui::ProgressBar::new(frac).desired_height(6.0).corner_radius(3u8));
                ui.add_space(2.0);
                ui.label(RichText::new(format!("{:.0}%  ·  Downloading {} of {}", frac * 100.0, fmt_size(*done), fmt_size((*total).max(*done)))).color(MUTED).small());
            }
            State::Installing(_) => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(14.0));
                    ui.label("Installing. DPersonal closes and opens again.");
                });
            }
            _ => {
                if let State::Failed { error, .. } = state {
                    ui.label(RichText::new(format!("Couldn't update: {error}")).color(DANGER));
                    ui.add_space(4.0);
                }
                if !update::SELF_INSTALL {
                    ui.label(RichText::new("This system updates from the release page.").color(MUTED).small());
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if update::SELF_INSTALL {
                        act.install = ui.add(primary("Update now")).clicked();
                    } else {
                        act.page = ui.add(primary("Open release page")).clicked();
                    }
                    act.later = ui.button("Later").clicked();
                    act.skip = ui.add(link("Skip this version")).clicked();
                });
            }
        }
    });
    act
}

impl App {
    /// The version the user chose to skip.
    fn skipped(&self) -> String {
        self.shared.config.lock().unwrap().skip_update.clone()
    }

    /// Once per version: say it is out. Keeps the window awake while something is going on.
    pub(super) fn poll_update(&mut self, ctx: &egui::Context) {
        match self.shared.updater.state() {
            State::Checking | State::Downloading { .. } | State::Installing(_) => ctx.request_repaint_after(Duration::from_millis(300)),
            State::Available(r) if self.update_seen.as_deref() != Some(&r.version) => {
                self.update_seen = Some(r.version.clone());
                if r.version != self.skipped() {
                    self.toast(format!("DPersonal {} is available", r.version));
                }
            }
            _ => {}
        }
    }

    /// Top bar: only when there is something to do about an update.
    pub(super) fn update_pill(&mut self, ui: &mut egui::Ui) {
        let label = match self.shared.updater.state() {
            State::Available(r) | State::Failed { release: Some(r), .. } if r.version != self.skipped() => format!("Update {}", r.version),
            State::Downloading { .. } => "Updating…".to_string(),
            State::Installing(_) => "Installing…".to_string(),
            _ => return,
        };
        let b = egui::Button::new(RichText::new(label).color(ACCENT).strong()).fill(Color32::TRANSPARENT).stroke(egui::Stroke::new(1.0_f32, ACCENT)).corner_radius(14u8);
        if ui.add(b).on_hover_text("A new version is available").clicked() {
            self.update_open = true;
        }
    }

    pub(super) fn ui_update(&mut self, ctx: &egui::Context) {
        if !self.update_open {
            return;
        }
        let state = self.shared.updater.state();
        let (release, busy) = match &state {
            State::Available(r) | State::Failed { release: Some(r), .. } => (r.clone(), false),
            State::Downloading { release, .. } => (release.clone(), true),
            State::Installing(r) => (r.clone(), true),
            _ => {
                self.update_open = false; // nothing (more) to offer
                return;
            }
        };
        let mut act = update_window(ctx, &state, &release);
        if !busy && ctx.input(|i| i.key_pressed(Key::Escape)) {
            act.later = true;
        }
        if act.install {
            update::install_now(self.shared.clone());
        }
        if act.page || act.notes {
            ctx.open_url(egui::OpenUrl::new_tab(&release.page));
        }
        if act.skip {
            self.shared.config.lock().unwrap().skip_update = release.version.clone();
            let _ = self.shared.save_config();
        }
        if act.page || act.skip || act.later {
            self.update_open = false;
        }
    }
}

/// Settings: the switch and the state, with a way to check now. True if the switch changed.
pub(super) fn update_rows(shared: &Arc<Shared>, update_open: &mut bool, ui: &mut egui::Ui, check: &mut bool) -> bool {
    let state = shared.updater.state();
    let changed = switch(ui, check, "Check for updates").on_hover_text("Asks GitHub for the latest release now and then. Nothing about you is sent.").changed();
    let (mut check_now, mut open) = (false, false);
    row(ui, &format!("Version {}", update::CURRENT), |ui| match &state {
        State::Checking => {
            ui.add(egui::Spinner::new().size(14.0));
            ui.label(RichText::new("Checking…").color(MUTED));
        }
        State::Available(r) | State::Failed { release: Some(r), .. } => {
            open = ui.add(link(&format!("{} is available", r.version))).clicked();
        }
        State::Downloading { .. } | State::Installing(_) => {
            open = ui.add(link("Updating…")).clicked();
        }
        State::Failed { release: None, .. } | State::UpToDate | State::Idle => {
            check_now = ui.add(link("Check now")).clicked();
            if matches!(state, State::UpToDate) {
                ui.label(RichText::new("Up to date").color(MUTED));
            }
        }
    });
    if let State::Failed { release: None, error } = &state {
        ui.label(RichText::new(format!("Couldn't check: {error}")).color(DANGER).small());
    }
    if check_now {
        update::check_now(shared.clone(), true);
    }
    *update_open |= open;
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release() -> Arc<Release> {
        Arc::new(Release {
            version: "1.6.0".into(),
            notes: "## 1.6.0\n\n### Added\n- **Something** new\n- Another thing\n".repeat(30),
            page: update::PAGE.into(),
            asset: None,
        })
    }

    /// Run the window for one frame the way eframe would (no GPU): it must not panic and must paint something.
    fn frame(state: &State) -> usize {
        let ctx = egui::Context::default();
        let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 640.0))), ..Default::default() };
        let mut act = Act::default();
        // A window is invisible on its first frame (it measures itself), so run two.
        let mut shapes = 0;
        for _ in 0..2 {
            let out = ctx.run(raw.clone(), |ctx| act = update_window(ctx, state, &release()));
            shapes = out.shapes.len();
        }
        assert_eq!(act, Act::default(), "nothing is chosen without a click");
        shapes
    }

    /// Size of the window for these notes on a screen of this size.
    fn window_size(notes: &str, screen: egui::Vec2) -> egui::Vec2 {
        let ctx = egui::Context::default();
        let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen)), ..Default::default() };
        let rel = Release { notes: notes.into(), ..(*release()).clone() };
        for _ in 0..8 {
            ctx.run(raw.clone(), |ctx| {
                update_window(ctx, &State::Available(Arc::new(rel.clone())), &rel);
            });
        }
        ctx.memory(|m| m.area_rect(egui::Id::new("update"))).expect("window").size()
    }

    #[test]
    fn update_window_is_wide_and_only_as_tall_as_its_notes() {
        let long = "## 1.7.0\n\n### Added\n- **Something.** A long line that has to wrap around because it says a lot about what changed in this version\n".repeat(40);
        let (short_w, short_h) = {
            let s = window_size("## 1.7.0\n\n### Added\n- **One** thing\n", vec2(1000.0, 800.0));
            (s.x, s.y)
        };
        let tall = window_size(&long, vec2(1000.0, 800.0));
        assert!(short_w >= 580.0, "wide enough for the notes: {short_w}");
        assert!(short_h < 400.0, "short notes don't leave an empty box: {short_h}");
        assert!(tall.y > 600.0 && tall.y < 800.0, "long notes use most of the window and scroll: {}", tall.y);
        assert!(window_size(&long, vec2(1000.0, 500.0)).y < 500.0, "never taller than the window");
        assert!(window_size(&long, vec2(400.0, 700.0)).x < 400.0, "never wider than the window");
    }

    #[test]
    fn update_window_draws_in_every_state() {
        let r = release();
        let states = [
            State::Available(r.clone()),
            State::Failed { release: Some(r.clone()), error: "can't reach GitHub".into() },
            State::Downloading { release: r.clone(), done: 12 << 20, total: 40 << 20 },
            State::Downloading { release: r.clone(), done: 0, total: 0 },
            State::Installing(r),
        ];
        for s in &states {
            assert!(frame(s) > 5);
        }
    }
}
