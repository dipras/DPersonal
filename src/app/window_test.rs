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
                        // Nothing private here: the library is managed without a master password.
                        self.app.tag_current(ctx, &["mine".into()], &[]);
                        assert_eq!(self.app.items[0].tags, ["mine"]);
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

// ------------------------------------------------------------ screenshots of every screen

type Scene = (&'static str, fn(&mut App, &egui::Context));

/// A real click: press and release arrive in separate frames.
fn click(ctx: &egui::Context, pos: egui::Pos2) {
    let button = |pressed| egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Default::default() };
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("inject"), vec![button(false), button(true), egui::Event::PointerMoved(pos)]));
}

fn key(ctx: &egui::Context, key: Key, modifiers: egui::Modifiers) {
    let e = |pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("inject"), vec![e(false), e(true)]));
}

const SCENES: &[Scene] = &[
    ("setup", |a, _| a.screen = Screen::Setup),
    ("home", |a, _| a.enter_gallery()),
    ("password", |a, _| a.private_prompt = Some(PrivatePrompt { pw1: "secret".into(), ..Default::default() })),
    ("private", |a, _| {
        a.private_prompt = None;
        a.switch_space(true);
    }),
    ("album", |a, _| {
        let id = a.albums.iter().find(|x| x.name == "Bali").map(|x| x.id.clone());
        a.open_album(id);
    }),
    ("search", |_, ctx| key(ctx, Key::F, egui::Modifiers::COMMAND)),
    ("search-typed", |_, ctx| {
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("inject"), vec![egui::Event::Text("IMG_106".into())]));
    }),
    ("search-closed", |a, ctx| {
        assert_eq!(a.query, "IMG_106", "Ctrl+F opened the search and typing went into it");
        key(ctx, Key::Escape, egui::Modifiers::NONE);
    }),
    ("importing", |a, _| {
        assert!(a.query.is_empty() && a.current_album().is_some(), "Esc clears the search and stays on the page");
        *a.shared.progress.lock().unwrap() = Some(importer::Progress {
            total: 24,
            done: 8,
            phase: "Encrypting",
            file_size: 900 << 20,
            file_work: 700 << 20,
            bytes_total: 9 << 30,
            bytes_done: 3 << 30,
            started: Instant::now().checked_sub(Duration::from_secs(40)),
            current: "Holiday video 2024.mp4".into(),
            ..Default::default()
        });
    }),
    ("import-failed", |a, _| {
        *a.shared.progress.lock().unwrap() = Some(importer::Progress {
            total: 24,
            done: 24,
            imported: 21,
            duplicates: 2,
            bytes_total: 9 << 30,
            errors: vec!["broken.zip: not a ZIP archive".into()],
            finished: true,
            ..Default::default()
        });
    }),
    ("import-done", |a, _| {
        let mut p = a.shared.progress.lock().unwrap();
        p.as_mut().unwrap().errors.clear();
    }),
    ("add-menu", |_, ctx| click(ctx, pos2(873.0, 23.0))),
    ("selection", |a, ctx| {
        click(ctx, pos2(300.0, 23.0));
        *a.shared.progress.lock().unwrap() = None;
        a.selected = a.view.iter().take(3).map(|&i| a.items[i].id.clone()).collect();
    }),
    ("move", |a, _| {
        for n in 0..40 {
            let _ = a.shared.session().unwrap().create_album(&format!("Album {n}"));
        }
        a.reload_items();
        let ids = a.selected.iter().cloned().collect();
        a.open_move(ids, None);
    }),
    ("move-search", |_, ctx| {
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("inject"), vec![egui::Event::Text("Album 1".into())]));
    }),
    ("move-other", |a, _| {
        let dir = a.shared.library().root.with_file_name("Backup disk");
        Vault::library(dir.clone()).create("").unwrap();
        a.move_to_other(&dir, false);
    }),
    ("move-other-private", |a, _| {
        let dir = a.shared.library().root.with_file_name("Backup disk");
        a.move_to_other(&dir, true);
    }),
    ("move-album", |a, _| {
        let al = a.albums.iter().find(|x| x.name == "Bali").unwrap().clone();
        a.open_move(Vec::new(), Some((al.id, al.name)));
    }),
    ("photo", |a, _| {
        a.dialog = None;
        a.selected.clear();
        a.open_viewer(1);
    }),
    ("photo-menu", |_, ctx| click(ctx, pos2(883.0, 23.0))),
    ("empty", |a, ctx| {
        click(ctx, pos2(300.0, 23.0));
        a.close_viewer(ctx);
        let id = a.albums.iter().find(|x| x.name == "Empty").map(|x| x.id.clone());
        a.open_album(id);
    }),
    ("delete-album", |a, _| a.dialog = Some(Dialog::DeleteAlbum { id: "x".into(), name: "Bali".into() })),
    ("settings", |a, _| {
        a.dialog = None;
        a.open_settings();
    }),
    // Switched on without a network password: the form opens by itself.
    ("settings-turn-on", |_, ctx| click(ctx, pos2(694.0, 373.0))),
    ("settings-network", |a, _| {
        {
            let mut c = a.shared.config.lock().unwrap();
            // Plain HTTP: the test makes no certificate in the real settings folder.
            (c.server_https, c.server_port) = (false, 18443);
        }
        let f = a.settings.as_mut().unwrap();
        assert!(f.edit_net && f.enable_net && !crate::server::is_running(), "asks for the password first");
        (f.net1, f.net2) = ("public-pass".into(), "public-pass".into());
        a.save_net_password();
    }),
    ("settings-localhost", |a, _| {
        assert!(crate::server::is_running() && a.shared.config.lock().unwrap().server_enabled, "on once the password is set");
        a.shared.config.lock().unwrap().server_bind = crate::config::Bind::Localhost;
        crate::server::start(&a.shared).unwrap();
    }),
    ("settings-password", |a, _| {
        crate::server::stop();
        a.shared.config.lock().unwrap().server_enabled = false;
        let f = a.settings.as_mut().unwrap();
        f.edit_master = true;
    }),
    ("toast", |a, _| {
        a.settings = None;
        a.go_home();
        a.toast("Moved 3 to Bali");
    }),
    // Never installed on Linux, so this shows how to get VeraCrypt.
    ("games-guide", |a, _| {
        a.toast = None;
        a.switch_space(true);
        a.open_games();
    }),
    ("games-add", |a, _| {
        a.start_game_scan("x".into());
        assert!(matches!(a.game_dialog, Some(GameDialog::NeedVeraCrypt)), "guides before the form");
    }),
    ("games-banner", |a, _| {
        a.game_dialog = None;
        a.games.push(serde_json::from_value(serde_json::json!({"id": "g", "name": "Hollow Knight", "exe": "hk.exe", "size": 9u64 << 30, "content": 7u64 << 30, "added": 1})).unwrap());
    }),
    // Private locked: the library is still managed, and nothing mentions Private.
    ("locked-selection", |a, ctx| {
        a.lock_now(ctx, "");
        a.toast = None;
        let id = a.albums.iter().find(|x| x.name == "Bali").map(|x| x.id.clone());
        a.open_album(id);
        a.selected = a.view.iter().take(2).map(|&i| a.items[i].id.clone()).collect();
    }),
    ("locked-move", |a, _| a.open_move(a.selected.iter().cloned().collect(), None)),
    ("locked-delete", |a, _| {
        a.dialog = None;
        let n = a.items.len();
        a.apply_selection(SelAction::Delete);
        assert_eq!(a.items.len(), n - 2, "deleting in the library needs no password");
    }),
];

struct Tour {
    app: App,
    scene: usize,
    since: Instant,
    asked: bool,
    out: PathBuf,
}

impl eframe::App for Tour {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let id = egui::Id::new("inject");
        let mut queue = ctx.data_mut(|d| d.remove_temp::<Vec<egui::Event>>(id)).unwrap_or_default();
        if let Some(e) = queue.pop() {
            raw.events.push(e);
            ctx.data_mut(|d| d.insert_temp(id, queue));
            ctx.request_repaint();
        }
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let shot = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(s) = shot {
            let [w, h] = s.size;
            let raw = s.pixels.iter().flat_map(|p| p.to_array()).collect();
            image::RgbaImage::from_raw(w as u32, h as u32, raw).unwrap().save(self.out.join(format!("{:02}-{}.png", self.scene, SCENES[self.scene].0))).unwrap();
            self.scene += 1;
            self.asked = false;
            self.since = Instant::now();
            match SCENES.get(self.scene) {
                Some((_, go)) => go(&mut self.app, ctx),
                None => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            }
        }
        self.app.update(ctx, frame);
        ctx.request_repaint();
        if !self.asked && self.scene < SCENES.len() && self.since.elapsed() > Duration::from_millis(800) {
            self.asked = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }
    }
}

/// Every screen with sample media, saved to DP_SHOTS: for looking at the design.
///   DP_SHOTS=<folder> cargo test -- --ignored screens
#[test]
#[ignore = "opens a window"]
fn screens() {
    let Some(out) = std::env::var_os("DP_SHOTS").map(PathBuf::from) else { return };
    let dir = std::env::temp_dir().join(format!("dpv-tour-{}", crate::crypto::random_id()));
    let shared = Arc::new(Shared::for_test(&dir));
    crate::library::setup(&shared, &dir.join("lib"), false).unwrap();
    let vault = shared.vault();
    let (master, index) = vault.create("private-pass").unwrap();
    shared.set_session(Session { vault, master, index: Mutex::new(index), subs: Default::default() });
    for private in [false, true] {
        let src = dir.join(format!("src{private}"));
        for (a, name) in ["Bali", "Family", "Mountains 2024", "Screenshots"].iter().enumerate() {
            std::fs::create_dir_all(src.join(name)).unwrap();
            for n in 0..(12 - 3 * a as u32) {
                let k = n + 13 * a as u32 + 57 * private as u32;
                // Soft sky-over-land gradients.
                let img = image::RgbImage::from_fn(480, 320 + 40 * (n % 3), |x, y| {
                    let f = |s: u32| 90.0 + 80.0 * ((k * s) as f32 * 0.7 + (y as f32 + x as f32 * 0.3) / 260.0).sin();
                    let d = if y as f32 > 200.0 + 40.0 * ((x + 40 * k) as f32 / 70.0).sin() { 0.55 } else { 1.0 };
                    image::Rgb([f(3), f(5), f(7)].map(|c| (c * d) as u8))
                });
                img.save(src.join(name).join(format!("IMG_{:04}.png", 1000 + k))).unwrap();
            }
        }
        shared.desktop_private.store(private, Ordering::SeqCst);
        importer::run(shared.clone(), vec![src], None);
        let sess = shared.session().unwrap();
        sess.create_album("Empty").unwrap();
        let mut idx = sess.index.lock().unwrap();
        for (a, tags) in [("Bali", vec!["beach", "2024"]), ("Family", vec!["home"]), ("Mountains 2024", vec!["hiking", "2024"])] {
            let id = idx.album_by_name(a).unwrap().id.clone();
            idx.album_mut(&id).unwrap().tags = tags.into_iter().map(str::to_string).collect();
        }
        for (n, it) in idx.items.iter_mut().filter(|i| i.name.ends_with("3.png")).enumerate() {
            it.kind = Kind::Video;
            it.name = format!("Holiday video {}.mp4", n + 1);
            it.resume = Some(crate::index::Resume { pos: 600 * (n as u32 + 1), dur: 5400, at: n as u64 });
        }
    }
    *shared.progress.lock().unwrap() = None;
    shared.window_open.store(true, Ordering::SeqCst);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1100.0, 720.0]).with_app_id("dpersonal-test"),
        renderer: eframe::Renderer::Glow,
        event_loop_builder: Some(Box::new(|b| {
            EventLoopBuilderExtWayland::with_any_thread(b, true);
            EventLoopBuilderExtX11::with_any_thread(b, true);
        })),
        ..Default::default()
    };
    let new = move |cc: &eframe::CreationContext<'_>| -> Result<Box<dyn eframe::App>, _> {
        let mut app = App::new(cc, shared);
        SCENES[0].1(&mut app, &cc.egui_ctx);
        Ok(Box::new(Tour { app, scene: 0, since: Instant::now(), asked: false, out }))
    };
    eframe::run_native("DPersonal screens", options, Box::new(new)).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}
