//! Import: pickers and drag & drop.

use super::*;

impl App {
    // ------------------------------------------------------------ import

    /// Where loose files go: the open album, or Unsorted.
    pub(super) fn import_target(&self) -> Option<String> {
        match &self.place {
            Place::Album(id) => id.clone(),
            Place::Albums | Place::Games => None,
        }
    }

    pub(super) fn start_import(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() || self.shared.session().is_none() {
            return;
        }
        if self.shared.importing.swap(true, Ordering::SeqCst) {
            return self.toast("Import already running.");
        }
        *self.shared.progress.lock().unwrap() = Some(importer::Progress::default());
        let (st, target) = (self.shared.clone(), self.import_target());
        std::thread::spawn(move || importer::run(st, paths, target));
    }

    pub(super) fn pick_files(&mut self) {
        let all: Vec<&str> = crate::media::EXTENSIONS.iter().chain(crate::archive::EXTENSIONS).chain(crate::subs::EXTENSIONS).copied().collect();
        let picker = rfd::FileDialog::new()
            .add_filter("Media, subtitles and archives", &all)
            .add_filter("Media", crate::media::EXTENSIONS)
            .add_filter("Subtitles", crate::subs::EXTENSIONS)
            .add_filter("ZIP / RAR", crate::archive::EXTENSIONS);
        if let Some(files) = picker.pick_files() {
            self.start_import(files);
        }
    }

    pub(super) fn pick_folder(&mut self) {
        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
            self.start_import(vec![dir]);
        }
    }

    /// Files/folders dropped from the file manager.
    pub(super) fn handle_drop(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        let games = self.place == Place::Games;
        // On a playing video: subtitles for it.
        let subs: Vec<PathBuf> = dropped.iter().filter(|p| crate::subs::is_sub(p)).cloned().collect();
        if !subs.is_empty() && self.viewer.as_ref().is_some_and(|v| matches!(v.content, Content::Mpv)) {
            self.add_subs(&subs);
        }
        if !dropped.is_empty() && self.viewer.is_none() {
            if games {
                match dropped.into_iter().find(|p| p.is_dir() || crate::archive::format(p).is_some()) {
                    Some(p) => self.start_game_scan(p),
                    None => self.toast("Drop a game folder, ZIP or RAR."),
                }
            } else {
                self.start_import(dropped);
            }
        }
        if self.viewer.is_none() && ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let (title, hint) = if games {
                ("Drop to add a game".to_string(), "A game folder, ZIP or RAR".to_string())
            } else {
                ("Drop to import".to_string(), String::new())
            };
            let target = match &self.place {
                Place::Album(Some(_)) => self.current_album().map(|a| a.name.clone()).unwrap_or_default(),
                _ => "Unsorted".into(),
            };
            let screen = ctx.screen_rect();
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("drop")));
            painter.rect_filled(screen, 0.0, Color32::from_black_alpha(190));
            painter.rect_stroke(screen.shrink(18.0), 14.0, Stroke::new(2.0_f32, ACCENT), egui::StrokeKind::Inside);
            painter.text(screen.center() - vec2(0.0, 16.0), Align2::CENTER_CENTER, title, FontId::proportional(26.0), Color32::WHITE);
            let hint = if games { hint } else { format!("Files → {target}   ·   Folders, ZIP, RAR → albums") };
            painter.text(screen.center() + vec2(0.0, 18.0), Align2::CENTER_CENTER, hint, FontId::proportional(14.0), MUTED);
        }
    }
}
