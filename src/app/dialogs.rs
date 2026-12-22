//! Dialogs: new, rename and delete album; move out of private.

use super::*;

impl App {
    // ------------------------------------------------------------ dialogs

    pub(super) fn ui_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.dialog else { return };
        let mut close = false;
        let mut submit = false;
        let title = match dialog {
            Dialog::NewAlbum { .. } => "New album",
            Dialog::Rename { .. } => "Rename album",
            Dialog::DeleteAlbum { .. } => "Delete album",
            Dialog::Publish { .. } => "Move to Library",
        };
        modal_backdrop(ctx);
        egui::Window::new(RichText::new(title).strong())
            .order(egui::Order::Foreground)
            .collapsible(false)
            .resizable(false)
            .title_bar(true)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .fixed_size([340.0, 0.0])
            .frame(Frame::window(&ctx.style()).inner_margin(Margin::same(18)))
            .show(ctx, |ui| {
                match dialog {
                    Dialog::NewAlbum { name, err } | Dialog::Rename { name, err, .. } => {
                        let r = ui.add(
                            egui::TextEdit::singleline(name).hint_text("Album name").desired_width(f32::INFINITY).margin(Margin::symmetric(8, 6)),
                        );
                        r.request_focus();
                        if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            submit = true;
                        }
                        if !err.is_empty() {
                            ui.label(RichText::new(err.as_str()).color(DANGER));
                        }
                    }
                    Dialog::DeleteAlbum { name, .. } => {
                        ui.label(format!("Delete \"{name}\"?"));
                        ui.label(RichText::new("Its media moves to Unsorted.").color(MUTED));
                    }
                    Dialog::Publish { what, .. } => {
                        ui.label(format!("Move {what} to the Library?"));
                        ui.label(RichText::new("It will no longer be encrypted, and friends with the network password can see it.").color(MUTED));
                    }
                }
                ui.add_space(8.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let ok = match dialog {
                        Dialog::DeleteAlbum { .. } => danger("Delete"),
                        Dialog::Publish { .. } => danger("Move"),
                        _ => primary("Save"),
                    };
                    if ui.add(ok).clicked() {
                        submit = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            close = true;
        }

        if submit && !self.can_edit() {
            self.dialog = None;
            return;
        }
        if submit && matches!(self.dialog, Some(Dialog::Publish { .. })) {
            if let Some(Dialog::Publish { moving, .. }) = self.dialog.take() {
                self.start_transfer(ctx, moving);
            }
            return;
        }
        if submit {
            let Some(sess) = self.shared.session() else { return };
            let res = match self.dialog.as_ref().unwrap() {
                Dialog::NewAlbum { name, .. } => sess.create_album(name).map(|_| ()),
                Dialog::Rename { id, name, .. } => sess.rename_album(id, name),
                Dialog::DeleteAlbum { id, .. } => sess.delete_album(id),
                Dialog::Publish { .. } => return, // handled above
            };
            match res {
                Ok(()) => {
                    if matches!(self.dialog, Some(Dialog::DeleteAlbum { .. })) {
                        self.go_home();
                    }
                    close = true;
                    self.shared.bump_index();
                    self.reload_items();
                }
                Err(e) => match self.dialog.as_mut().unwrap() {
                    Dialog::NewAlbum { err, .. } | Dialog::Rename { err, .. } => *err = format!("{e:#}"),
                    Dialog::DeleteAlbum { .. } | Dialog::Publish { .. } => self.toast(format!("{e:#}")),
                },
            }
        }
        if close {
            self.dialog = None;
        }
    }
}
