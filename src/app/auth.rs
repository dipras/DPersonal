//! Library setup, public login, and the hidden private unlock.

use super::*;

impl App {
    // ------------------------------------------------------------ setup & login

    pub(super) fn ui_setup(&mut self, ctx: &egui::Context) {
        if let Some(res) = Self::poll_task(&mut self.task) {
            match res {
                Ok(()) => {
                    self.shared.desktop_authed.store(true, Ordering::SeqCst);
                    return self.enter_gallery();
                }
                Err(e) => self.set_msg(e, false),
            }
        }
        let busy = self.task.is_some();
        let old = crate::library::old_vault(&self.shared);
        let mut create = false;
        let mut open_existing = false;
        auth_card(ctx, "Create a library", |ui| {
            field_label(ui, "Location");
            ui.horizontal(|ui| {
                let w = ui.available_width() - 84.0;
                ui.add(egui::TextEdit::singleline(&mut self.path).desired_width(w).margin(Margin::symmetric(8, 6)));
                if ui.button("Browse").clicked() {
                    if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                        let empty = std::fs::read_dir(&dir).map(|mut r| r.next().is_none()).unwrap_or(true);
                        let has_lib = Vault::library(dir.clone()).exists();
                        let target = if empty || has_lib { dir } else { dir.join("DPersonal Library") };
                        self.path = target.display().to_string();
                    }
                }
            });
            field_label(ui, "Password");
            password_field(ui, &mut self.pw1);
            field_label(ui, "Confirm password");
            let r = password_field(ui, &mut self.pw2);
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                create = true;
            }
            ui.label(RichText::new("Shared with friends. Media here isn't encrypted.").color(MUTED).small());
            if let Some(o) = &old {
                ui.checkbox(&mut self.move_old, "Move my existing vault into it")
                    .on_hover_text(o.display().to_string());
            }
            ui.add_space(6.0);
            if ui.add_enabled(!busy, primary_wide("Create library")).clicked() {
                create = true;
            }
            ui.vertical_centered(|ui| {
                if ui.add_enabled(!busy, link("Open an existing library")).clicked() {
                    open_existing = true;
                }
            });
            status_line(ui, busy, &self.msg, self.msg_ok);
        });

        let root = PathBuf::from(self.path.trim());
        if open_existing && !busy {
            if Vault::library(root.clone()).exists() {
                self.shared.config.lock().unwrap().library_path = root;
                let _ = self.shared.save_config();
                let _ = self.shared.open_public();
                self.screen = Screen::Login;
                self.set_msg("", false);
            } else {
                self.set_msg("No library in that folder.", false);
            }
            return;
        }
        if !create || busy {
            return;
        }
        if self.pw1 != self.pw2 {
            return self.set_msg("Passwords don't match.", false);
        }
        if self.pw1.chars().count() < 6 {
            return self.set_msg("Min. 6 characters.", false);
        }
        if !root.is_absolute() {
            return self.set_msg("Use a full path.", false);
        }
        let mut pw = std::mem::take(&mut self.pw1);
        self.pw2.zeroize();
        let move_old = self.move_old && old.is_some();
        let st = self.shared.clone();
        let (tx, rx) = mpsc::channel();
        self.task = Some(rx);
        self.set_msg(if move_old { "Moving the vault…" } else { "" }, true);
        std::thread::spawn(move || {
            let res = crate::library::setup(&st, &root, &pw, move_old);
            pw.zeroize();
            let _ = tx.send(res.map_err(|e| format!("{e:#}")));
            st.notify();
        });
    }

    pub(super) fn ui_login(&mut self, ctx: &egui::Context) {
        if let Some(res) = Self::poll_task(&mut self.task) {
            match res {
                Ok(()) => {
                    self.shared.desktop_authed.store(true, Ordering::SeqCst);
                    return self.enter_gallery();
                }
                Err(e) => self.set_msg(e, false),
            }
        }
        let busy = self.task.is_some();
        let mut submit = false;
        let mut switch = false;
        let path = self.shared.library().root.display().to_string();
        auth_card(ctx, "DPersonal", |ui| {
            ui.label(RichText::new(&path).color(MUTED).small());
            ui.add_space(2.0);
            let r = password_field(ui, &mut self.pw1);
            if !busy && !r.has_focus() && self.pw1.is_empty() {
                r.request_focus();
            }
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                submit = true;
            }
            ui.add_space(6.0);
            if ui.add_enabled(!busy, primary_wide("Log in")).clicked() {
                submit = true;
            }
            ui.vertical_centered(|ui| {
                if ui.add_enabled(!busy, link("Use another library")).clicked() {
                    switch = true;
                }
            });
            status_line(ui, busy, &self.msg, self.msg_ok);
        });

        if switch {
            self.screen = Screen::Setup;
            self.path = path;
            self.set_msg("", false);
            return;
        }
        if submit && !busy && !self.pw1.is_empty() {
            let mut pw = std::mem::take(&mut self.pw1);
            let st = self.shared.clone();
            let (tx, rx) = mpsc::channel();
            self.task = Some(rx);
            self.set_msg("", true);
            std::thread::spawn(move || {
                let res = st.library().verify(&pw).and_then(|_| {
                    if st.public().is_none() {
                        st.open_public()?;
                    }
                    Ok(())
                });
                pw.zeroize();
                let _ = tx.send(res.map_err(|e| format!("{e:#}")));
                st.notify();
            });
        }
    }

    // ------------------------------------------------------------ hidden private unlock

    /// Five clicks on the title within 3 s.
    pub(super) fn title_clicked(&mut self) {
        let now = Instant::now();
        self.title_clicks.retain(|t| now.duration_since(*t) < Duration::from_secs(3));
        self.title_clicks.push(now);
        if self.title_clicks.len() >= 5 {
            self.title_clicks.clear();
            if self.shared.private().is_some() {
                self.switch_space(true);
            } else {
                self.private_prompt = Some(PrivatePrompt { create: !self.shared.vault().exists(), ..Default::default() });
            }
        }
    }

    pub(super) fn ui_private_prompt(&mut self, ctx: &egui::Context) {
        let Some(p) = &mut self.private_prompt else { return };
        if let Some(res) = Self::poll_task(&mut p.task) {
            match res {
                Ok(()) => {
                    self.private_prompt = None;
                    return self.switch_space(true);
                }
                Err(e) => p.msg = e,
            }
        }
        let busy = p.task.is_some();
        let (mut submit, mut close) = (false, false);
        modal(ctx, "private_prompt", 320.0, |ui| {
            ui.label(RichText::new("Code").size(16.0).strong());
            ui.add_space(4.0);
            let r = password_field(ui, &mut p.pw1);
            if !busy && p.pw1.is_empty() && !p.create {
                r.request_focus();
            }
            let mut enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if p.create {
                ui.label(RichText::new("Confirm").color(MUTED).small());
                let r2 = password_field(ui, &mut p.pw2);
                enter = r2.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            }
            submit = enter;
            if !p.msg.is_empty() {
                ui.label(RichText::new(&p.msg).color(DANGER).small());
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    close = true;
                }
                if ui.add_enabled(!busy, primary("OK")).clicked() {
                    submit = true;
                }
                if busy {
                    ui.spinner();
                }
            });
        });
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            close = true;
        }
        if close {
            if let Some(mut p) = self.private_prompt.take() {
                p.pw1.zeroize();
                p.pw2.zeroize();
            }
            return;
        }
        if !submit || busy || p.pw1.is_empty() {
            return;
        }
        if p.create {
            if p.pw1 != p.pw2 {
                p.msg = "Doesn't match.".into();
                return;
            }
            if p.pw1.chars().count() < 8 {
                p.msg = "Min. 8 characters.".into();
                return;
            }
        }
        let mut pw = std::mem::take(&mut p.pw1);
        p.pw2.zeroize();
        p.msg.clear();
        let create = p.create;
        let st = self.shared.clone();
        let (tx, rx) = mpsc::channel();
        p.task = Some(rx);
        std::thread::spawn(move || {
            let vault = st.vault();
            let res = if create {
                vault.create(&pw).map(|(master, index)| {
                    crate::library::hide(&vault.root);
                    st.set_session(Session { vault, master, index: Mutex::new(index) });
                })
            } else {
                match st.private() {
                    // Already unlocked (from the phone): just check.
                    Some(_) => vault.verify(&pw).map(|_| st.touch()),
                    None => vault.unlock(&pw).map(|(master, index)| {
                        st.set_session(Session { vault, master, index: Mutex::new(index) });
                    }),
                }
            };
            pw.zeroize();
            // Same message as any wrong code.
            let _ = tx.send(res.map_err(|_| "Wrong code.".to_string()));
            st.notify();
        });
    }

    /// Show the private vault (true) or the public library.
    pub(super) fn switch_space(&mut self, private: bool) {
        let private = private && self.shared.private().is_some();
        if let Some(v) = self.viewer.take() {
            drop(v);
            if let Some(p) = &mut self.player {
                p.stop();
                p.set_rect(None);
            }
        }
        self.shared.desktop_private.store(private, Ordering::SeqCst);
        self.in_private = private;
        self.selected.clear();
        self.tag_inc.clear();
        self.tag_exc.clear();
        self.dialog = None;
        self.game_dialog = None;
        if !private {
            self.settings = None;
        }
        self.place = Place::Albums;
        self.index_version = u64::MAX;
        self.reload_items();
    }

    /// Owner actions (edit, delete, settings) need the private vault unlocked.
    pub(super) fn can_edit(&mut self) -> bool {
        if self.shared.private().is_some() {
            return true;
        }
        self.toast("Read-only.");
        false
    }
}
