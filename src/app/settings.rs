//! Settings window.

use super::*;
use crate::config::Bind;

impl App {
    // ------------------------------------------------------------ settings

    pub(super) fn ui_settings(&mut self, ctx: &egui::Context) {
        let owner = self.shared.private().is_some();
        let Some(form) = &mut self.settings else { return };
        let mut toggle_server: Option<bool> = None;
        if let Some(res) = Self::poll_task(&mut form.net_task) {
            match res {
                Ok(()) => {
                    form.net_msg = "Network password set.".into();
                    form.net_ok = true;
                    form.edit_net = false;
                    form.has_net_pw = true;
                    if std::mem::take(&mut form.enable_net) {
                        toggle_server = Some(true);
                    }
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
                    form.edit_master = false;
                }
                Err(e) => {
                    form.msg = e;
                    form.ok = false;
                }
            }
        }
        // The low port was allowed (or not): carry on with saving it.
        let mut allowed_port = None;
        if let Some((port, rx)) = &form.port_task {
            if let Ok(res) = rx.try_recv() {
                match res {
                    Ok(()) => allowed_port = Some(*port),
                    Err(e) => {
                        form.port_msg = format!("Port {port} not allowed. {e}");
                        form.port_ok = false;
                    }
                }
                form.port_task = None;
            }
        }
        let mut open = true;
        let mut save = false;
        let mut change_pw = false;
        let mut set_net_pw = false;
        let mut apply_port = false;
        let (server_on, cur_port, cur_bind, cur_https, cur_pwa) = {
            let c = self.shared.config.lock().unwrap();
            (c.server_enabled && form.has_net_pw, c.server_port, c.server_bind, c.server_https, c.server_pwa)
        };
        let (mut bind, mut https, mut pwa) = (cur_bind, cur_https, cur_pwa);
        let url = crate::server::url();
        let server_err = crate::server::last_error();
        let lib_path = self.shared.library().root.display().to_string();
        let mut quit = false;
        let mut change_lib = false;
        let mut clear_cache = false;
        let importing = self.shared.importing.load(Ordering::SeqCst);
        modal(ctx, "settings", 400.0, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Settings").size(16.0).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(egui::Button::new(RichText::new(icon::CLOSE).color(MUTED)).min_size(vec2(28.0, 28.0))).on_hover_text("Close (Esc)").clicked() {
                        open = false;
                    }
                });
            });
            ui.add_space(4.0);
            // A bar of its own at the right edge, not drawn over the switches.
            ui.spacing_mut().scroll = egui::style::ScrollStyle { bar_width: 6.0, bar_inner_margin: 10.0, bar_outer_margin: 0.0, ..egui::style::ScrollStyle::solid() };
            egui::ScrollArea::vertical().auto_shrink([false, true]).min_scrolled_height(ctx.screen_rect().height() - 140.0).max_height(ctx.screen_rect().height() - 140.0).show(ui, |ui| {
                if owner {
                    row(ui, "Auto-lock", |ui| {
                        egui::ComboBox::from_id_salt("autolock").selected_text(autolock_label(form.auto_lock)).show_ui(ui, |ui| {
                            for m in [0, 2, 5, 10, 30, 60] {
                                save |= ui.selectable_value(&mut form.auto_lock, m, autolock_label(m)).changed();
                            }
                        });
                    });
                }
                row(ui, "Video skip (double-click)", |ui| {
                    egui::ComboBox::from_id_salt("skip").selected_text(format!("{} seconds", form.skip)).show_ui(ui, |ui| {
                        for s in [5, 10, 15, 30, 60] {
                            save |= ui.selectable_value(&mut form.skip, s, format!("{s} seconds")).changed();
                        }
                    });
                });
                row(ui, "Delete originals after import", |ui| {
                    save |= switch(ui, &mut form.delete_after, "Delete originals after import").changed();
                });
                row(ui, "Library", |ui| {
                    let r = ui.add_enabled(!importing, link("Change")).on_hover_text("Open a library in another folder. Private gets locked.");
                    change_lib = r.clicked();
                    ui.add(egui::Label::new(RichText::new(&lib_path).color(MUTED).small()).truncate()).on_hover_text(&lib_path);
                });

                gap(ui);
                let mut on = server_on || form.enable_net;
                row(ui, "Phone access", |ui| {
                    if switch(ui, &mut on, "Phone access").changed() {
                        if form.has_net_pw || !on {
                            toggle_server = Some(on);
                        }
                        if !form.has_net_pw {
                            // Needs a password: ask for it here, then start.
                            form.enable_net = on;
                            form.edit_net = on;
                            form.focus_net = on;
                            form.edit_master = false;
                            form.net_msg.clear();
                        }
                    }
                });
                if server_on {
                    row(ui, "Port", |ui| {
                        // Right to left: Save sits at the edge, the field left of it.
                        let typed = typed_port(&form.port_text);
                        let changed = typed.is_some_and(|p| p != cur_port) && form.port_task.is_none();
                        let save_btn = egui::Button::new(RichText::new("Save").color(Color32::WHITE)).fill(ACCENT).min_size(vec2(56.0, 26.0));
                        let clicked = ui.add_enabled(changed, save_btn).on_hover_text("Use this port (443 or higher)").clicked();
                        let field = ui.add(egui::TextEdit::singleline(&mut form.port_text).desired_width(64.0).horizontal_align(Align::Max));
                        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                        if field.changed() {
                            form.port_msg.clear();
                        }
                        apply_port = changed && (clicked || enter);
                    });
                    if !form.port_text.trim().is_empty() && typed_port(&form.port_text).is_none() {
                        ui.label(RichText::new("Use a number from 443 to 65535.").color(DANGER).small());
                    }
                    if typed_port(&form.port_text).is_some_and(|p| p != cur_port && crate::server::port_needs_permission(p)) && form.port_task.is_none() {
                        let warning = "Linux keeps this port for root. Save asks for your password once, then any program on this PC may use port 80 and up.";
                        ui.add(egui::Label::new(RichText::new(warning).color(MUTED).small()).wrap());
                    }
                    let waiting = form.port_task.is_some();
                    status_line(ui, waiting, if waiting { "Waiting for your password…" } else { &form.port_msg }, waiting || form.port_ok);
                    row(ui, "Reachable from", |ui| {
                        egui::ComboBox::from_id_salt("bind").selected_text(bind_label(bind)).show_ui(ui, |ui| {
                            for b in [Bind::Localhost, Bind::Ipv4, Bind::Ipv6] {
                                ui.selectable_value(&mut bind, b, bind_label(b));
                            }
                        });
                    });
                    row(ui, "HTTPS", |ui| {
                        switch(ui, &mut https, "HTTPS").on_hover_text("Turn off for a tunnel or VPN that encrypts by itself");
                    });
                    if !https && bind != Bind::Localhost {
                        ui.label(RichText::new("Not encrypted: others on the network can read passwords and media. Fine over Tailscale.").color(DANGER).small());
                    }
                    if bind != Bind::Localhost {
                        // Needs HTTPS: shown off and greyed out without it.
                        if !https {
                            pwa = false;
                        }
                        row(ui, "Install as app", |ui| {
                            ui.add_enabled_ui(https, |ui| {
                                switch(ui, &mut pwa, "Install as app").on_hover_text("Optional. Lets a phone install DPersonal as an app, after it installs a certificate from this PC once.");
                            });
                        });
                        if !https {
                            ui.label(RichText::new("Requires HTTPS. Turn HTTPS on to install DPersonal as an app.").color(MUTED).small());
                        }
                    }
                    if url.is_none() && !server_err.is_empty() {
                        ui.label(RichText::new(&server_err).color(DANGER));
                    }
                }
                if let Some(u) = &url {
                    ui.add_space(4.0);
                    if cur_bind == Bind::Localhost {
                        ui.label(RichText::new(u.as_str()).monospace());
                        ui.label(RichText::new("Only this PC can connect. Point your own tunnel at this address.").color(MUTED).small());
                    } else if let Some((ca_url, app_url)) = crate::server::ca_url().zip(crate::server::pwa_url()) {
                        // One code at a time: two next to each other get mixed up by a phone's camera.
                        let step = form.pwa_step.min(1);
                        let mut to = step;
                        ui.label(RichText::new(format!("Install as app · step {} of 2", step + 1)).strong());
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            qr(ui, if step == 0 { &ca_url } else { &app_url }, 150.0);
                            ui.vertical(|ui| {
                                if step == 0 {
                                    ui.label("Scan to download the certificate, then install it as a CA certificate.");
                                    ui.label(RichText::new("Android: Settings → Security → Encryption & credentials → Install a certificate → CA certificate.\niPhone: allow the download, install the profile in Settings, then turn it on under General → About → Certificate Trust Settings.").color(MUTED).small());
                                    if let Some(fp) = crate::ca::fingerprint(&crate::config::Config::dir()) {
                                        ui.label(RichText::new(format!("Fingerprint (SHA-256): {fp}")).color(MUTED).small().monospace());
                                    }
                                    if ui.add(link("Installed, next →")).clicked() {
                                        to = 1;
                                    }
                                } else {
                                    ui.label("Scan to open the app, then choose Install app / Add to Home screen.");
                                    ui.label(RichText::new(app_url.as_str()).monospace());
                                    ui.label(RichText::new(format!("The name stays the same when this PC's address changes. If it doesn't open on a phone, use {u}.")).color(MUTED).small());
                                    if ui.add(link("← Back")).clicked() {
                                        to = 0;
                                    }
                                }
                            });
                        });
                        form.pwa_step = to;
                    } else {
                        ui.horizontal(|ui| {
                            qr(ui, u, 128.0);
                            ui.vertical(|ui| {
                                ui.label("Same network");
                                ui.label(RichText::new(u.as_str()).monospace());
                                ui.label(
                                    RichText::new(if cur_https {
                                        "Scan on the same Wi-Fi and log in with the network password. The certificate warning shows once: Advanced → Proceed."
                                    } else {
                                        "Scan on the same Wi-Fi and log in with the network password."
                                    })
                                    .color(MUTED)
                                    .small(),
                                );
                            });
                        });
                        ui.add_space(6.0);
                        ui.label("From anywhere else");
                        if let Some(t) = crate::server::tailscale_url() {
                            ui.label(RichText::new(t).monospace());
                            ui.label(RichText::new("On devices in your Tailscale network.").color(MUTED).small());
                        } else {
                            ui.label(RichText::new(format!("Use Tailscale or your own tunnel to port {cur_port}.")).color(MUTED).small());
                        }
                    }
                }
                // Phone video: converted on the laptop when a phone picks a smaller size, kept for a while.
                ui.label(RichText::new("Smaller sizes made for phones are kept this long after they were last watched. Originals are never touched.").color(MUTED).small());
                row(ui, "Phone video kept for", |ui| {
                    egui::ComboBox::from_id_salt("cache_days").selected_text(cache_days_label(form.cache_days)).show_ui(ui, |ui| {
                        for d in [1, 3, 7, 14, 30, 0] {
                            save |= ui.selectable_value(&mut form.cache_days, d, cache_days_label(d)).changed();
                        }
                    });
                });
                row(ui, "Phone video limit", |ui| {
                    egui::ComboBox::from_id_salt("cache_mb").selected_text(cache_mb_label(form.cache_mb)).show_ui(ui, |ui| {
                        for mb in [1024, 2048, 5120, 10240, 20480, 51200, 0] {
                            save |= ui.selectable_value(&mut form.cache_mb, mb, cache_mb_label(mb)).changed();
                        }
                    });
                });
                if form.cache_at.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
                    form.cache_stat = Some(crate::transcode::stats(self.shared.transcoder.dir()));
                    form.cache_at = Some(std::time::Instant::now());
                }
                let (files, bytes) = form.cache_stat.unwrap_or_default();
                row(ui, "Converted video stored", |ui| {
                    if ui.add_enabled(files > 0, link("Clear now")).on_hover_text("Delete the converted copies. They are made again when a phone asks.").clicked() {
                        clear_cache = true;
                    }
                    ui.label(RichText::new(if files == 0 { "nothing".to_string() } else { fmt_size(bytes) }).color(MUTED));
                });
                row(ui, "Network password", |ui| {
                    let label = if form.edit_net { "Cancel" } else if form.has_net_pw { "Change" } else { "Set" };
                    if ui.add(link(label)).clicked() {
                        form.edit_net = !form.edit_net;
                        form.focus_net = form.edit_net;
                        if std::mem::take(&mut form.enable_net) {
                            toggle_server = Some(false); // cancelled
                        }
                        form.edit_master = false;
                        form.net_msg.clear();
                        form.net1.zeroize();
                        form.net2.zeroize();
                    }
                });
                if form.edit_net {
                    ui.scope(|ui| {
                        ui.set_opacity(appear(ctx, "edit_net", 0.2));
                        ui.label(RichText::new("For phones and friends. Opening DPersonal on this PC needs none.").color(MUTED).small());
                        let r = password_hint(ui, &mut form.net1, "New network password");
                        if std::mem::take(&mut form.focus_net) {
                            r.request_focus();
                        }
                        let r = password_hint(ui, &mut form.net2, "Confirm");
                        let busy = form.net_task.is_some();
                        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                        let label = if form.enable_net { "Save and turn on" } else { "Save network password" };
                        set_net_pw = (wide_button(ui, None, label, busy).clicked() || enter) && !busy;
                    });
                }
                status_line(ui, false, &form.net_msg, form.net_ok);

                if owner {
                    gap(ui);
                    row(ui, "Master password", |ui| {
                        if ui.add(link(if form.edit_master { "Cancel" } else { "Change" })).clicked() {
                            form.edit_master = !form.edit_master;
                            form.edit_net = false;
                            form.msg.clear();
                            form.old.zeroize();
                            form.new1.zeroize();
                            form.new2.zeroize();
                        }
                    });
                    if form.edit_master {
                        ui.scope(|ui| {
                            ui.set_opacity(appear(ctx, "edit_master", 0.2));
                            password_hint(ui, &mut form.old, "Current master password");
                            password_hint(ui, &mut form.new1, "New master password");
                            password_hint(ui, &mut form.new2, "Confirm");
                            change_pw = wide_button(ui, None, "Save master password", form.task.is_some()).clicked();
                        });
                    }
                }
                status_line(ui, false, &form.msg, form.ok);

                gap(ui);
                save |= super::updates::update_rows(&self.shared, &mut self.update_open, ui, &mut form.check_updates);
                gap(ui);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(concat!("DPersonal ", env!("CARGO_PKG_VERSION"))).color(MUTED).small());
                    if server_on {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let b = egui::Button::new(RichText::new("Quit DPersonal").color(MUTED).small());
                            quit = ui.add(b).on_hover_text("Closing the window keeps phone access running").clicked();
                        });
                    }
                });
            });
        });
        if let Some(on) = toggle_server {
            crate::server::set_enabled(&self.shared, on);
        }
        let mut new_port = allowed_port;
        if let Some(new) = typed_port(&form.port_text).filter(|_| apply_port) {
            if crate::server::port_needs_permission(new) {
                let st = self.shared.clone();
                let (tx, rx) = mpsc::channel();
                form.port_task = Some((new, rx));
                form.port_msg.clear();
                std::thread::spawn(move || {
                    let _ = tx.send(crate::server::allow_low_ports().map_err(|e| format!("{e:#}")));
                    st.notify();
                });
            } else {
                new_port = Some(new);
            }
        }
        if let Some(new) = new_port {
            form.port_text = new.to_string();
            self.shared.config.lock().unwrap().server_port = new;
            let _ = self.shared.save_config();
            let res = if server_on { crate::server::start(&self.shared) } else { Ok(()) };
            match res {
                Ok(()) => {
                    form.port_msg = format!("Saved. Phone access now uses port {new}.");
                    form.port_ok = true;
                }
                Err(e) => {
                    // Keep what worked: back to the old port, and say why the new one didn't.
                    self.shared.config.lock().unwrap().server_port = cur_port;
                    let _ = self.shared.save_config();
                    let _ = crate::server::start(&self.shared);
                    form.port_text = cur_port.to_string();
                    form.port_msg = format!("Port {new} didn't work ({e:#}). Still on {cur_port}.");
                    form.port_ok = false;
                }
            }
        }
        if !https {
            pwa = false; // the local CA is for HTTPS
        }
        if (bind, https, pwa) != (cur_bind, cur_https, cur_pwa) {
            {
                let mut c = self.shared.config.lock().unwrap();
                (c.server_bind, c.server_https, c.server_pwa) = (bind, https, pwa);
            }
            let _ = self.shared.save_config();
            let _ = crate::server::start(&self.shared); // the error shows below the options
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            open = false;
        }

        if save {
            {
                let mut c = self.shared.config.lock().unwrap();
                c.auto_lock_minutes = form.auto_lock;
                c.delete_after_import = form.delete_after;
                c.skip_seconds = form.skip;
                c.transcode_ttl_days = form.cache_days;
                c.transcode_cap_mb = form.cache_mb;
                c.check_updates = form.check_updates;
            }
            if let Err(e) = self.shared.save_config() {
                form.msg = format!("{e:#}");
                form.ok = false;
            }
        }
        if clear_cache {
            let (files, bytes) = self.shared.transcoder.clear();
            if let Some(f) = &mut self.settings {
                f.cache_stat = None;
                f.cache_at = None;
            }
            self.toast(format!("Deleted {files} converted segments ({})", fmt_size(bytes)));
        }
        if set_net_pw {
            self.save_net_password();
        }
        let Some(form) = &mut self.settings else { return };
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
        if change_lib {
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                return self.change_library(ctx, &dir);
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

impl App {
    pub(super) fn save_net_password(&mut self) {
        let Some(form) = &mut self.settings else { return };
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

    fn change_library(&mut self, ctx: &egui::Context, dir: &std::path::Path) {
        let res = crate::transfer::find(&self.shared, dir).and_then(|f| {
            // No library there yet: offer to make one.
            let create = match &f.library {
                Some(lib) if !lib.exists() => {
                    let answer = rfd::MessageDialog::new()
                        .set_title("DPersonal")
                        .set_level(rfd::MessageLevel::Info)
                        .set_description(format!("No library in this folder.\n\nCreate a new library at\n{}?", f.root.display()))
                        .set_buttons(rfd::MessageButtons::YesNo)
                        .show();
                    if answer != rfd::MessageDialogResult::Yes {
                        return Ok(None);
                    }
                    true
                }
                _ => false,
            };
            // Not while something is being written to the current one.
            if self.shared.importing.swap(true, Ordering::SeqCst) {
                anyhow::bail!("{BUSY}");
            }
            self.close_viewer(ctx);
            let res = if create {
                crate::library::create_and_switch(&self.shared, &f.root)
            } else {
                crate::library::switch(&self.shared, &f.root)
            };
            self.shared.importing.store(false, Ordering::SeqCst);
            res.map(|_| Some(create))
        });
        let created = match res {
            Ok(Some(c)) => c,
            Ok(None) => return, // declined
            Err(e) => {
                if let Some(form) = &mut self.settings {
                    form.msg = format!("{e:#}");
                    form.ok = false;
                }
                return;
            }
        };
        self.settings = None;
        self.lock_now(ctx, "");
        let root = self.shared.library().root.display().to_string();
        self.toast(if created { format!("New library at {root}") } else { format!("Opened {root}") });
        if self.shared.config.lock().unwrap().server_enabled {
            let _ = crate::server::start(&self.shared); // no network password there yet: the error shows in Settings
        }
    }
}

fn typed_port(text: &str) -> Option<u16> {
    text.trim().parse().ok().filter(|p| *p >= 443)
}

fn bind_label(b: Bind) -> &'static str {
    match b {
        Bind::Localhost => "This PC only (localhost)",
        Bind::Ipv4 => "Network (0.0.0.0)",
        Bind::Ipv6 => "Network + IPv6 ([::])",
    }
}

/// Name on the left, control on the right.
pub(super) fn row(ui: &mut egui::Ui, name: &str, control: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        ui.label(name);
        ui.with_layout(Layout::right_to_left(Align::Center), control);
    });
}

fn gap(ui: &mut egui::Ui) {
    ui.add_space(6.0);
    ui.separator();
    ui.add_space(2.0);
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

fn cache_days_label(d: u32) -> String {
    match d {
        0 => "until the limit".into(),
        1 => "1 day".into(),
        d => format!("{d} days"),
    }
}

fn cache_mb_label(mb: u64) -> String {
    match mb {
        0 => "no limit".into(),
        mb => format!("{} GB", mb / 1024),
    }
}
