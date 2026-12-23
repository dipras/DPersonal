//! "Move to…": pick a space (Library, Private or another vault) and an album in it.

use super::*;
use crate::transfer::{self, Found};

#[derive(PartialEq, Clone, Copy)]
pub(super) enum Space {
    Library,
    Private,
    Other,
}

/// A library in another folder, opened only while this dialog (or the move) needs it.
struct Other {
    found: Found,
    private: bool,
    sess: Option<Arc<Session>>,
    pw1: String,
    pw2: String,
    task: Option<Receiver<Result<Arc<Session>, String>>>,
}

pub(super) struct MoveDialog {
    ids: Vec<String>,
    /// The whole album: its id and name.
    album: Option<(String, String)>,
    /// Album the media is in now; not offered.
    current: Option<String>,
    space: Space,
    query: String,
    other: Option<Other>,
    msg: String,
    /// Albums of the shown space (None = Unsorted), with their number of files.
    list: Vec<(Option<String>, String, usize)>,
    listed: Option<(Arc<Session>, u64)>,
}

impl Drop for Other {
    fn drop(&mut self) {
        self.pw1.zeroize();
        self.pw2.zeroize();
    }
}

impl Other {
    fn new(found: Found) -> Self {
        let private = found.library.is_none();
        let mut o = Self { found, private, sess: None, pw1: String::new(), pw2: String::new(), task: None };
        o.open_library();
        o
    }

    fn vault(&self) -> &Vault {
        self.found.library.as_ref().filter(|_| !self.private).unwrap_or(&self.found.private)
    }

    /// The library part needs no password.
    fn open_library(&mut self) {
        if !self.private && self.vault().exists() {
            self.sess = transfer::open(self.vault().clone(), "").ok().map(Arc::new);
        }
    }
}

impl App {
    pub(super) fn open_move(&mut self, ids: Vec<String>, album: Option<(String, String)>) {
        if ids.is_empty() && album.is_none() {
            return;
        }
        let current = match &self.place {
            Place::Album(a) => a.clone(),
            // Found from home: Unsorted, or a video to continue.
            _ => self.items.iter().find(|i| ids.contains(&i.id)).and_then(|i| Self::album_of(&self.album_ids, i)).map(str::to_string),
        };
        // An album is already in this space.
        let space = match (self.in_private, album.is_some()) {
            (true, false) => Space::Private,
            (false, true) if self.shared.private().is_none() => Space::Other,
            (false, true) => Space::Private,
            _ => Space::Library,
        };
        self.dialog = Some(Dialog::Move(Box::new(MoveDialog {
            ids,
            album,
            current,
            space,
            query: String::new(),
            other: None,
            msg: String::new(),
            list: Vec::new(),
            listed: None,
        })));
    }

    pub(super) fn ui_move(&mut self, ctx: &egui::Context) {
        let Some(Dialog::Move(mut d)) = self.dialog.take() else { return };
        let locked = self.shared.private().is_none();
        if locked && (self.in_private || d.space == Space::Private) {
            return; // locked meanwhile
        }
        if let Some(o) = &mut d.other {
            if let Some(res) = o.task.as_ref().and_then(|t| t.try_recv().ok()) {
                o.task = None;
                match res {
                    Ok(s) => o.sess = Some(s),
                    Err(e) => d.msg = e,
                }
            }
        }
        let here = if self.in_private { Space::Private } else { Space::Library };
        let target = match d.space {
            Space::Library => self.shared.public(),
            Space::Private => self.shared.private(),
            Space::Other => d.other.as_ref().and_then(|o| o.sess.clone()),
        };
        if let Some(s) = &target {
            let version = self.shared.index_version.load(Ordering::SeqCst);
            if !d.listed.as_ref().is_some_and(|(l, v)| Arc::ptr_eq(l, s) && *v == version) {
                d.list = album_list(s, (d.space == here).then_some(d.current.as_deref()));
                d.listed = Some((s.clone(), version));
            }
        }

        let title = match (&d.album, d.ids.as_slice()) {
            (Some((_, name)), _) => format!("Move \"{}\"", truncate(name, 30)),
            (None, [_]) => "Move to".to_string(),
            (None, ids) => format!("Move {} files", ids.len()),
        };
        let mut picked: Option<MoveTarget> = None;
        let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
        modal(ctx, "move", 380.0, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&title).size(16.0).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(egui::Button::new(RichText::new(icon::CLOSE).color(MUTED)).min_size(vec2(28.0, 28.0))).on_hover_text("Close (Esc)").clicked() {
                        close = true;
                    }
                });
            });
            ui.add_space(4.0);
            let spaces: Vec<(Space, String)> = [(Space::Library, "Library"), (Space::Private, "Private"), (Space::Other, "Another vault")]
                .into_iter()
                .filter(|(s, _)| d.album.is_none() || *s != here)
                .filter(|(s, _)| !locked || *s != Space::Private) // stays hidden
                .map(|(s, n)| (s, n.to_string()))
                .collect();
            if let Some(s) = segmented(ui, d.space, &spaces) {
                d.space = s;
                d.query.clear();
                d.msg.clear();
            }
            ui.add_space(6.0);
            if d.space == Space::Other {
                self.ui_other_vault(ui, &mut d);
            }
            // `target` is of the space shown when the frame began.
            let ready = d.listed.as_ref().zip(target.as_ref()).is_some_and(|((l, _), t)| Arc::ptr_eq(l, t));
            if ready && (d.space != Space::Other || d.other.as_ref().is_some_and(|o| o.sess.is_some())) {
                match &d.album {
                    Some((_, name)) => {
                        let there = d.list.iter().any(|(id, n, _)| id.is_some() && n.eq_ignore_ascii_case(name));
                        let text = if there { "Joins the album with the same name there." } else { "Tags and cover go along." };
                        ui.label(RichText::new(text).color(MUTED));
                        ui.add_space(6.0);
                        if wide_button(ui, None, "Move album", false).clicked() {
                            picked = Some(MoveTarget::New(name.clone()));
                        }
                    }
                    None => picked = ui_album_picker(ui, &mut d.query, &d.list),
                }
            }
            if !d.msg.is_empty() {
                ui.label(RichText::new(&d.msg).color(DANGER).small());
            }
        });

        if let (Some(target_album), Some(to)) = (picked, target) {
            if d.space == here && d.album.is_none() {
                return self.move_items(ctx, std::mem::take(&mut d.ids), target_album);
            }
            let outside = d.space == Space::Other;
            let place = match d.space {
                Space::Library => "Library".to_string(),
                Space::Private => "Private".to_string(),
                Space::Other => d.other.as_ref().map_or(String::new(), |o| folder_name(&o.found.root)),
            };
            let moving = Moving { ids: std::mem::take(&mut d.ids), target: target_album, album: d.album.take().map(|a| a.0), to, outside, place };
            return self.transfer(ctx, moving);
        }
        if !close {
            self.dialog = Some(Dialog::Move(d));
        }
    }

    /// Choose, create or unlock the other vault.
    fn ui_other_vault(&mut self, ui: &mut egui::Ui, d: &mut MoveDialog) {
        let mut choose = false;
        if d.other.is_none() {
            ui.label(RichText::new("A DPersonal library in another folder or on another disk.").color(MUTED));
            ui.add_space(6.0);
            choose = wide_button(ui, None, "Choose folder", false).clicked();
        }
        if let Some(o) = &mut d.other {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    choose = ui.add_enabled(o.task.is_none(), link("Change")).clicked();
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let path = o.found.root.display().to_string();
                        ui.add(egui::Label::new(RichText::new(&path).color(MUTED).small()).truncate()).on_hover_text(&path);
                    });
                });
            });
            if let Some(lib) = o.found.library.clone().filter(|l| !l.exists()) {
                ui.label("No library here yet.");
                ui.add_space(4.0);
                if wide_button(ui, Some(Ico::Plus), "Create library", false).clicked() {
                    match lib.create("") {
                        Ok(_) => {
                            d.msg.clear();
                            o.open_library();
                        }
                        Err(e) => d.msg = format!("{e:#}"),
                    }
                }
            } else {
                if o.found.library.is_some() && o.task.is_none() && self.shared.private().is_some() {
                    let opts = [(false, "Library".to_string()), (true, "Private".to_string())];
                    if let Some(p) = ui.push_id("other", |ui| segmented(ui, o.private, &opts)).inner {
                        o.private = p;
                        o.sess = None;
                        d.msg.clear();
                        d.query.clear();
                        o.open_library();
                    }
                }
                if o.sess.is_none() && !o.private {
                    ui.label(RichText::new("This library can't be read.").color(DANGER));
                } else if o.sess.is_none() {
                    ui_other_password(ui, o, &mut d.msg, &self.shared);
                }
                ui.add_space(4.0);
            }
        }
        if choose {
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                d.msg.clear();
                match transfer::find(&self.shared, &dir) {
                    Ok(f) => d.other = Some(Other::new(f)),
                    Err(e) => d.msg = format!("{e:#}"),
                }
            }
        }
    }

    #[cfg(test)]
    pub(super) fn move_to_other(&mut self, dir: &std::path::Path, private: bool) {
        let found = transfer::find(&self.shared, dir).unwrap();
        let Some(Dialog::Move(d)) = &mut self.dialog else { panic!("no move dialog") };
        let mut o = Other::new(found);
        if private {
            o.private = true;
            o.sess = None;
        }
        d.space = Space::Other;
        d.other = Some(o);
    }
}

fn ui_other_password(ui: &mut egui::Ui, o: &mut Other, msg: &mut String, st: &Arc<Shared>) {
    let busy = o.task.is_some();
    let new = !o.found.private.exists();
    let mut submit = false;
    ui.label(RichText::new(if new { "It has no private vault yet. Set a master password for it." } else { "Its master password" }).color(MUTED).small());
    let r = ui.add_enabled_ui(!busy, |ui| password_hint(ui, &mut o.pw1, "Master password")).inner;
    submit |= !new && r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    if new {
        let r = ui.add_enabled_ui(!busy, |ui| password_hint(ui, &mut o.pw2, "Confirm")).inner;
        submit |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    }
    submit |= wide_button(ui, Some(Ico::Lock), if new { "Set password" } else { "Unlock" }, busy).clicked();
    if !submit || busy || o.pw1.is_empty() {
        return;
    }
    if new && o.pw1 != o.pw2 {
        *msg = "Doesn't match.".into();
        return;
    }
    if new && o.pw1.chars().count() < 8 {
        *msg = "Min. 8 characters.".into();
        return;
    }
    msg.clear();
    let mut pw = std::mem::take(&mut o.pw1);
    o.pw2.zeroize();
    let vault = o.found.private.clone();
    let st = st.clone();
    let (tx, rx) = mpsc::channel();
    o.task = Some(rx);
    std::thread::spawn(move || {
        let res = transfer::open(vault, &pw);
        pw.zeroize();
        let _ = tx.send(res.map(Arc::new).map_err(|e| format!("{e:#}")));
        st.notify();
    });
}

/// Search, then a list of any length. Enter takes the first row.
fn ui_album_picker(ui: &mut egui::Ui, query: &mut String, list: &[(Option<String>, String, usize)]) -> Option<MoveTarget> {
    const ROW: f32 = 34.0;
    let r = search_box(ui, query, "Search or name a new album", f32::INFINITY);
    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    if !r.has_focus() && ui.memory(|m| m.focused().is_none()) {
        r.request_focus();
    }
    let name = query.trim().to_string();
    let q = name.to_lowercase();
    let shown: Vec<&(Option<String>, String, usize)> = list.iter().filter(|a| a.1.to_lowercase().contains(&q)).collect();
    let create = !name.is_empty() && !list.iter().any(|a| a.0.is_some() && a.1.to_lowercase() == q);
    let rows = shown.len() + create as usize;
    let mut picked = None;
    let target = |i: usize| shown.get(i).map_or_else(|| MoveTarget::New(name.clone()), |a| MoveTarget::To(a.0.clone()));
    ui.add_space(2.0);
    ui.spacing_mut().item_spacing.y = 0.0;
    // Same height while searching, so the dialog doesn't jump.
    let height = (ui.ctx().screen_rect().height() - 300.0).clamp(ROW * 2.0, ROW * 9.0).min(ROW * (list.len() + 1) as f32);
    egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(height).min_scrolled_height(height).show_rows(ui, ROW, rows, |ui, range| {
        for i in range {
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
            let label = shown.get(i).map_or_else(|| format!("Create \"{name}\""), |a| a.1.clone());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
            let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered() || resp.has_focus(), 0.1);
            let first = i == 0 && !name.is_empty();
            ui.painter().rect_filled(rect, 7.0, SURFACE2.gamma_multiply(if first { 1.0 } else { hover }));
            let (color, count) = match shown.get(i) {
                Some((None, _, n)) => (MUTED, Some(*n)),
                Some((_, _, n)) => (TEXT, Some(*n)),
                None => (ACCENT, None),
            };
            let g = one_line(ui.painter(), &label, 14.0, color, rect.width() - 76.0);
            ui.painter().galley(pos2(rect.left() + 10.0, rect.center().y - g.size().y / 2.0), g, color);
            if let Some(n) = count {
                ui.painter().text(rect.right_center() - vec2(14.0, 0.0), Align2::RIGHT_CENTER, n.to_string(), FontId::proportional(12.5), MUTED);
            }
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                picked = Some(target(i));
            }
        }
    });
    if enter && !name.is_empty() && rows > 0 {
        picked = Some(target(0));
    }
    picked
}

/// Unsorted first, then albums by name. `current`: the album (or Unsorted) to leave out.
fn album_list(s: &Session, current: Option<Option<&str>>) -> Vec<(Option<String>, String, usize)> {
    let idx = s.index.lock().unwrap();
    let mut counts: HashMap<Option<&str>, usize> = HashMap::new();
    for i in &idx.items {
        *counts.entry(i.album.as_deref().filter(|a| idx.album(a).is_some())).or_default() += 1;
    }
    let mut albums: Vec<&Album> = idx.albums.iter().collect();
    albums.sort_by(|a, b| super::data::natural_cmp(&a.name, &b.name));
    std::iter::once((None, "Unsorted".to_string()))
        .chain(albums.into_iter().map(|a| (Some(a.id.clone()), a.name.clone())))
        .filter(|(id, _)| current != Some(id.as_deref()))
        .map(|(id, name)| {
            let n = counts.get(&id.as_deref()).copied().unwrap_or(0);
            (id, name, n)
        })
        .collect()
}

fn folder_name(p: &std::path::Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
}
