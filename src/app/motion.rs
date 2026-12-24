//! Small animations and drawn icons. Everything is short, and repaints only while something moves.

use super::*;

/// Fast start, soft landing.
pub(super) fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// Seconds since `id` came on screen. Starts over when it was not drawn in the previous frame.
pub(super) fn on_screen(ctx: &egui::Context, id: impl std::hash::Hash) -> f64 {
    let id = egui::Id::new(id);
    let (now, frame) = (ctx.input(|i| i.time), ctx.cumulative_pass_nr());
    let start = ctx.data_mut(|d| {
        let (start, _) = d.get_temp::<(f64, u64)>(id).filter(|(_, last)| frame <= last + 2).unwrap_or((now, frame));
        d.insert_temp(id, (start, frame));
        start
    });
    now - start
}

/// 0 → 1 while something appears.
pub(super) fn appear(ctx: &egui::Context, id: impl std::hash::Hash, secs: f64) -> f32 {
    let t = on_screen(ctx, id) / secs;
    if t < 1.0 {
        ctx.request_repaint();
    }
    ease(t as f32)
}

/// 0 → 1 since `at`.
pub(super) fn fade_since(ctx: &egui::Context, at: Instant, secs: f32) -> f32 {
    let t = at.elapsed().as_secs_f32() / secs;
    if t < 1.0 {
        ctx.request_repaint();
    }
    ease(t)
}

pub(super) fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t)
}

/// Icons drawn as lines: the font's versions sit crooked or look different on every system.
#[derive(Clone, Copy)]
pub(super) enum Ico {
    Lock,
    Search,
    Plus,
    Trash,
    Sort,
    Grid,
    List,
}

pub(super) fn paint_icon(p: &egui::Painter, ico: Ico, c: egui::Pos2, size: f32, color: Color32) {
    let s = size;
    let line = Stroke::new((s * 0.1).max(1.4), color);
    match ico {
        Ico::Lock => {
            p.rect_filled(Rect::from_center_size(c + vec2(0.0, 0.17 * s), vec2(0.76 * s, 0.56 * s)), 0.13 * s, color);
            let (r, top) = (0.23 * s, c.y - 0.2 * s);
            let mut pts = vec![pos2(c.x - r, c.y)];
            pts.extend((0..=12).map(|i| {
                let a = std::f32::consts::PI * (1.0 + i as f32 / 12.0);
                pos2(c.x + r * a.cos(), top + r * a.sin())
            }));
            pts.push(pos2(c.x + r, c.y));
            p.add(egui::Shape::line(pts, line));
        }
        Ico::Search => {
            let (o, r) = (c - vec2(0.09 * s, 0.09 * s), 0.31 * s);
            p.circle_stroke(o, r, line);
            let d = r * std::f32::consts::FRAC_1_SQRT_2;
            p.line_segment([o + vec2(d, d), c + vec2(0.42 * s, 0.42 * s)], line);
        }
        Ico::Trash => {
            let at = |x: f32, y: f32| c + vec2(x * s, y * s);
            p.line_segment([at(-0.4, -0.26), at(0.4, -0.26)], line);
            p.add(egui::Shape::line(vec![at(-0.14, -0.26), at(-0.14, -0.42), at(0.14, -0.42), at(0.14, -0.26)], line));
            p.add(egui::Shape::line(vec![at(-0.29, -0.26), at(-0.24, 0.42), at(0.24, 0.42), at(0.29, -0.26)], line));
        }
        Ico::Sort => {
            for (i, w) in [0.42, 0.27, 0.12].into_iter().enumerate() {
                let y = (i as f32 - 1.0) * 0.28 * s;
                p.line_segment([c + vec2(-0.42 * s, y), c + vec2((2.0 * w - 0.42) * s, y)], line);
            }
        }
        Ico::Grid => {
            // Four squares.
            for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                p.rect_filled(Rect::from_center_size(c + vec2(x * 0.22 * s, y * 0.22 * s), vec2(0.36 * s, 0.36 * s)), 0.06 * s, color);
            }
        }
        Ico::List => {
            // Three rows, each a dot and a line.
            for i in -1..=1 {
                let y = i as f32 * 0.3 * s;
                p.circle_filled(c + vec2(-0.38 * s, y), 0.07 * s, color);
                p.line_segment([c + vec2(-0.2 * s, y), c + vec2(0.42 * s, y)], line);
            }
        }
        Ico::Plus => {
            p.line_segment([c - vec2(0.36 * s, 0.0), c + vec2(0.36 * s, 0.0)], line);
            p.line_segment([c - vec2(0.0, 0.36 * s), c + vec2(0.0, 0.36 * s)], line);
        }
    }
}

/// A chevron that turns from pointing right (`open` 0) to pointing down (`open` 1).
pub(super) fn paint_chevron(p: &egui::Painter, c: egui::Pos2, size: f32, open: f32, color: Color32) {
    let a = open.clamp(0.0, 1.0) * std::f32::consts::FRAC_PI_2;
    let (sin, cos) = a.sin_cos();
    let at = |x: f32, y: f32| c + vec2((x * cos - y * sin) * size, (x * sin + y * cos) * size);
    let line = Stroke::new((size * 0.14).max(1.4), color);
    p.add(egui::Shape::line(vec![at(-0.2, -0.34), at(0.16, 0.0), at(-0.2, 0.34)], line));
}

/// A section title that folds what is below it: chevron and text, brighter under the pointer. `open` is how far
/// the section is unfolded now (0..1, animated by the caller). Click it to fold or unfold.
pub(super) fn collapse_label(ui: &mut egui::Ui, text: &str, open: f32, tip: &str) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(13.0), Color32::PLACEHOLDER);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 28.0, galley.size().y.max(18.0) + 4.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
    let color = if resp.hovered() { TEXT } else { MUTED };
    paint_chevron(ui.painter(), pos2(rect.left() + 8.0, rect.center().y), 12.0, open, color);
    ui.painter().galley(pos2(rect.left() + 22.0, rect.center().y - galley.size().y / 2.0), galley, color);
    resp
}

/// Square button with a drawn icon.
pub(super) fn ico_button(ui: &mut egui::Ui, ico: Ico, tip: &str) -> egui::Response {
    let r = ui.add(egui::Button::new("").min_size(vec2(34.0, 30.0)));
    paint_icon(ui.painter(), ico, r.rect.center(), 15.0, ui.style().interact(&r).fg_stroke.color);
    r.on_hover_text(tip)
}

/// A text field that is only an icon until it is used. A click (or `open_now`) unfolds it; it folds
/// again when left empty, and Esc clears it. None while folded.
pub(super) fn fold_field(ui: &mut egui::Ui, id: &str, ico: Ico, tip: &str, value: &mut String, hint: &str, width: f32, open_now: bool) -> Option<egui::Response> {
    #[derive(Clone, Copy, PartialEq)]
    enum Fold {
        Closed,
        /// Takes the focus when first drawn.
        Opening,
        Open,
    }
    const PAD: f32 = 40.0; // icon and margins
    const ICON: f32 = 34.0;
    let id = egui::Id::new(("fold", id));
    let mut state = ui.data(|d| d.get_temp::<Fold>(id)).unwrap_or(Fold::Closed);
    if open_now {
        state = Fold::Opening;
    } else if state == Fold::Closed && !value.is_empty() {
        state = Fold::Open;
    }
    let t = ease(ui.ctx().animate_bool_with_time(id.with("t"), state != Fold::Closed, 0.18));
    let full = width.min(ui.available_width() - PAD).max(80.0) + PAD;
    let inner = egui::lerp(ICON..=full, t) - PAD;
    let mut out = None;
    if state == Fold::Closed && inner < 20.0 {
        if ico_button(ui, ico, tip).clicked() {
            state = Fold::Opening;
            ui.ctx().request_repaint();
        }
    } else {
        let edit = egui::TextEdit::singleline(value).id(id.with("edit")).hint_text(hint).desired_width(inner.max(1.0));
        let mut r = ui.add(edit.margin(Margin { left: 30, right: 10, top: 6, bottom: 6 }));
        paint_icon(ui.painter(), ico, pos2(r.rect.left() - 15.0, r.rect.center().y), 14.0, if r.has_focus() { TEXT } else { MUTED });
        if state == Fold::Opening {
            r.request_focus();
            state = Fold::Open;
        } else if state == Fold::Open {
            // Consumed: Esc here must not also leave the page.
            if r.lost_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) && !value.is_empty() {
                value.clear();
                r.mark_changed();
            }
            if !r.has_focus() && value.is_empty() {
                state = Fold::Closed;
            }
        }
        out = Some(r);
    }
    ui.data_mut(|d| d.insert_temp(id, state));
    out
}

/// "←" whose arrow, not its box, lines up with the page.
pub(super) fn back_button(ui: &mut egui::Ui, tip: &str) -> egui::Response {
    ui.scope(|ui| {
        ui.spacing_mut().button_padding.x = 0.0;
        ui.add(egui::Button::new(RichText::new(icon::BACK).size(16.0)).min_size(vec2(22.0, 30.0)))
    })
    .inner
    .on_hover_text(tip)
}

/// The one main action of a form: full width, icon and text centered. Shows a spinner while busy.
pub(super) fn wide_button(ui: &mut egui::Ui, ico: Option<Ico>, text: &str, busy: bool) -> egui::Response {
    let sense = if busy { Sense::hover() } else { Sense::click() };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), sense);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, !busy, text));
    let hover = ui.ctx().animate_bool_with_time(resp.id, !busy && (resp.hovered() || resp.has_focus()), 0.12);
    let mut fill = mix(ACCENT, mix(ACCENT, Color32::WHITE, 0.16), hover);
    if busy {
        fill = mix(ACCENT, SURFACE, 0.5);
    }
    let down = if resp.is_pointer_button_down_on() { 1.0 } else { 0.0 };
    ui.painter().rect_filled(rect.shrink(down), 9.0, fill);
    let text = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(14.5), Color32::WHITE);
    let icon_w = if ico.is_some() || busy { 24.0 } else { 0.0 };
    let x = rect.center().x - (icon_w + text.size().x) / 2.0;
    let at = pos2(x + 8.0, rect.center().y);
    if busy {
        egui::Spinner::new().size(15.0).color(Color32::WHITE).paint_at(ui, Rect::from_center_size(at, vec2(15.0, 15.0)));
    } else if let Some(i) = ico {
        paint_icon(ui.painter(), i, at, 15.0, Color32::WHITE);
    }
    ui.painter().galley(pos2(x + icon_w, rect.center().y - text.size().y / 2.0), text, Color32::WHITE);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// On/off switch.
pub(super) fn switch(ui: &mut egui::Ui, on: &mut bool, name: &str) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(36.0, 20.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *on, name));
    let t = ui.ctx().animate_bool_with_time(resp.id, *on, 0.14);
    ui.painter().rect_filled(rect, 10.0, mix(SURFACE3, ACCENT, t));
    if resp.has_focus() {
        ui.painter().rect_stroke(rect, 10.0, Stroke::new(1.0_f32, Color32::WHITE), egui::StrokeKind::Outside);
    }
    ui.painter().circle_filled(pos2(egui::lerp(rect.left() + 10.0..=rect.right() - 10.0, t), rect.center().y), 7.0, mix(MUTED, Color32::WHITE, t));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Text on one line, cut with "…" at `width`.
pub(super) fn one_line(p: &egui::Painter, text: &str, size: f32, color: Color32, width: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), FontId::proportional(size), color);
    job.wrap = egui::text::TextWrapping { max_width: width, max_rows: 1, break_anywhere: true, ..Default::default() };
    p.layout_job(job)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One frame with only the section title in it; returns whether it was clicked and where it is.
    fn frame(ctx: &egui::Context, events: Vec<egui::Event>) -> (bool, Rect) {
        let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 200.0))), events, ..Default::default() };
        let mut out = (false, Rect::NOTHING);
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let r = collapse_label(ui, "Continue watching", 1.0, "Hide");
                out = (r.clicked(), r.rect);
            });
        });
        out
    }

    #[test]
    fn collapse_label_reports_a_click_on_it_and_only_there() {
        let ctx = egui::Context::default();
        let (_, rect) = frame(&ctx, vec![]);
        assert!(rect.width() > 100.0 && rect.height() >= 18.0, "{rect:?}");

        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let click = |ctx: &egui::Context, pos| {
            frame(ctx, vec![egui::Event::PointerMoved(pos)]);
            frame(ctx, vec![button(pos, true)]);
            frame(ctx, vec![button(pos, false)]).0
        };
        assert!(click(&ctx, rect.center()));
        assert!(!click(&ctx, rect.right_bottom() + vec2(60.0, 60.0)));
    }
}
