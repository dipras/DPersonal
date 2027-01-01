//! Small UI helpers and formatters.

use super::*;

pub(super) const CARD_GAP: f32 = 18.0;
pub(super) const GRID_GAP: f32 = 6.0;

/// Album cards: (columns, width, cover height, total height).
pub(super) fn card_metrics(avail: f32) -> (usize, f32, f32, f32) {
    let cols = ((avail + CARD_GAP) / (220.0 + CARD_GAP)).floor().max(1.0) as usize;
    let w = ((avail - CARD_GAP * (cols as f32 - 1.0)) / cols as f32).floor();
    let cover_h = (w * 0.75).floor();
    (cols, w, cover_h, cover_h + 46.0)
}

/// Media grid: (columns, tile size).
pub(super) fn grid_metrics(avail: f32) -> (usize, f32) {
    let cols = ((avail + GRID_GAP) / (180.0 + GRID_GAP)).floor().max(1.0) as usize;
    (cols, ((avail - GRID_GAP * (cols as f32 - 1.0)) / cols as f32).floor())
}

// ------------------------------------------------------------ list view

/// Space between list rows.
pub(super) const ROW_GAP: f32 = 2.0;
pub(super) const MEDIA_ROW_H: f32 = 56.0;
pub(super) const ALBUM_ROW_H: f32 = 64.0;
pub(super) const GAME_ROW_H: f32 = 72.0;
/// Right-aligned columns of a row.
const SIZE_COL: f32 = 84.0;
const DATE_COL: f32 = 100.0;

/// Which columns a list row of this width has room for: (size, date). The name keeps the rest, and the second
/// line under it says the same things in words.
pub(super) fn list_columns(avail: f32) -> (bool, bool) {
    (avail >= 480.0, avail >= 600.0)
}

/// Width taken by the columns at the right of a row, with the gap before them.
pub(super) fn columns_width((size, date): (bool, bool)) -> f32 {
    let w = if size { SIZE_COL } else { 0.0 } + if date { DATE_COL } else { 0.0 };
    if w > 0.0 {
        w + 12.0
    } else {
        0.0
    }
}

/// Paints the size and date columns at the right edge of `rect` (right-aligned, centred on the row).
pub(super) fn paint_columns(painter: &egui::Painter, rect: Rect, cols: (bool, bool), size: &str, date: &str) {
    let mut right = rect.right() - 12.0;
    for (on, w, text) in [(cols.1, DATE_COL, date), (cols.0, SIZE_COL, size)] {
        if !on {
            continue;
        }
        let g = painter.layout_no_wrap(text.to_string(), FontId::proportional(12.5), MUTED);
        painter.galley(pos2(right - g.size().x, rect.center().y - g.size().y / 2.0), g, MUTED);
        right -= w;
    }
}

/// Grid | list switch for a toolbar that fills from the right (the list button is added first so it ends up
/// second). Returns a newly picked mode.
pub(super) fn view_toggle(ui: &mut egui::Ui, now: crate::config::ViewMode) -> Option<crate::config::ViewMode> {
    use crate::config::ViewMode::{Grid, List};
    let mut picked = None;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for (mode, ico, tip) in [(List, Ico::List, "List: size, date and length next to each name"), (Grid, Ico::Grid, "Grid: pictures only")] {
            let on = mode == now;
            let r = ui.add(egui::Button::new("").min_size(vec2(30.0, 30.0)).fill(if on { SURFACE2 } else { Color32::TRANSPARENT }));
            paint_icon(ui.painter(), ico, r.rect.center(), 14.0, if on || r.hovered() { TEXT } else { MUTED });
            if r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip).clicked() && !on {
                picked = Some(mode);
            }
        }
    });
    picked
}

/// Local calendar date of a Unix time: (year, month 1-12, day).
fn local_date(ts: u64) -> Option<(i32, u8, u8)> {
    local_time(ts).map(|(y, m, d, _, _)| (y, m, d))
}

/// Local date and time of a Unix time: (year, month 1-12, day, hour, minute).
fn local_time(ts: u64) -> Option<(i32, u8, u8, u8, u8)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::Time::SystemTimeToTzSpecificLocalTime;
        let t = time::OffsetDateTime::from_unix_timestamp(i64::try_from(ts).ok()?).ok()?;
        let utc = SYSTEMTIME {
            wYear: u16::try_from(t.year()).ok()?,
            wMonth: u8::from(t.month()).into(),
            wDayOfWeek: 0,
            wDay: t.day().into(),
            wHour: t.hour().into(),
            wMinute: t.minute().into(),
            wSecond: t.second().into(),
            wMilliseconds: 0,
        };
        // SAFETY: both pointers are to live SYSTEMTIMEs; a null zone means the current one.
        let mut local: SYSTEMTIME = unsafe { std::mem::zeroed() };
        let ok = unsafe { SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) };
        (ok != 0).then(|| (i32::from(local.wYear), local.wMonth as u8, local.wDay as u8, local.wHour as u8, local.wMinute as u8))
    }
    #[cfg(not(windows))]
    {
        let t = libc::time_t::try_from(ts).ok()?;
        // SAFETY: `tm` is plain data, and localtime_r only writes to it.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
            return None;
        }
        Some((tm.tm_year + 1900, (tm.tm_mon + 1) as u8, tm.tm_mday as u8, tm.tm_hour as u8, tm.tm_min as u8))
    }
}

pub(super) fn format_date(y: i32, m: u8, d: u8) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!("{d} {} {y}", MONTHS[usize::from(m.clamp(1, 12)) - 1])
}

/// "12 Mar 2026" in the computer's time zone; empty for 0 (no date known).
pub(super) fn fmt_date(ts: u64) -> String {
    if ts == 0 {
        return String::new();
    }
    local_date(ts).map(|(y, m, d)| format_date(y, m, d)).unwrap_or_default()
}

/// "12 Mar 2026, 14:05" in the computer's time zone; empty for 0 (no date known).
pub(super) fn fmt_datetime(ts: u64) -> String {
    if ts == 0 {
        return String::new();
    }
    local_time(ts).map(|(y, m, d, h, min)| format!("{}, {h:02}:{min:02}", format_date(y, m, d))).unwrap_or_default()
}

/// The date a list shows for an item: the one it is sorted by (added to the library, or the file's own date).
pub(super) fn item_date(it: &Item, by: crate::config::SortBy) -> u64 {
    match by {
        crate::config::SortBy::Added => it.added,
        _ => it.modified,
    }
}

/// Second line of a media row: "Video · 1080p · 4:32", "Photo · 4032 × 3024", then its own tags.
pub(super) fn media_detail(it: &Item) -> String {
    let info = it.media.as_ref().filter(|m| m.w > 0);
    let mut parts: Vec<String> = Vec::new();
    match it.kind {
        Kind::Video => {
            parts.push("Video".into());
            if let Some(m) = info {
                parts.extend(m.label().map(str::to_string));
                if m.dur > 0.0 {
                    parts.push(fmt_time(f64::from(m.dur)));
                }
            }
        }
        Kind::Image => {
            parts.push("Photo".into());
            if let Some(m) = info {
                parts.push(format!("{} × {}", m.w, m.h));
            }
        }
    }
    parts.extend(it.tags.iter().map(|t| format!("#{t}")));
    parts.join("  ·  ")
}

/// Add-tag icon that unfolds into a field with suggestions. Returns a tag to add.
pub(super) fn tag_input(ui: &mut egui::Ui, all_tags: &[String], existing: &[String], input: &mut String) -> Option<String> {
    let mut out = None;
    let r = fold_field(ui, "tag", Ico::Plus, "Add tag", input, "Add tag", 110.0, false)?;
    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
        out = normalize_tag(input).filter(|t| !existing.contains(t));
        input.clear();
        r.request_focus();
    }
    if let Some(prefix) = normalize_tag(input) {
        let picks: Vec<String> = search_tags(all_tags.iter().filter(|t| !existing.contains(t)), &prefix).into_iter().take(5).cloned().collect();
        for s in picks {
            if chip(ui, &format!("#{s}")).clicked() {
                out = Some(s);
                input.clear();
            }
        }
    }
    out
}

/// "+ Tag" menu: type a tag or pick an existing one.
pub(super) fn tag_menu(ui: &mut egui::Ui, label: &str, all_tags: &[String], existing: &[String], input: &mut String) -> Option<String> {
    ui.menu_button(label, |ui| tag_picker(ui, all_tags, existing, input)).inner.flatten()
}

/// Tag field plus the tags to pick from; the contents of the "Add tag" menu.
pub(super) fn tag_picker(ui: &mut egui::Ui, all_tags: &[String], existing: &[String], input: &mut String) -> Option<String> {
    let mut out = None;
    {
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
        let picks: Vec<String> = search_tags(all_tags.iter().filter(|t| !existing.contains(t)), &prefix).into_iter().take(200).cloned().collect();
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
    }
    out
}

/// Centered form on the bare background.
pub(super) fn auth_card(ctx: &egui::Context, heading: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::CentralPanel::default().frame(Frame::default().fill(BG)).show(ctx, |_ui| {});
    let t = appear(ctx, "auth", 0.35);
    egui::Area::new(egui::Id::new("auth")).anchor(Align2::CENTER_CENTER, [0.0, -20.0 + 12.0 * (1.0 - t)]).show(ctx, |ui| {
        ui.set_opacity(t);
        ui.set_width(340.0);
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("DPersonal").size(24.0).strong());
            ui.label(RichText::new(heading).color(MUTED));
        });
        ui.add_space(18.0);
        add(ui);
    });
}

pub(super) fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.add_space(2.0);
    ui.label(RichText::new(text).small().color(MUTED));
}

pub(super) fn section_label(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(13.0).color(MUTED));
    ui.add_space(2.0);
}

pub(super) fn password_hint(ui: &mut egui::Ui, value: &mut String, hint: &str) -> egui::Response {
    ui.add(egui::TextEdit::singleline(value).password(true).hint_text(hint).desired_width(f32::INFINITY).margin(Margin::symmetric(10, 7)))
}

pub(super) fn search_box(ui: &mut egui::Ui, value: &mut String, hint: &str, width: f32) -> egui::Response {
    let r = ui.add(egui::TextEdit::singleline(value).hint_text(hint).desired_width(width).margin(Margin { left: 30, right: 10, top: 6, bottom: 6 }));
    let color = if r.has_focus() { TEXT } else { MUTED };
    paint_icon(ui.painter(), Ico::Search, pos2(r.rect.left() - 15.0, r.rect.center().y), 14.0, color);
    r
}

pub(super) fn primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(Color32::WHITE).strong()).fill(ACCENT)
}

pub(super) fn danger(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(Color32::WHITE).strong()).fill(Color32::from_rgb(196, 64, 78))
}

pub(super) fn link(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(ACCENT)).frame(false)
}

pub(super) fn icon_button(ui: &mut egui::Ui, glyph: &str, tip: &str) -> egui::Response {
    ui.add(egui::Button::new(RichText::new(glyph).size(16.0)).min_size(vec2(34.0, 30.0))).on_hover_text(tip)
}

pub(super) fn chip(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(egui::Button::new(RichText::new(text).size(13.0).color(TEXT)).fill(SURFACE2).corner_radius(13.0).min_size(vec2(0.0, 26.0)))
}

/// Segmented control; the highlight slides to the picked value. Returns the newly picked value.
pub(super) fn segmented<T: PartialEq + Copy>(ui: &mut egui::Ui, current: T, options: &[(T, String)]) -> Option<T> {
    segmented_at(ui, current, options).0
}

/// `segmented`, and where the highlight is drawn together with the picked button (None when nothing is picked).
fn segmented_at<T: PartialEq + Copy>(ui: &mut egui::Ui, current: T, options: &[(T, String)]) -> (Option<T>, Option<(Rect, Rect)>) {
    let mut picked = None;
    let mut placed = None;
    // `ui.id()` is the same for every `ui.horizontal` of a panel. Two controls on a page (the tabs and All / Any)
    // would animate each other's highlight and never settle, so the options tell them apart.
    let id = ui.id().with(("segmented", options.iter().map(|(_, label)| label.as_str()).collect::<Vec<_>>()));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let w = &mut ui.visuals_mut().widgets;
        for v in [&mut w.hovered, &mut w.active] {
            v.weak_bg_fill = Color32::TRANSPARENT; // the highlight is the only box
        }
        let highlight = ui.painter().add(egui::Shape::Noop);
        let (mut left, mut on_rect) = (None, None);
        for (value, label) in options {
            let on = *value == current;
            let text = RichText::new(label).color(if on { Color32::WHITE } else { MUTED });
            let r = ui.add(egui::Button::new(text)).on_hover_cursor(egui::CursorIcon::PointingHand);
            left.get_or_insert(r.rect.left());
            if on {
                on_rect = Some(r.rect);
            } else if r.clicked() {
                picked = Some(*value);
            }
        }
        if let (Some(l), Some(r)) = (left, on_rect) {
            // Relative to the control, so resizing the window doesn't animate.
            let x = l + ui.ctx().animate_value_with_time(id.with("x"), r.left() - l, 0.16);
            let w = ui.ctx().animate_value_with_time(id.with("w"), r.width(), 0.16);
            let rect = Rect::from_min_size(pos2(x, r.top() + 1.0), vec2(w, r.height() - 2.0));
            ui.painter().set(highlight, egui::Shape::rect_filled(rect, 7.0, SURFACE2));
            placed = Some((rect, r));
        }
    });
    (picked, placed)
}

/// Sort button with its menu of `orders` (by, descending, label); `now` is ticked. Returns a newly picked order.
pub(super) fn sort_menu<T: PartialEq + Copy>(ui: &mut egui::Ui, orders: &[(T, bool, &str)], now: (T, bool)) -> Option<(T, bool)> {
    let label = orders.iter().find(|o| (o.0, o.1) == now).map_or("Sort", |o| o.2);
    let mut picked = None;
    let r = egui::menu::menu_custom_button(ui, egui::Button::new("").min_size(vec2(34.0, 30.0)), |ui| {
        ui.set_min_width(150.0);
        for &(by, desc, text) in orders {
            if ui.selectable_label((by, desc) == now, text).clicked() {
                picked = Some((by, desc));
                ui.close_menu();
            }
        }
    })
    .response;
    paint_icon(ui.painter(), Ico::Sort, r.rect.center(), 15.0, ui.style().interact(&r).fg_stroke.color);
    r.on_hover_text(format!("Sort: {label}"));
    picked.filter(|p| *p != now)
}

/// Centered window over a dimmed page.
pub(super) fn modal(ctx: &egui::Context, id: &str, width: f32, add: impl FnOnce(&mut egui::Ui)) {
    let t = appear(ctx, ("backdrop", id), 0.18);
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, egui::Id::new("backdrop")));
    painter.rect_filled(ctx.screen_rect(), 0.0, Color32::from_black_alpha((150.0 * t) as u8));
    egui::Window::new(id)
        .id(egui::Id::new(id))
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .title_bar(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 10.0 * (1.0 - t)])
        .fixed_size([width, 0.0])
        .frame(Frame::window(&ctx.style()).inner_margin(Margin::same(20)))
        .show(ctx, add);
}

pub(super) fn modal_title(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(16.0).strong());
    ui.add_space(4.0);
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
            // Wrapped: a side-by-side layout would otherwise stretch the window to fit a long error.
            ui.add(egui::Label::new(RichText::new(msg).color(if ok { OK } else { DANGER })).wrap());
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

/// Hairline progress along the top of `rect`. None: working, but nothing to measure yet.
pub(super) fn progress_line(ui: &egui::Ui, rect: Rect, fraction: Option<f32>, color: Color32) {
    let line = Rect::from_min_size(rect.min, vec2(rect.width(), 2.0));
    let p = ui.ctx().layer_painter(ui.layer_id());
    p.rect_filled(line, 0.0, SURFACE2);
    let (from, to) = match fraction {
        Some(f) => (0.0, ui.ctx().animate_value_with_time(egui::Id::new("progress_line"), f.clamp(0.0, 1.0), 0.25)),
        None => {
            ui.ctx().request_repaint();
            let x = (ui.input(|i| i.time) * 0.8).fract() as f32 * 1.3 - 0.3;
            (x.max(0.0), (x + 0.3).min(1.0))
        }
    };
    let at = |f: f32| line.left() + line.width() * f;
    p.rect_filled(Rect::from_min_max(pos2(at(from), line.top()), pos2(at(to), line.bottom())), 0.0, color);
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

/// "3.1 MB (3,254,780 bytes)": the size as people read it and to the byte. Under a KB just "812 bytes".
pub(super) fn fmt_size_exact(n: u64) -> String {
    let digits = n.to_string();
    let mut bytes = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            bytes.push(',');
        }
        bytes.push(c);
    }
    match n {
        1 => "1 byte".to_string(),
        0..=1023 => format!("{bytes} bytes"),
        _ => format!("{} ({bytes} bytes)", fmt_size(n)),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The tabs and All / Any as they sit in the top bar of the albums home. Each returns (highlight, picked button).
    fn bar(ctx: &egui::Context, time: f64, tab: u8, all: u8) -> ((Rect, Rect), (Rect, Rect)) {
        let raw = egui::RawInput { time: Some(time), screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 200.0))), ..Default::default() };
        let tabs = [(0u8, "Library".to_string()), (1, "Private".to_string()), (2, "Games".to_string())];
        let any = [(1u8, "All".to_string()), (0, "Any".to_string())];
        let (mut a, mut b) = (None, None);
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| a = segmented_at(ui, tab, &tabs).1);
                ui.horizontal_wrapped(|ui| b = segmented_at(ui, all, &any).1);
            });
        });
        (a.unwrap(), b.unwrap())
    }

    fn settled(ctx: &egui::Context, from: f64, tab: u8, all: u8) -> ((Rect, Rect), (Rect, Rect)) {
        let mut out = None;
        for i in 0..40 {
            out = Some(bar(ctx, from + i as f64 * 0.05, tab, all));
        }
        out.unwrap()
    }

    fn assert_on(what: &str, (highlight, button): (Rect, Rect)) {
        assert!((highlight.left() - button.left()).abs() < 0.5, "{what}: highlight at {highlight:?}, button at {button:?}");
        assert!((highlight.width() - button.width()).abs() < 0.5, "{what}: highlight at {highlight:?}, button at {button:?}");
    }

    /// One frame of the grid | list switch in a toolbar filling from the right. Returns what it picked and where its buttons are.
    fn toggle_frame(ctx: &egui::Context, now: crate::config::ViewMode, events: Vec<egui::Event>) -> (Option<crate::config::ViewMode>, Rect) {
        let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 120.0))), events, ..Default::default() };
        let mut out = (None, Rect::NOTHING);
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    out.0 = view_toggle(ui, now);
                    out.1 = ui.min_rect();
                });
            });
        });
        out
    }

    #[test]
    fn view_toggle_picks_the_other_mode_and_ignores_the_current_one() {
        use crate::config::ViewMode::{Grid, List};
        let ctx = egui::Context::default();
        let (_, span) = toggle_frame(&ctx, Grid, vec![]);
        assert!(span.width() > 60.0, "{span:?}");
        // Added list first, so it is the right-hand button; the grid button is the one before it.
        let (list_at, grid_at) = (pos2(span.right() - 15.0, span.center().y), pos2(span.right() - 47.0, span.center().y));

        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let click = |now, pos| {
            let ctx = egui::Context::default();
            toggle_frame(&ctx, now, vec![egui::Event::PointerMoved(pos)]);
            toggle_frame(&ctx, now, vec![button(pos, true)]);
            toggle_frame(&ctx, now, vec![button(pos, false)]).0
        };
        assert_eq!(click(Grid, list_at), Some(List));
        assert_eq!(click(List, grid_at), Some(Grid));
        // The mode already shown is not "picked" again.
        assert_eq!(click(Grid, grid_at), None);
        assert_eq!(click(List, list_at), None);
    }

    #[test]
    fn list_rows_drop_columns_before_the_name_gets_cramped() {
        assert_eq!(list_columns(300.0), (false, false));
        assert_eq!(list_columns(480.0), (true, false));
        assert_eq!(list_columns(700.0), (true, true));
        assert_eq!(columns_width((false, false)), 0.0);
        assert!(columns_width((true, true)) > columns_width((true, false)));
        assert!(columns_width((true, false)) > 0.0);
    }

    #[test]
    fn dates_read_day_month_year_and_stay_within_a_day_of_utc() {
        assert_eq!(format_date(2026, 3, 5), "5 Mar 2026");
        assert_eq!(format_date(1999, 12, 31), "31 Dec 1999");
        assert_eq!(fmt_date(0), "", "no date known");

        // The local date can only differ from the UTC one by the time zone.
        let ts = 1_773_000_000u64;
        let (y, m, d) = local_date(ts).expect("a local date");
        let local = time::Date::from_calendar_date(y, time::Month::try_from(m).unwrap(), d).unwrap();
        let utc = time::OffsetDateTime::from_unix_timestamp(ts as i64).unwrap().date();
        assert!((local - utc).whole_days().abs() <= 1, "{local} vs {utc}");
    }

    #[test]
    fn sizes_come_with_the_exact_byte_count_and_times_with_the_clock() {
        for (n, want) in [
            (0, "0 bytes"),
            (1, "1 byte"),
            (812, "812 bytes"),
            (1023, "1,023 bytes"),
            (1024, "1.0 KB (1,024 bytes)"),
            (3_254_780, "3.1 MB (3,254,780 bytes)"),
            (1_000_000_000_000, "931.3 GB (1,000,000,000,000 bytes)"),
        ] {
            assert_eq!(fmt_size_exact(n), want);
        }

        assert_eq!(fmt_datetime(0), "", "no date known");
        // The same moment, read in the local zone: a whole number of quarter hours from UTC.
        let ts = 1_773_000_000u64;
        let (_, _, _, h, min) = local_time(ts).expect("a local time");
        let utc = time::OffsetDateTime::from_unix_timestamp(ts as i64).unwrap();
        let apart = (i32::from(h) * 60 + i32::from(min)) - (i32::from(utc.hour()) * 60 + i32::from(utc.minute()));
        assert_eq!(apart.rem_euclid(15), 0, "{h}:{min} against {}:{}", utc.hour(), utc.minute());
        let text = fmt_datetime(ts);
        assert!(text.ends_with(&format!(", {h:02}:{min:02}")) && text.contains("2026"), "{text}");
    }

    fn item(json: &str) -> Item {
        let base = r#""id":"a","name":"x","mime":"","size":1,"added":10,"modified":20,"sha256":"""#;
        serde_json::from_str(&format!("{{{base},{json}}}")).unwrap()
    }

    #[test]
    fn media_rows_say_what_the_file_is_and_dates_follow_the_sort() {
        // Not looked at yet: only the kind.
        assert_eq!(media_detail(&item(r#""kind":"video""#)), "Video");
        assert_eq!(media_detail(&item(r#""kind":"image""#)), "Photo");
        let video = item(r#""kind":"video","media":{"w":1920,"h":1080,"dur":272.4}"#);
        assert_eq!(media_detail(&video), "Video  ·  1080p  ·  4:32");
        let photo = item(r#""kind":"image","media":{"w":4032,"h":3024},"tags":["beach","sun"]"#);
        assert_eq!(media_detail(&photo), "Photo  ·  4032 × 3024  ·  #beach  ·  #sun");
        // Looked at, but unreadable (w == 0): treated as unknown.
        assert_eq!(media_detail(&item(r#""kind":"video","media":{"w":0,"h":0}"#)), "Video");

        use crate::config::SortBy::{Added, Date, Name};
        assert_eq!((item_date(&video, Added), item_date(&video, Date), item_date(&video, Name)), (10, 20, 20));
    }

    #[test]
    fn two_controls_in_one_panel_keep_their_own_highlight() {
        let ctx = egui::Context::default();
        let (tabs, any) = settled(&ctx, 0.0, 0, 0);
        assert_on("tabs", tabs);
        assert_on("all/any", any);

        // Picking another value slides each to its new button, and they stay apart.
        let (tabs, any) = settled(&ctx, 10.0, 2, 1);
        assert_on("tabs after a pick", tabs);
        assert_on("all/any after a pick", any);
    }
}
