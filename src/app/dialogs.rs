//! Dialogs: new, rename and delete album; move out of private.

use super::*;

impl App {
    // ------------------------------------------------------------ dialogs

    pub(super) fn ui_dialog(&mut self, ctx: &egui::Context) {
        if matches!(self.dialog, Some(Dialog::Move(_))) {
            return self.ui_move(ctx);
        }
        let Some(dialog) = &mut self.dialog else { return };
        let mut close = false;
        let mut submit = false;
        let title = match dialog {
            Dialog::NewAlbum { .. } => "New album".to_string(),
            Dialog::Rename { .. } => "Rename album".to_string(),
            Dialog::DeleteAlbum { name, .. } => format!("Delete \"{}\"?", truncate(name, 30)),
            Dialog::Publish { moving, .. } => format!("Move to {}", truncate(&moving.place, 30)),
            Dialog::Move(_) => return,
        };
        modal(ctx, "dialog", 340.0, |ui| {
                modal_title(ui, &title);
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
                    Dialog::DeleteAlbum { .. } => {
                        ui.label(RichText::new("Its media moves to Unsorted.").color(MUTED));
                    }
                    Dialog::Move(_) => {}
                    Dialog::Publish { what, moving } => {
                        ui.label(format!("Move {what}?"));
                        ui.label(RichText::new(if moving.outside {
                            "It will no longer be encrypted: anyone who can open that folder can see it."
                        } else {
                            "It will no longer be encrypted, and friends with the network password can see it."
                        }).color(MUTED));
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
                Dialog::Publish { .. } | Dialog::Move(_) => return, // handled above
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
                    Dialog::DeleteAlbum { .. } | Dialog::Publish { .. } | Dialog::Move(_) => self.toast(format!("{e:#}")),
                },
            }
        }
        if close {
            self.dialog = None;
        }
    }
}
