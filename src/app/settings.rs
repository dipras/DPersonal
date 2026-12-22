//! Settings window.

use super::*;

impl App {
    // ------------------------------------------------------------ settings

    pub(super) fn ui_settings(&mut self, ctx: &egui::Context) {
        let owner = self.shared.private().is_some();
        let Some(form) = &mut self.settings else { return };
        if let Some(res) = Self::poll_task(&mut form.net_task) {
            match res {
                Ok(()) => {
                    form.net_msg = "Network password set.".into();
                    form.net_ok = true;
                    form.has_net_pw = true;
                }
                Err(e) => {
                    form.net_msg = e;
                    form.net_ok = false;
                }
            }
        }
        if let Some(res) = Self::poll_task(&mut form.task) {
            match res {
                Ok(()) => {
                    form.msg = "Master password changed.".into();
                    form.ok = true;
                }
                Err(e) => {
                    form.msg = e;
                    form.ok = false;
                }
            }
        }
        let mut open = true;
        let mut save = false;
        let mut change_pw = false;
        let mut set_net_pw = false;
        let mut toggle_server: Option<bool> = None;
        let mut apply_port = false;
        let (server_on, cur_port) = {
            let c = self.shared.config.lock().unwrap();
            (c.server_enabled, c.server_port)
        };
        let url = crate::server::url();
        let server_err = crate::server::last_error();
        let lib_path = self.shared.library().root.display().to_string();
        let mut quit = false;
        modal_backdrop(ctx);
        egui::Window::new(RichText::new("Settings").strong())
            .order(egui::Order::Foreground)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .min_width(400.0)
            .max_width(400.0)
            .frame(Frame::window(&ctx.style()).inner_margin(Margin::same(18)))
            .open(&mut open)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, true]).max_height(ctx.screen_rect().height() - 140.0).show(ui, |ui| {
                section_label(ui, "General");
                egui::Grid::new("settings_grid").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                    if owner {
                        ui.label("Auto-lock");
                        egui::ComboBox::from_id_salt("autolock").selected_text(autolock_label(form.auto_lock)).show_ui(ui, |ui| {
                            for m in [0, 2, 5, 10, 30, 60] {
                                ui.selectable_value(&mut form.auto_lock, m, autolock_label(m));
                            }
                        });
                        ui.end_row();
                    }
                    ui.label("After import");
                    ui.checkbox(&mut form.delete_after, "Delete originals");
                    ui.end_row();
                    ui.label("Library");
                    ui.label(RichText::new(&lib_path).color(MUTED).small());
                    ui.end_row();
                    ui.label("Version");
                    ui.label(RichText::new(concat!("DPersonal ", env!("CARGO_PKG_VERSION"))).color(MUTED));
                    ui.end_row();
                });
                ui.add_space(4.0);
                if ui.add(primary("Save")).clicked() {
                    save = true;
                }

                ui.add_space(10.0);
                section_label(ui, "Phone access");
                let mut on = server_on;
                let allow = ui.add_enabled(form.has_net_pw || server_on, egui::Checkbox::new(&mut on, "Allow phone access on this network"));
                if allow.changed() {
                    toggle_server = Some(on);
                }
                if !form.has_net_pw {
                    ui.label(RichText::new("Set a network password first.").color(MUTED).small());
                }
                ui.horizontal(|ui| {
                    ui.label("Port");
                    ui.add(egui::DragValue::new(&mut form.port).range(1024..=65535));
                    if form.port != cur_port && ui.button("Apply").clicked() {
                        apply_port = true;
                    }
                });
                match (&url, server_on) {
                    (Some(u), _) => {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Running at").color(MUTED));
                            ui.label(RichText::new(u.as_str()).color(OK).monospace());
                        });
                    }
                    (None, true) if !server_err.is_empty() => {
                        ui.label(RichText::new(&server_err).color(DANGER));
                    }
                    _ => {}
                }
                if server_on {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Closing the window keeps it running.").color(MUTED).small());
                        if ui.small_button("Quit DPersonal").clicked() {
                            quit = true;
                        }
                    });
                }
                if let Some(u) = &url {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        qr(ui, u, 140.0);
                        ui.vertical(|ui| {
                            ui.label("Scan with the phone, then log in with the network password.");
                            ui.label(RichText::new("Same Wi-Fi only. The phone shows a certificate warning once: Advanced → Proceed.").color(MUTED).small());
                        });
                    });
                }
                ui.add_space(10.0);
                section_label(ui, "Network password");
                ui.label(RichText::new("For phones and friends. Opening DPersonal on this PC needs none.").color(MUTED).small());
                password_hint(ui, &mut form.net1, if form.has_net_pw { "New network password" } else { "Network password" });
                password_hint(ui, &mut form.net2, "Confirm");
                let label = if form.has_net_pw { "Change network password" } else { "Set network password" };
                if ui.add_enabled(form.net_task.is_none(), egui::Button::new(label)).clicked() {
                    set_net_pw = true;
                }
                status_line(ui, form.net_task.is_some(), &form.net_msg, form.net_ok);

                if owner {
                    ui.add_space(10.0);
                    section_label(ui, "Master password");
                    password_hint(ui, &mut form.old, "Current master password");
                    password_hint(ui, &mut form.new1, "New master password");
                    password_hint(ui, &mut form.new2, "Confirm new master password");
                    if ui.add_enabled(form.task.is_none(), egui::Button::new("Change master password")).clicked() {
                        change_pw = true;
                    }
                    status_line(ui, form.task.is_some(), &form.msg, form.ok);
                }
                });
            });
        if let Some(on) = toggle_server {
            self.shared.config.lock().unwrap().server_enabled = on;
            let _ = self.shared.save_config();
            if on {
                let _ = crate::server::start(&self.shared);
            } else {
                crate::server::stop();
            }
        }
        if apply_port {
            self.shared.config.lock().unwrap().server_port = form.port;
            let _ = self.shared.save_config();
            if server_on {
                let _ = crate::server::start(&self.shared);
            }
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            open = false;
        }

        if save {
            {
                let mut c = self.shared.config.lock().unwrap();
                c.auto_lock_minutes = form.auto_lock;
                c.delete_after_import = form.delete_after;
            }
            match self.shared.save_config() {
                Ok(()) => {
                    form.msg = "Saved.".into();
                    form.ok = true;
                }
                Err(e) => {
                    form.msg = format!("{e:#}");
                    form.ok = false;
                }
            }
        }
        if set_net_pw {
            if form.net1 != form.net2 {
                form.net_msg = "Passwords don't match.".into();
                form.net_ok = false;
            } else if form.net1.chars().count() < 6 {
                form.net_msg = "Min. 6 characters.".into();
                form.net_ok = false;
            } else {
                let mut new = std::mem::take(&mut form.net1);
                form.net2.zeroize();
                let st = self.shared.clone();
                let (tx, rx) = mpsc::channel();
                form.net_task = Some(rx);
                form.net_msg.clear();
                std::thread::spawn(move || {
                    let res = st.library().set_password(&new);
                    if res.is_ok() {
                        crate::server::revoke_all(&st); // phones log in again
                    }
                    new.zeroize();
                    let _ = tx.send(res.map_err(|e| format!("{e:#}")));
                    st.notify();
                });
            }
        }
        if change_pw && owner {
            if form.new1 != form.new2 {
                form.msg = "Passwords don't match.".into();
                form.ok = false;
            } else if form.new1.chars().count() < 8 {
                form.msg = "Min. 8 characters.".into();
                form.ok = false;
            } else {
                let mut old = std::mem::take(&mut form.old);
                let mut new = std::mem::take(&mut form.new1);
                form.new2.zeroize();
                let vault = self.shared.vault();
                let st = self.shared.clone();
                let (tx, rx) = mpsc::channel();
                form.task = Some(rx);
                form.msg.clear();
                std::thread::spawn(move || {
                    let res = vault.change_password(&old, &new);
                    old.zeroize();
                    new.zeroize();
                    let _ = tx.send(res.map_err(|e| format!("{e:#}")));
                    st.notify();
                });
            }
        }
        if quit {
            self.shared.quit.store(true, Ordering::SeqCst);
            self.shared.close_window();
        }
        if !open {
            if let Some(mut f) = self.settings.take() {
                f.old.zeroize();
                f.new1.zeroize();
                f.new2.zeroize();
                f.net1.zeroize();
                f.net2.zeroize();
            }
        }
    }
}

/// QR code on a white square.
fn qr(ui: &mut egui::Ui, text: &str, size: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 6.0, Color32::WHITE);
    let Ok(code) = qrcode::QrCode::new(text.as_bytes()) else { return };
    let n = code.width();
    let colors = code.to_colors();
    let quiet = 2.0;
    let m = size / (n as f32 + 2.0 * quiet);
    for (i, c) in colors.iter().enumerate() {
        if *c == qrcode::Color::Dark {
            let (x, y) = ((i % n) as f32 + quiet, (i / n) as f32 + quiet);
            let r = Rect::from_min_size(rect.min + vec2(x * m, y * m), vec2(m + 0.3, m + 0.3));
            painter.rect_filled(r, 0.0, Color32::BLACK);
        }
    }
}
