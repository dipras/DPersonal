//! Colors, egui style, panel frames.

use super::*;

pub(super) const BG: Color32 = Color32::from_rgb(13, 15, 19);
pub(super) const SURFACE: Color32 = Color32::from_rgb(21, 24, 30);
pub(super) const SURFACE2: Color32 = Color32::from_rgb(30, 34, 42);
pub(super) const SURFACE3: Color32 = Color32::from_rgb(41, 46, 57);
pub(super) const BORDER: Color32 = Color32::from_rgb(38, 43, 53);
pub(super) const TEXT: Color32 = Color32::from_rgb(222, 226, 234);
pub(super) const MUTED: Color32 = Color32::from_rgb(135, 143, 160);
pub(super) const ACCENT: Color32 = Color32::from_rgb(91, 140, 255);
pub(super) const ACCENT_SOFT: Color32 = Color32::from_rgb(33, 46, 78);
pub(super) const DANGER: Color32 = Color32::from_rgb(255, 99, 112);
pub(super) const OK: Color32 = Color32::from_rgb(62, 207, 142);
pub(super) const WARN: Color32 = Color32::from_rgb(245, 183, 74);
/// Game tags (teal), distinct from media tags (blue).
pub(super) const GAME: Color32 = Color32::from_rgb(38, 166, 140);
pub(super) const GAME_SOFT: Color32 = Color32::from_rgb(20, 52, 48);
pub(super) const GAME_TEXT: Color32 = Color32::from_rgb(140, 225, 205);

pub(super) fn style(ctx: &egui::Context) {
    ctx.set_fonts(fonts::definitions());
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = SURFACE;
    v.window_stroke = Stroke::new(1.0_f32, BORDER);
    v.window_corner_radius = 12.0_f32.into();
    v.menu_corner_radius = 8.0_f32.into();
    v.extreme_bg_color = Color32::from_rgb(10, 12, 15);
    v.faint_bg_color = SURFACE;
    v.override_text_color = None;
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.hyperlink_color = ACCENT;
    v.popup_shadow = egui::Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha(120) };
    v.window_shadow = egui::Shadow { offset: [0, 10], blur: 30, spread: 0, color: Color32::from_black_alpha(140) };
    let w = &mut v.widgets;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    for (wv, fill) in [(&mut w.inactive, SURFACE2), (&mut w.hovered, SURFACE3), (&mut w.active, SURFACE3), (&mut w.open, SURFACE3)] {
        wv.bg_fill = fill;
        wv.weak_bg_fill = fill;
        wv.corner_radius = 7.0_f32.into();
        wv.bg_stroke = Stroke::NONE;
        wv.expansion = 0.0;
    }
    w.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    w.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    w.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    w.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(60, 66, 80));
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.button_padding = vec2(12.0, 6.0);
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.interact_size.y = 30.0;
        s.spacing.slider_rail_height = 4.0;
        s.spacing.menu_margin = Margin::same(6);
        use egui::TextStyle::*;
        s.text_styles.insert(Body, FontId::proportional(14.5));
        s.text_styles.insert(Button, FontId::proportional(14.5));
        s.text_styles.insert(Small, FontId::proportional(12.0));
        s.text_styles.insert(Heading, FontId::proportional(20.0));
    });
}

pub(super) fn bar_frame() -> Frame {
    Frame::default().fill(SURFACE).inner_margin(Margin::symmetric(16, 10)).stroke(Stroke::new(1.0_f32, BORDER))
}

pub(super) fn body_frame() -> Frame {
    Frame::default().fill(BG).inner_margin(Margin::symmetric(16, 14))
}
