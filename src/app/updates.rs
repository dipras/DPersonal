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
}

/// The window: what changed, and Update / Later / Skip (or the progress).
fn update_window(ctx: &egui::Context, state: &State, release: &Release) -> Act {
    let mut act = Act::default();
    modal(ctx, "update", 440.0, |ui| {
        modal_title(ui, &format!("DPersonal {} is available", release.version));
        ui.label(RichText::new(format!("You have {}.", update::CURRENT)).color(MUTED));
        ui.add_space(6.0);
        let notes = update::plain_notes(&release.notes);
        egui::Frame::default().fill(SURFACE2).corner_radius(8.0).inner_margin(Margin::same(10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical().max_height((ctx.screen_rect().height() - 300.0).clamp(120.0, 320.0)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                if notes.is_empty() {
                    ui.label(RichText::new("No release notes.").color(MUTED));
                } else {
                    ui.label(notes);
                }
            });
        });
        ui.add_space(8.0);
        match state {
            State::Downloading { done, total, .. } => {
                let frac = if *total > 0 { (*done as f32 / *total as f32).clamp(0.0, 1.0) } else { 0.0 };
                ui.add(egui::ProgressBar::new(frac).show_percentage());
                ui.label(RichText::new(format!("Downloading {} of {}", fmt_size(*done), fmt_size((*total).max(*done)))).color(MUTED).small());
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
        if act.page {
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
