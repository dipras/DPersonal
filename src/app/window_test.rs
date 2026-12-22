//! The real window with real libmpv output. Needs a display, so it only runs on request:
//!   cargo test -- --ignored window
//! Headless: dbus-run-session kwin_wayland --virtual --exit-with-session "cargo test -- --ignored window"
//! DP_SHOTS=<folder> keeps the screenshots.

use super::*;
use winit::platform::{wayland::EventLoopBuilderExtWayland, x11::EventLoopBuilderExtX11};

struct Harness {
    app: App,
    step: usize,
    since: Instant,
    shots: Arc<Mutex<Vec<egui::ColorImage>>>,
    /// Earliest position seen while playing.
    first_pos: f64,
}

impl Harness {
    fn next(&mut self) {
        self.step += 1;
        self.since = Instant::now();
    }
}

impl eframe::App for Harness {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let shot = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        self.app.update(ctx, frame);
        ctx.request_repaint();
        if self.app.viewer.is_some() && self.app.video.duration > 0.0 && self.app.video.pos > 0.0 {
            self.first_pos = self.first_pos.min(self.app.video.pos);
        }
        let snap = || ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        let waited = self.since.elapsed();
        match self.step {
            // The gallery, then the video.
            0 if waited > Duration::from_millis(500) => {
                snap();
                self.next();
            }
            1 | 3 => {
                if let Some(i) = shot {
                    self.shots.lock().unwrap().push((*i).clone());
                    if self.step == 1 {
                        let id = self.app.items[self.app.unfinished[0]].id.clone();
                        self.app.open_unfinished(&id);
                    } else {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    self.next();
                }
            }
            // After 2 s of playback the app also grabs a thumbnail.
            2 if waited > Duration::from_millis(3000) => {
                assert!(matches!(self.app.viewer.as_ref().unwrap().content, Content::Mpv), "{:?}", self.app.player_error);
                assert!(self.app.video.pos > 0.5, "video isn't playing");
                assert!(self.first_pos >= 1.9, "started at {}, not where it was left", self.first_pos);
                let subs = self.app.player.as_ref().unwrap().sub_tracks();
                assert!(subs.len() == 1 && subs[0].selected && subs[0].label == "Indonesian", "{subs:?}");
                snap();
                self.next();
            }
            _ => assert!(waited < Duration::from_secs(25), "stuck at step {}", self.step),
        }
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.app.on_exit(gl);
    }
}

fn run(shared: Arc<Shared>) -> Vec<egui::ColorImage> {
    let shots = Arc::new(Mutex::new(Vec::new()));
    let out = shots.clone();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1000.0, 700.0]).with_app_id("dpersonal-test"),
        renderer: eframe::Renderer::Glow,
        event_loop_builder: Some(Box::new(|b| {
            EventLoopBuilderExtWayland::with_any_thread(b, true);
            EventLoopBuilderExtX11::with_any_thread(b, true);
        })),
        ..Default::default()
    };
    let new = move |cc: &eframe::CreationContext<'_>| -> Result<Box<dyn eframe::App>, _> {
        Ok(Box::new(Harness { app: App::new(cc, shared), step: 0, since: Instant::now(), shots: out, first_pos: f64::MAX }))
    };
    eframe::run_native("DPersonal test", options, Box::new(new)).unwrap();
    let r = shots.lock().unwrap().clone();
    r
}

#[test]
#[ignore = "opens a window"]
fn window_plays_video_and_reopens() {
    let dir = std::env::temp_dir().join(format!("dpv-win-{}", crate::crypto::random_id()));
    let shared = Arc::new(Shared::for_test(&dir));
    crate::library::setup(&shared, &dir.join("lib"), false).unwrap();
    let src = dir.join("sample.mp4");
    crate::player::tests::sample_video(&src);
    let srt = dir.join("sample.id.srt");
    std::fs::write(&srt, "1\n00:00:00,000 --> 00:00:10,000\nHalo dunia\n").unwrap();
    importer::run(shared.clone(), vec![src, srt], None);

    // Twice: the window can be reopened while the server runs in the background.
    for round in 0..2 {
        shared.public().unwrap().index.lock().unwrap().items[0].resume = Some(crate::index::Resume { pos: 2, dur: 4, at: 1 });
        shared.window_open.store(true, Ordering::SeqCst);
        let shots = run(shared.clone());
        assert_eq!(shots.len(), 2);
        if let Some(out) = std::env::var_os("DP_SHOTS") {
            for (i, s) in shots.iter().enumerate() {
                let [w, h] = s.size;
                let raw = s.pixels.iter().flat_map(|p| p.to_array()).collect();
                let img = image::RgbaImage::from_raw(w as u32, h as u32, raw).unwrap();
                img.save(PathBuf::from(&out).join(format!("{round}-{i}.png"))).unwrap();
            }
        }
        // The test pattern is colorful; the player background is black.
        let [w, h] = shots[1].size;
        let colorful = shots[1].pixels.iter().skip(w * h / 4).take(w * h / 2);
        let n = colorful.filter(|p| p.r().max(p.g()).max(p.b()) - p.r().min(p.g()).min(p.b()) > 100).count();
        assert!(n > w * h / 10, "no video on screen ({n} colored pixels)");
    }
    let item = shared.public().unwrap().index.lock().unwrap().items[0].clone();
    assert!(item.resume.is_none(), "a short clip is not remembered");
    assert!(item.thumb.is_some(), "no thumbnail from the video");
    std::fs::remove_dir_all(dir).unwrap();
}
