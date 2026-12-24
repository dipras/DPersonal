//! The card shown above the video seek bar while the pointer is on it: the filmstrip frame nearest to
//! that moment, and its time. The maths (pointer → time → frame, where the card goes) is plain functions
//! so it can be tested without a window.

use super::*;

/// Side of the picture on the card.
const PIC: f32 = 132.0;
const PAD: f32 = 5.0;
/// Space between the card and the seek bar.
const GAP: f32 = 8.0;
/// How far the card stays from the window's edge.
const EDGE: f32 = 6.0;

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

/// The frame of a `frames`-frame filmstrip nearest to `frac` of the way through the video. Frame `i` was
/// taken in the middle of the `i`-th equal part of the video, so the nearest is the part the point falls in.
pub(super) fn strip_frame(frac: f32, frames: usize) -> usize {
    ((frac.clamp(0.0, 1.0) * frames as f32) as usize).min(frames.saturating_sub(1))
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

impl App {
    /// The playing video's filmstrip, if it has one. Looked up in the library each time: it is made in the
    /// background, so it can turn up after the video was opened.
    fn viewer_strip(&self) -> Option<String> {
        let v = self.viewer.as_ref()?;
        let live = self.view.get(v.pos).and_then(|&i| self.items.get(i)).filter(|it| it.id == v.item.id).unwrap_or(&v.item);
        live.media.as_ref()?.strip.clone()
    }

    /// Whether a filmstrip has loaded into a texture; asks the loader for it otherwise. It is decrypted and
    /// decoded once, off the UI thread, and kept as a texture while it is used.
    fn strip_ready(&mut self, tid: &str) -> bool {
        if let Some((_, used, _)) = self.textures.get_mut(tid) {
            *used = self.frame_no;
            return true;
        }
        if !self.pending.contains(tid) && !self.failed.contains(tid) {
            self.pending.insert(tid.to_string());
            self.loader.thumb(tid.to_string());
        }
        false
    }

    /// Have the filmstrip of the playing video ready, so the first hover over the seek bar already has pictures.
    pub(super) fn warm_strip(&mut self) {
        if let Some(tid) = self.viewer_strip() {
            self.strip_ready(&tid);
        }
    }

    /// Draw the card for the pointer at `hover`; returns the area it covers (points). A video without a
    /// filmstrip, or one not loaded yet, gets just the time.
    pub(super) fn ui_seek_preview(&mut self, ctx: &egui::Context, hover: SeekHover) -> Rect {
        let secs = time_at(hover.frac, self.video.duration);
        let label = fmt_time(secs);
        let bounds = ctx.screen_rect().shrink(EDGE);
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("seek_preview")));
        let font = FontId::monospace(13.0);

        let strip = self.viewer_strip().filter(|tid| self.strip_ready(tid));
        let Some(tid) = strip else {
            let galley = painter.layout_no_wrap(label, font, TEXT);
            let rect = card_rect(hover.x, hover.bar_top, galley.size() + vec2(20.0, 10.0), bounds);
            painter.rect_filled(rect, 8.0, SURFACE2);
            painter.rect_stroke(rect, 8.0, Stroke::new(1.0_f32, SURFACE3), egui::StrokeKind::Inside);
            painter.galley(rect.center() - galley.size() / 2.0, galley, TEXT);
            return rect;
        };

        let galley = painter.layout_no_wrap(label, font, TEXT);
        let size = vec2(PIC + 2.0 * PAD, PAD + PIC + 4.0 + galley.size().y + PAD);
        let rect = card_rect(hover.x, hover.bar_top, size, bounds);
        painter.rect_filled(rect, 8.0, SURFACE2);
        painter.rect_stroke(rect, 8.0, Stroke::new(1.0_f32, SURFACE3), egui::StrokeKind::Inside);
        let pic = Rect::from_min_size(rect.min + vec2(PAD, PAD), vec2(PIC, PIC));
        self.draw_strip_frame(&painter, pic, 5.0, &tid, strip_frame(hover.frac, thumbs::STRIP_FRAMES));
        let text_at = pos2(rect.center().x - galley.size().x / 2.0, pic.bottom() + 4.0);
        painter.galley(text_at, galley, TEXT);
        rect
    }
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
    fn fraction_to_frame_covers_every_frame_once_in_order() {
        let n = thumbs::STRIP_FRAMES;
        assert_eq!(strip_frame(0.0, n), 0);
        assert_eq!(strip_frame(1.0, n), n - 1, "the very end has a frame too");
        assert_eq!(strip_frame(0.9999, n), n - 1);
        let mut last = 0;
        for i in 0..=1000 {
            let f = strip_frame(i as f32 / 1000.0, n);
            assert!(f >= last && f < n);
            last = f;
        }
        for k in 1..n {
            assert_eq!(strip_frame(k as f32 / n as f32 - 0.001, n), k - 1);
            assert_eq!(strip_frame(k as f32 / n as f32 + 0.001, n), k);
        }
        assert_eq!(strip_frame(-1.0, n), 0);
        assert_eq!(strip_frame(f32::NAN, n), 0);
        assert_eq!(strip_frame(0.5, 0), 0, "no frames: nothing to index past");
    }

    #[test]
    fn the_frame_chosen_is_the_one_taken_nearest_the_moment() {
        // The prober takes frame i at (i + 0.5) / n of the duration.
        let n = thumbs::STRIP_FRAMES;
        for i in 0..=2000 {
            let frac = i as f32 / 2000.0;
            let nearest = (0..n)
                .min_by(|&a, &b| {
                    let d = |k: usize| ((k as f32 + 0.5) / n as f32 - frac).abs();
                    d(a).total_cmp(&d(b))
                })
                .unwrap();
            let got = strip_frame(frac, n);
            // At the exact middle between two frames either is as near.
            let d = |k: usize| ((k as f32 + 0.5) / n as f32 - frac).abs();
            assert!((d(got) - d(nearest)).abs() < 1e-4, "frac {frac}: got {got}, nearest {nearest}");
        }
    }

    #[test]
    fn card_sits_above_the_bar_centred_on_the_pointer() {
        let bounds = Rect::from_min_max(pos2(6.0, 6.0), pos2(994.0, 794.0));
        let size = vec2(142.0, 170.0);
        let r = card_rect(500.0, 740.0, size, bounds);
        assert_eq!(r.size(), size);
        assert_eq!(r.center().x, 500.0);
        assert_eq!(r.bottom(), 740.0 - GAP);
    }

    #[test]
    fn card_stays_inside_the_window() {
        let bounds = Rect::from_min_max(pos2(6.0, 6.0), pos2(994.0, 794.0));
        let size = vec2(142.0, 170.0);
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
}
