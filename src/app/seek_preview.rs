//! The card shown above the video seek bar while the pointer is on it: a picture from the video at that
//! moment, and the time. The picture is asked of a hidden mpv (`Scrubber`) and arrives a moment later; the card
//! shows the last one until then. The card takes the shape of the video. The maths (pointer → time, card size,
//! where the card goes) is plain functions so it can be tested without a window.

use super::*;
use crate::player::Scrubber;

/// Area of the picture on the card, in points squared: a wide video, a tall one and a square one get the same.
const PIC_AREA: f32 = 23_000.0;
/// The picture never gets wider or taller than this, however long and thin the video is.
const PIC_MAX: egui::Vec2 = egui::Vec2::new(260.0, 200.0);
const PAD: f32 = 5.0;
/// Space between the card and the seek bar.
const GAP: f32 = 8.0;
/// How far the card stays from the window's edge.
const EDGE: f32 = 6.0;
/// A new picture is only asked for when the pointer has moved this many seconds (or to another video).
const ASK_EVERY: f64 = 0.2;

/// Where the pointer is on the seek bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SeekHover {
    /// Pointer x, in points.
    pub x: f32,
    /// Top of the seek bar, in points.
    pub bar_top: f32,
    /// How far along the video the pointer is, 0..=1.
    pub frac: f32,
}

/// How far along the rail of an `egui::Slider` laid out in `bar` the x is, 0..=1. egui keeps the rail a
/// handle radius (a round handle is the height / 2.5) in from each end, so the handle never leaves the widget.
pub(super) fn rail_fraction(x: f32, bar: Rect) -> f32 {
    let radius = bar.height() / 2.5;
    let len = bar.width() - 2.0 * radius;
    if len <= 0.0 {
        return 0.0;
    }
    ((x - (bar.left() + radius)) / len).clamp(0.0, 1.0)
}

/// Seconds into a video of `duration` seconds that `frac` of the way along is.
pub(super) fn time_at(frac: f32, duration: f64) -> f64 {
    frac.clamp(0.0, 1.0) as f64 * duration.max(0.0)
}

/// The picture's size on the card for a video `aspect` (width / height) wide: the same area for every shape,
/// so a landscape video is a wide rectangle and a portrait one a tall one, shrunk to `PIC_MAX` if need be.
pub(super) fn pic_size(aspect: f32) -> egui::Vec2 {
    let a = if aspect.is_finite() && aspect > 0.0 { aspect } else { 16.0 / 9.0 };
    let (w, h) = ((PIC_AREA * a).sqrt(), (PIC_AREA / a).sqrt());
    let k = (PIC_MAX.x / w).min(PIC_MAX.y / h).min(1.0);
    vec2((w * k).round(), (h * k).round())
}

/// Where a card of `size` goes: centred on `x`, its bottom `GAP` above `bar_top`, kept inside `bounds`.
pub(super) fn card_rect(x: f32, bar_top: f32, size: egui::Vec2, bounds: Rect) -> Rect {
    let left = (x - size.x / 2.0).clamp(bounds.left(), (bounds.right() - size.x).max(bounds.left()));
    let top = (bar_top - GAP - size.y).max(bounds.top());
    Rect::from_min_size(pos2(left, top), size)
}

/// `rect` in points as the whole physical pixels covering it: `[x, y, width, height]`, like the video's rect.
pub(super) fn physical(rect: Rect, ppp: f32) -> [i32; 4] {
    let (x0, y0) = ((rect.left() * ppp).floor() as i32, (rect.top() * ppp).floor() as i32);
    let (x1, y1) = ((rect.right() * ppp).ceil() as i32, (rect.bottom() * ppp).ceil() as i32);
    [x0, y0, x1 - x0, y1 - y0]
}

/// The pictures of the video being played: the hidden mpv that makes them and the last one that came back.
#[derive(Default)]
pub(super) struct SeekPreview {
    /// Made at the first hover, so nobody who never points at the bar pays for it.
    scrub: Option<Scrubber>,
    /// The video everything below is about.
    id: String,
    /// The last picture of it.
    tex: Option<egui::TextureHandle>,
    /// That picture's width / height.
    aspect: f32,
    /// The video can't be pictured (it would not open, or libmpv is missing): the card has just the time.
    none: bool,
    /// What was last asked: the video and the second.
    asked: Option<(String, f64)>,
}

impl SeekPreview {
    /// Forget the video: the viewer moved on. Its file is let go of in the background.
    fn reset(&mut self) {
        if let Some(s) = &self.scrub {
            s.release();
        }
        self.id.clear();
        self.tex = None;
        self.none = false;
        self.asked = None;
    }
}

impl App {
    /// The playing video's id, and its width / height if it has been looked at. Looked up in the library each
    /// time: that happens in the background, so it can turn up after the video was opened.
    fn viewer_video(&self) -> Option<(String, Option<f32>)> {
        let v = self.viewer.as_ref()?;
        let live = self.view.get(v.pos).and_then(|&i| self.items.get(i)).filter(|it| it.id == v.item.id).unwrap_or(&v.item);
        let aspect = live.media.as_ref().filter(|m| m.known()).map(|m| m.w as f32 / m.h as f32);
        Some((v.item.id.clone(), aspect))
    }

    /// The viewer moved to another video or closed: let go of the one the hidden mpv has open.
    pub(super) fn release_seek_preview(&mut self) {
        self.seek_preview.reset();
    }

    /// Ask for the picture at `secs` if the pointer has moved, and take in what has come back.
    fn scrub_step(&mut self, ctx: &egui::Context, id: &str, secs: f64) {
        let s = &mut self.seek_preview;
        if s.id != id {
            s.reset();
            s.id = id.to_string();
        }
        let scrub = s.scrub.get_or_insert_with(|| {
            let ctx = ctx.clone();
            Scrubber::new(self.shared.clone(), move || ctx.request_repaint())
        });
        if !scrub.alive() {
            s.none = true;
            return;
        }
        while let Some(answer) = scrub.take() {
            if answer.id != id {
                continue;
            }
            match answer.picture {
                Some(p) => {
                    let image = egui::ColorImage::from_rgb([p.w as usize, p.h as usize], &p.rgb);
                    match &mut s.tex {
                        Some(t) => t.set(image, egui::TextureOptions::LINEAR),
                        None => s.tex = Some(ctx.load_texture("seek_preview", image, egui::TextureOptions::LINEAR)),
                    }
                    s.aspect = p.w as f32 / p.h as f32;
                }
                None => s.none = true,
            }
        }
        if s.none {
            return;
        }
        let moved = s.asked.as_ref().is_none_or(|(i, at)| i != id || (at - secs).abs() >= ASK_EVERY);
        if moved {
            if let Some(sess) = self.shared.session() {
                scrub.ask(sess, id, secs);
                s.asked = Some((id.to_string(), secs));
            }
        }
    }

    /// Draw the card for the pointer at `hover`; returns the area it covers (points). Until the first picture
    /// is in, the picture is a dark box of the video's shape; a video that can't be pictured gets just the time.
    pub(super) fn ui_seek_preview(&mut self, ctx: &egui::Context, hover: SeekHover) -> Rect {
        let secs = time_at(hover.frac, self.video.duration);
        let video = self.viewer_video();
        if let Some((id, _)) = &video {
            self.scrub_step(ctx, id, secs);
        }
        let s = &self.seek_preview;
        let (aspect, tex) = match video.filter(|_| !s.none) {
            Some((_, item_aspect)) => (Some(if s.tex.is_some() { s.aspect } else { item_aspect.unwrap_or(16.0 / 9.0) }), s.tex.as_ref().map(|t| t.id())),
            None => (None, None),
        };
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("seek_preview")));
        draw_card(&painter, hover, ctx.screen_rect().shrink(EDGE), &fmt_time(secs), aspect, tex)
    }
}

/// Paint the card: a picture of the given shape (`aspect`, with `tex` on it once there is one; a dark box
/// until then) above the time, or just the time if there is no `aspect`. Returns the area it covers.
fn draw_card(painter: &egui::Painter, hover: SeekHover, bounds: Rect, label: &str, aspect: Option<f32>, tex: Option<egui::TextureId>) -> Rect {
    let galley = painter.layout_no_wrap(label.to_string(), FontId::monospace(13.0), TEXT);
    let Some(aspect) = aspect else {
        let rect = card_rect(hover.x, hover.bar_top, galley.size() + vec2(20.0, 10.0), bounds);
        painter.rect_filled(rect, 8.0, SURFACE2);
        painter.rect_stroke(rect, 8.0, Stroke::new(1.0_f32, SURFACE3), egui::StrokeKind::Inside);
        painter.galley(rect.center() - galley.size() / 2.0, galley, TEXT);
        return rect;
    };
    let pic = pic_size(aspect);
    let size = vec2(pic.x.max(galley.size().x) + 2.0 * PAD, PAD + pic.y + 4.0 + galley.size().y + PAD);
    let rect = card_rect(hover.x, hover.bar_top, size, bounds);
    painter.rect_filled(rect, 8.0, SURFACE2);
    painter.rect_stroke(rect, 8.0, Stroke::new(1.0_f32, SURFACE3), egui::StrokeKind::Inside);
    let pic_rect = Rect::from_center_size(pos2(rect.center().x, rect.top() + PAD + pic.y / 2.0), pic);
    match tex {
        Some(id) => {
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            painter.add(egui::epaint::RectShape::filled(pic_rect, 5.0, Color32::WHITE).with_texture(id, uv));
        }
        None => {
            painter.rect_filled(pic_rect, 5.0, Color32::BLACK);
        }
    }
    painter.galley(pos2(rect.center().x - galley.size().x / 2.0, pic_rect.bottom() + 4.0), galley, TEXT);
    rect
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A seek bar 500 wide and 30 high: the rail runs 12 in from each side.
    fn bar() -> Rect {
        Rect::from_min_size(pos2(100.0, 600.0), vec2(500.0, 30.0))
    }

    #[test]
    fn pointer_to_fraction_follows_the_rail_not_the_widget() {
        let b = bar();
        assert_eq!(rail_fraction(112.0, b), 0.0);
        assert_eq!(rail_fraction(588.0, b), 1.0);
        assert!((rail_fraction(350.0, b) - 0.5).abs() < 1e-6);
        assert!((rail_fraction(112.0 + 476.0 * 0.25, b) - 0.25).abs() < 1e-6);
    }

    #[test]
    fn pointer_past_the_ends_clamps() {
        let b = bar();
        assert_eq!(rail_fraction(100.0, b), 0.0);
        assert_eq!(rail_fraction(0.0, b), 0.0);
        assert_eq!(rail_fraction(600.0, b), 1.0);
        assert_eq!(rail_fraction(5000.0, b), 1.0);
    }

    #[test]
    fn a_bar_shorter_than_its_handle_does_not_divide_by_zero() {
        let tiny = Rect::from_min_size(pos2(0.0, 0.0), vec2(20.0, 30.0));
        assert_eq!(rail_fraction(10.0, tiny), 0.0);
        let none = Rect::from_min_size(pos2(0.0, 0.0), vec2(0.0, 0.0));
        assert_eq!(rail_fraction(10.0, none), 0.0);
    }

    #[test]
    fn fraction_to_time() {
        assert_eq!(time_at(0.0, 120.0), 0.0);
        assert_eq!(time_at(0.5, 120.0), 60.0);
        assert_eq!(time_at(1.0, 120.0), 120.0);
        assert_eq!(time_at(1.7, 120.0), 120.0);
        assert_eq!(time_at(-0.2, 120.0), 0.0);
        assert_eq!(time_at(0.5, 0.0), 0.0);
        assert_eq!(time_at(0.5, -3.0), 0.0);
    }

    #[test]
    fn the_picture_takes_the_shape_of_the_video() {
        let wide = pic_size(16.0 / 9.0);
        let tall = pic_size(9.0 / 16.0);
        let square = pic_size(1.0);
        assert!(wide.x > wide.y * 1.7 && wide.x < wide.y * 1.8, "16:9 is a wide rectangle: {wide:?}");
        assert!(tall.y > tall.x * 1.7 && tall.y < tall.x * 1.8, "9:16 is a tall one: {tall:?}");
        assert_eq!(square.x, square.y);
        assert!(wide.x > 132.0 && wide.y < wide.x, "no longer the old square: {wide:?}");
        // The same area, give or take rounding to whole points, whatever the shape (when nothing is cut short).
        for v in [wide, square, pic_size(4.0 / 3.0), pic_size(2.39), pic_size(3.0 / 4.0)] {
            assert!((v.x * v.y - PIC_AREA).abs() < PIC_AREA * 0.02, "{v:?}");
        }
        // Landscape and portrait are each other turned on their side.
        assert!((wide.x - tall.y).abs() <= 2.0 && (wide.y - tall.x).abs() <= 2.0, "{wide:?} {tall:?}");
    }

    #[test]
    fn a_long_thin_video_is_shrunk_not_stretched() {
        for aspect in [4.0, 10.0, 32.0, 0.25, 0.1, 0.03] {
            let v = pic_size(aspect);
            assert!(v.x <= PIC_MAX.x && v.y <= PIC_MAX.y, "{aspect}: {v:?}");
            // The shape is the video's, to whole points.
            assert!((v.x / v.y - aspect).abs() <= aspect * 0.15 + 0.02 || v.x.min(v.y) <= 8.0, "{aspect}: {v:?}");
        }
        let thin = pic_size(10.0);
        assert_eq!(thin.x, PIC_MAX.x, "as wide as it may be");
    }

    #[test]
    fn an_unknown_shape_is_sixteen_by_nine() {
        let wide = pic_size(16.0 / 9.0);
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(pic_size(bad), wide, "{bad}");
        }
    }

    #[test]
    fn card_sits_above_the_bar_centred_on_the_pointer() {
        let bounds = Rect::from_min_max(pos2(6.0, 6.0), pos2(994.0, 794.0));
        let size = vec2(212.0, 150.0);
        let r = card_rect(500.0, 740.0, size, bounds);
        assert_eq!(r.size(), size);
        assert_eq!(r.center().x, 500.0);
        assert_eq!(r.bottom(), 740.0 - GAP);
    }

    #[test]
    fn card_stays_inside_the_window() {
        let bounds = Rect::from_min_max(pos2(6.0, 6.0), pos2(994.0, 794.0));
        let size = vec2(212.0, 150.0);
        let left = card_rect(0.0, 740.0, size, bounds);
        assert_eq!(left.left(), 6.0);
        let right = card_rect(1000.0, 740.0, size, bounds);
        assert_eq!(right.right(), 994.0);
        for x in [-50.0, 0.0, 3.0, 70.0, 500.0, 930.0, 999.0, 2000.0] {
            let r = card_rect(x, 740.0, size, bounds);
            assert!(bounds.contains_rect(r), "x {x}: {r:?}");
        }
        // A window too short for the card: it still starts inside.
        let short = Rect::from_min_max(pos2(6.0, 6.0), pos2(994.0, 120.0));
        assert_eq!(card_rect(500.0, 100.0, size, short).top(), 6.0);
        // And too narrow for it.
        let narrow = Rect::from_min_max(pos2(6.0, 6.0), pos2(100.0, 794.0));
        assert_eq!(card_rect(50.0, 740.0, size, narrow).left(), 6.0);
    }

    #[test]
    fn physical_rect_covers_the_whole_area() {
        let r = Rect::from_min_max(pos2(10.3, 20.6), pos2(50.2, 60.0));
        assert_eq!(physical(r, 1.0), [10, 20, 41, 40]);
        // 150 % scaling: 15.45, 30.9 → 75.3, 90
        assert_eq!(physical(r, 1.5), [15, 30, 61, 60]);
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(8.0, 4.0));
        assert_eq!(physical(whole, 2.0), [0, 0, 16, 8]);
    }

    /// Draw a card in a headless frame; the rect it covers and the picture's rect (the textured shape's), if any.
    fn drawn(hover: SeekHover, bounds: Rect, aspect: Option<f32>, tex: Option<egui::TextureId>) -> (Rect, Option<Rect>) {
        let ctx = egui::Context::default();
        let mut card = Rect::NOTHING;
        let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 800.0))), ..Default::default() };
        let out = ctx.run(raw, |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("t")));
            card = draw_card(&painter, hover, bounds, "1:02:05", aspect, tex);
        });
        let pic = out.shapes.iter().find_map(|s| match &s.shape {
            egui::epaint::Shape::Rect(r) if r.brush.as_ref().is_some_and(|b| b.fill_texture_id == egui::TextureId::Managed(7)) => Some(r.rect),
            _ => None,
        });
        (card, pic)
    }

    #[test]
    fn the_card_of_a_landscape_video_is_wide_and_of_a_portrait_one_tall() {
        let bounds = Rect::from_min_max(pos2(6.0, 6.0), pos2(994.0, 794.0));
        let hover = SeekHover { x: 500.0, bar_top: 740.0, frac: 0.5 };
        let tex = Some(egui::TextureId::Managed(7));

        let (wide, pic) = drawn(hover, bounds, Some(16.0 / 9.0), tex);
        let pic = pic.expect("the picture is drawn with the texture");
        assert!(pic.width() > pic.height() * 1.7, "{pic:?}");
        assert!(wide.contains_rect(pic) && wide.width() > wide.height(), "{wide:?} around {pic:?}");
        assert!(bounds.contains_rect(wide));
        assert_eq!(wide.center().x, 500.0, "centred on the pointer");
        assert_eq!(wide.bottom(), 740.0 - GAP, "just above the bar");

        let (tall, pic) = drawn(hover, bounds, Some(9.0 / 16.0), tex);
        let pic = pic.unwrap();
        assert!(pic.height() > pic.width() * 1.7, "{pic:?}");
        assert!(tall.contains_rect(pic) && bounds.contains_rect(tall));

        // Waiting for the first picture: the same box, no texture.
        let (waiting, none) = drawn(hover, bounds, Some(16.0 / 9.0), None);
        assert!(none.is_none());
        assert_eq!(waiting.size(), wide.size(), "the card does not change size when the picture arrives");
    }

    #[test]
    fn a_video_with_no_pictures_gets_a_small_card_with_the_time() {
        let bounds = Rect::from_min_max(pos2(6.0, 6.0), pos2(994.0, 794.0));
        let hover = SeekHover { x: 500.0, bar_top: 740.0, frac: 0.5 };
        let (small, pic) = drawn(hover, bounds, None, None);
        let (full, _) = drawn(hover, bounds, Some(16.0 / 9.0), None);
        assert!(pic.is_none() && small.height() < 40.0 && small.width() < full.width(), "{small:?} against {full:?}");
        assert!(bounds.contains_rect(small));
    }

    #[test]
    fn the_card_stays_in_the_window_at_both_ends_of_the_bar() {
        let bounds = Rect::from_min_max(pos2(6.0, 6.0), pos2(994.0, 794.0));
        for x in [0.0, 30.0, 500.0, 970.0, 1000.0] {
            for aspect in [16.0 / 9.0, 9.0 / 16.0, 1.0] {
                let (card, _) = drawn(SeekHover { x, bar_top: 740.0, frac: 0.0 }, bounds, Some(aspect), None);
                assert!(bounds.contains_rect(card), "x {x} aspect {aspect}: {card:?}");
            }
        }
    }
}
