//! Small UI helpers and formatters.

use super::*;

pub(super) const CARD_GAP: f32 = 18.0;
pub(super) const GRID_GAP: f32 = 6.0;

/// Album cards: (columns, width, cover height, total height).
pub(super) fn card_metrics(avail: f32) -> (usize, f32, f32, f32) {
    let cols = ((avail + CARD_GAP) / (220.0 + CARD_GAP)).floor().max(1.0) as usize;
    let w = ((avail - CARD_GAP * (cols as f32 - 1.0)) / cols as f32).floor();
    let cover_h = (w * 0.75).floor();
    (cols, w, cover_h, cover_h + 66.0)
}

/// Media grid: (columns, tile size).
pub(super) fn grid_metrics(avail: f32) -> (usize, f32) {
    let cols = ((avail + GRID_GAP) / (180.0 + GRID_GAP)).floor().max(1.0) as usize;
    (cols, ((avail - GRID_GAP * (cols as f32 - 1.0)) / cols as f32).floor())
}

/// Inline "+ Add tag" field with suggestions. Returns a tag to add.
pub(super) fn tag_input(ui: &mut egui::Ui, all_tags: &[String], existing: &[String], input: &mut String) -> Option<String> {
    let mut out = None;
    let r = ui.add(egui::TextEdit::singleline(input).hint_text("+ Add tag").desired_width(110.0).margin(Margin::symmetric(8, 5)));
    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
        out = normalize_tag(input).filter(|t| !existing.contains(t));
        input.clear();
        r.request_focus();
    }
    if let Some(prefix) = normalize_tag(input) {
        let picks: Vec<String> = all_tags.iter().filter(|t| t.starts_with(&prefix) && !existing.contains(t)).take(5).cloned().collect();
        for s in picks {
            if chip(ui, &format!("#{s}"), false).clicked() {
                out = Some(s);
                input.clear();
            }
        }
    }
    out
}

/// "+ Tag" menu: type a tag or pick an existing one.
pub(super) fn tag_menu(ui: &mut egui::Ui, label: &str, all_tags: &[String], existing: &[String], input: &mut String) -> Option<String> {
    let mut out = None;
    ui.menu_button(label, |ui| {
        ui.set_min_width(220.0);
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(input).hint_text("Tag").desired_width(140.0).margin(Margin::symmetric(8, 5)));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if !enter && !r.has_focus() && input.is_empty() {
                r.request_focus();
            }
            if (ui.add(primary("Add")).clicked() || enter) && normalize_tag(input).is_some() {
                out = normalize_tag(input);
                input.clear();
                ui.close_menu();
            }
        });
        let prefix = normalize_tag(input).unwrap_or_default();
        let picks: Vec<String> = all_tags.iter().filter(|t| t.starts_with(&prefix) && !existing.contains(t)).take(12).cloned().collect();
        if !picks.is_empty() {
            ui.separator();
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                for t in picks {
                    if ui.add(egui::Button::new(format!("#{t}")).frame(false)).clicked() {
                        out = Some(t);
                        input.clear();
                        ui.close_menu();
                    }
                }
            });
        }
    });
    out
}

/// Filter chip: 0 = off, 1 = must have, 2 = excluded.
pub(super) fn filter_chip(ui: &mut egui::Ui, tag: &str, state: u8) -> egui::Response {
    let text = RichText::new(format!("#{tag}")).size(13.0);
    let (text, fill) = match state {
        1 => (text.color(Color32::WHITE), ACCENT),
        2 => (text.color(Color32::from_rgb(255, 150, 160)).strikethrough(), Color32::from_rgb(78, 32, 40)),
        _ => (text.color(Color32::from_rgb(170, 195, 255)), ACCENT_SOFT),
    };
    ui.add(egui::Button::new(text).fill(fill).corner_radius(14.0).min_size(vec2(0.0, 26.0)))
}

/// "Move to…" menu: other albums, Unsorted, or a new album.
pub(super) fn move_menu(ui: &mut egui::Ui, albums: &[Album], current: Option<&str>, new_name: &mut String) -> Option<MoveTarget> {
    let mut out = None;
    ui.menu_button("Move to…", |ui| {
        ui.set_min_width(230.0);
        let mut sorted: Vec<&Album> = albums.iter().filter(|a| Some(a.id.as_str()) != current).collect();
        sorted.sort_by_key(|a| a.name.to_lowercase());
        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            for a in sorted {
                if ui.add(egui::Button::new(format!("{}  {}", icon::ALBUM, a.name)).frame(false)).clicked() {
                    out = Some(MoveTarget::To(Some(a.id.clone())));
                    ui.close_menu();
                }
            }
        });
        if current.is_some() && ui.add(egui::Button::new(RichText::new("Unsorted").color(MUTED)).frame(false)).clicked() {
            out = Some(MoveTarget::To(None));
            ui.close_menu();
        }
        ui.separator();
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(new_name).hint_text("New album").desired_width(140.0).margin(Margin::symmetric(8, 5)));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if (ui.add(primary("Create")).clicked() || enter) && !new_name.trim().is_empty() {
                out = Some(MoveTarget::New(std::mem::take(new_name)));
                ui.close_menu();
            }
        });
    });
    out
}

pub(super) fn auth_card(ctx: &egui::Context, heading: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::CentralPanel::default().frame(Frame::default().fill(BG)).show(ctx, |_ui| {});
    egui::Area::new(egui::Id::new("auth")).anchor(Align2::CENTER_CENTER, [0.0, -20.0]).show(ctx, |ui| {
        Frame::default()
            .fill(SURFACE)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(14.0)
            .inner_margin(Margin::same(28))
            .shadow(ui.visuals().window_shadow)
            .show(ui, |ui| {
                ui.set_width(380.0);
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::LOCK).size(22.0).color(ACCENT));
                    ui.label(RichText::new("DPersonal").size(22.0).strong());
                });
                ui.label(RichText::new(heading).color(MUTED));
                ui.add_space(10.0);
                add(ui);
            });
    });
}

pub(super) fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.add_space(2.0);
    ui.label(RichText::new(text).small().color(MUTED));
}

pub(super) fn section_label(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text.to_uppercase()).small().strong().color(MUTED));
    ui.add_space(2.0);
}

pub(super) fn password_field(ui: &mut egui::Ui, value: &mut String) -> egui::Response {
    ui.add(egui::TextEdit::singleline(value).password(true).desired_width(f32::INFINITY).margin(Margin::symmetric(10, 8)))
}

pub(super) fn password_hint(ui: &mut egui::Ui, value: &mut String, hint: &str) -> egui::Response {
    ui.add(egui::TextEdit::singleline(value).password(true).hint_text(hint).desired_width(f32::INFINITY).margin(Margin::symmetric(10, 7)))
}

pub(super) fn search_box(ui: &mut egui::Ui, value: &mut String, hint: &str, width: f32) -> egui::Response {
    ui.add(egui::TextEdit::singleline(value).hint_text(format!("{}  {hint}", icon::SEARCH)).desired_width(width).margin(Margin::symmetric(10, 6)))
}

pub(super) fn primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(Color32::WHITE).strong()).fill(ACCENT)
}

pub(super) fn danger(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(Color32::WHITE).strong()).fill(Color32::from_rgb(196, 64, 78))
}

pub(super) fn primary_wide(text: &str) -> egui::Button<'static> {
    primary(text).min_size(vec2(380.0, 38.0))
}

pub(super) fn link(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(ACCENT)).frame(false)
}

pub(super) fn icon_button(ui: &mut egui::Ui, glyph: &str, tip: &str) -> egui::Response {
    ui.add(egui::Button::new(RichText::new(glyph).size(16.0)).min_size(vec2(34.0, 30.0))).on_hover_text(tip)
}

pub(super) fn chip(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    let (fill, color) = if on { (ACCENT, Color32::WHITE) } else { (ACCENT_SOFT, Color32::from_rgb(170, 195, 255)) };
    ui.add(egui::Button::new(RichText::new(text).size(13.0).color(color)).fill(fill).corner_radius(14.0).min_size(vec2(0.0, 26.0)))
}

/// Segmented control; returns the newly picked value.
pub(super) fn segmented<T: PartialEq + Copy>(ui: &mut egui::Ui, current: T, options: &[(T, String)]) -> Option<T> {
    let mut picked = None;
    Frame::default().fill(SURFACE2).corner_radius(8.0).inner_margin(Margin::same(3)).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (value, label) in options {
                let on = *value == current;
                let (fill, color) = if on { (SURFACE3, Color32::WHITE) } else { (Color32::TRANSPARENT, MUTED) };
                let b = egui::Button::new(RichText::new(label).color(color)).fill(fill).corner_radius(6.0).min_size(vec2(0.0, 26.0));
                if ui.add(b).clicked() && !on {
                    picked = Some(*value);
                }
            }
        });
    });
    picked
}


pub(super) fn modal_backdrop(ctx: &egui::Context) {
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, egui::Id::new("backdrop")));
    painter.rect_filled(ctx.screen_rect(), 0.0, Color32::from_black_alpha(140));
}

/// Centered window without a title bar, over a dimmed backdrop.
pub(super) fn modal(ctx: &egui::Context, id: &str, width: f32, add: impl FnOnce(&mut egui::Ui)) {
    modal_backdrop(ctx);
    egui::Window::new(id)
        .id(egui::Id::new(id))
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .title_bar(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .fixed_size([width, 0.0])
        .frame(Frame::window(&ctx.style()).inner_margin(Margin::same(18)))
        .show(ctx, add);
}

pub(super) fn status_line(ui: &mut egui::Ui, busy: bool, msg: &str, ok: bool) {
    if !busy && msg.is_empty() {
        return;
    }
    ui.horizontal(|ui| {
        if busy {
            ui.spinner();
        }
        if !msg.is_empty() {
            ui.label(RichText::new(msg).color(if ok { OK } else { DANGER }));
        }
    });
}

pub(super) fn count_label(photos: usize, videos: usize) -> String {
    let p = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    match (photos, videos) {
        (0, 0) => "Empty".into(),
        (p_, 0) => p(p_, "photo", "photos"),
        (0, v) => p(v, "video", "videos"),
        (p_, v) => format!("{}  ·  {}", p(p_, "photo", "photos"), p(v, "video", "videos")),
    }
}

pub(super) fn autolock_label(m: u32) -> String {
    match m {
        0 => "Off".into(),
        60 => "1 hour".into(),
        m => format!("{m} min"),
    }
}

/// "Encrypting [=====     ] 45%  1.2 GB / 2.6 GB"
pub(super) fn progress_row(ui: &mut egui::Ui, label: &str, fraction: f32, text: String, fill: Color32) {
    ui.horizontal(|ui| {
        ui.add_sized([84.0, 22.0], egui::Label::new(RichText::new(label).color(MUTED).small()));
        let bar = egui::ProgressBar::new(fraction.clamp(0.0, 1.0))
            .desired_width(ui.available_width())
            .desired_height(22.0)
            .fill(fill)
            .text(RichText::new(text).color(Color32::WHITE).size(12.5));
        ui.add(bar);
    });
}

pub(super) fn fmt_eta(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else {
        format!("{}h {:02}m", s / 3600, s / 60 % 60)
    }
}

pub(super) fn fmt_time(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

pub(super) fn fmt_size(n: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", units[i])
    }
}

pub(super) fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let t: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{t}…")
    }
}
