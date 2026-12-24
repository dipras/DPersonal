//! "Details" of a photo, a video or a game: everything known about it, as label / value rows in a dialog.

use super::*;
use std::path::Path;

/// One row each: what it is, and its value.
pub(super) type Rows = Vec<(&'static str, String)>;

/// What the dialog is about, as it was when it was opened. (A game's status is read again on every frame.)
pub(super) enum Details {
    Media(Box<MediaDetails>),
    Game { game: Box<Game>, file: PathBuf },
}

pub(super) struct MediaDetails {
    pub item: Item,
    /// The album's name; None = Unsorted.
    pub album: Option<String>,
    /// The album's tags, or the item's own while it is Unsorted.
    pub tags: Vec<String>,
    pub private: bool,
    /// Its file in the library folder or the vault.
    pub file: PathBuf,
}

const LABEL_W: f32 = 108.0;
const BODY_H: f32 = 380.0;

/// "29.97", "30", "59.94": no trailing zeros.
fn fmt_fps(fps: f32) -> String {
    format!("{fps:.2}").trim_end_matches('0').trim_end_matches('.').to_string()
}

pub(super) fn media_rows(d: &MediaDetails) -> Rows {
    let it = &d.item;
    let video = it.kind == Kind::Video;
    let kind = if video { "Video" } else { "Photo" };
    let mut r: Rows = vec![
        ("Name", it.name.clone()),
        ("Type", if it.mime.is_empty() { kind.to_string() } else { format!("{kind}  ·  {}", it.mime) }),
        ("Size", fmt_size_exact(it.size)),
    ];
    match &it.media {
        None => r.push(("Dimensions", "Not read yet".into())),
        Some(m) if !m.known() => r.push(("Dimensions", "Could not be read".into())),
        Some(m) => {
            // "4K" and "1080p" are what a video is called; a photo has megapixels.
            let mp = f64::from(m.w) * f64::from(m.h) / 1e6;
            r.push((
                "Dimensions",
                if video {
                    m.describe().unwrap_or_default()
                } else if mp >= 0.1 {
                    format!("{}×{}  ·  {mp:.1} MP", m.w, m.h)
                } else {
                    format!("{}×{}", m.w, m.h)
                },
            ));
            if video && m.dur > 0.0 {
                r.push(("Duration", fmt_time(f64::from(m.dur))));
            }
            if m.fps > 0.0 {
                r.push(("Frame rate", format!("{} fps", fmt_fps(m.fps))));
            }
            if !m.vcodec.is_empty() {
                r.push(("Video codec", if m.vprofile.is_empty() { m.vcodec.clone() } else { format!("{}  ({})", m.vcodec, m.vprofile) }));
            }
            r.push(("Audio codec", m.acodec.clone()));
            if m.rot != 0 {
                r.push(("Turned", format!("{}° when shown", m.rot)));
            }
        }
    }
    r.push(("Added", fmt_datetime(it.added)));
    r.push(("File date", fmt_datetime(it.modified)));
    r.push(("Album", d.album.clone().unwrap_or_else(|| "Unsorted".into())));
    r.push(("Tags", d.tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join("  ")));
    r.push(("Subtitles", it.subs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join("\n")));
    if let Some(res) = it.resume.filter(|_| video) {
        r.push(("Resume at", format!("{} of {}", fmt_time(f64::from(res.pos)), fmt_time(f64::from(res.dur)))));
        r.push(("Last watched", fmt_datetime(res.at)));
    }
    r.push(("Where", if d.private { "Private vault (encrypted)" } else { "Library" }.into()));
    r.push(("Stored as", d.file.display().to_string()));
    r.push(("SHA-256", it.sha256.clone()));
    r.retain(|(_, v)| !v.is_empty());
    r
}

pub(super) fn game_rows(g: &Game, mount: Option<games::Mount>, file: &Path) -> Rows {
    const SHOWN: usize = 8;
    let others: Vec<&str> = g.exes.iter().filter(|e| **e != g.exe).map(String::as_str).collect();
    let mut other = others.iter().take(SHOWN).copied().collect::<Vec<_>>().join("\n");
    if others.len() > SHOWN {
        other += &format!("\n+ {} more", others.len() - SHOWN);
    }
    let mut r: Rows = vec![
        ("Name", g.name.clone()),
        ("Program", g.exe.clone()),
        ("Other programs", other),
        ("Game files", fmt_size_exact(g.content)),
        ("Container", fmt_size_exact(g.size)),
        ("Added", fmt_datetime(g.added)),
        ("Last played", g.last_played.map(fmt_datetime).unwrap_or_else(|| "Never".into())),
        ("Drive letter", g.letter.map(|l| format!("{l}:")).unwrap_or_else(|| "Not chosen yet".into())),
        ("Status", mount.map(|m| game_list::mount_status(m).0).unwrap_or_else(|| "Not started".into())),
        ("Tags", g.tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join("  ")),
        ("Cover", if g.cover.is_some() { "A picture you chose" } else if g.icon.is_some() { "The game's icon" } else { "None" }.into()),
        ("Stored as", file.display().to_string()),
    ];
    r.retain(|(_, v)| !v.is_empty());
    r
}

/// The rows as plain text, for the clipboard.
pub(super) fn rows_text(rows: &Rows) -> String {
    rows.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("\n")
}

/// The rows, label on the left and value (which wraps, and can be selected) beside it.
pub(super) fn details_body(ui: &mut egui::Ui, rows: &Rows) {
    egui::ScrollArea::vertical().max_height(BODY_H).auto_shrink([false, true]).show(ui, |ui| {
        let font = egui::TextStyle::Body.resolve(ui.style());
        for (label, value) in rows {
            ui.horizontal_top(|ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(LABEL_W, 18.0), Sense::hover());
                ui.painter().text(rect.left_top(), Align2::LEFT_TOP, *label, font.clone(), MUTED);
                ui.add(egui::Label::new(value.as_str()).selectable(true).wrap());
            });
            ui.add_space(2.0);
        }
    });
}

impl App {
    pub(super) fn open_media_details(&mut self, it: &Item) {
        let album = it.album.as_ref().and_then(|id| self.albums.iter().find(|a| &a.id == id));
        let (name, tags) = match album {
            Some(a) => (Some(a.name.clone()), a.tags.clone()),
            None => (None, it.tags.clone()),
        };
        let file = self.shared.session().map(|s| s.vault.object_path(&it.id)).unwrap_or_default();
        self.details = Some(Details::Media(Box::new(MediaDetails { item: it.clone(), album: name, tags, private: self.in_private, file })));
    }

    pub(super) fn open_game_details(&mut self, g: &Game) {
        let file = self.shared.session().map(|s| s.vault.object_path(&g.id)).unwrap_or_default();
        self.details = Some(Details::Game { game: Box::new(g.clone()), file });
    }

    pub(super) fn ui_details(&mut self, ctx: &egui::Context) {
        let Some(d) = &self.details else { return };
        let (name, rows) = match d {
            Details::Media(m) => (m.item.name.clone(), media_rows(m)),
            Details::Game { game, file } => {
                let mount = self.shared.mounts.lock().unwrap().get(&game.id).copied();
                (game.name.clone(), game_rows(game, mount, file))
            }
        };
        let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
        modal(ctx, "details", 500.0, |ui| {
            modal_title(ui, "Details");
            ui.label(RichText::new(truncate(&name, 56)).color(MUTED));
            ui.add_space(8.0);
            details_body(ui, &rows);
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.add(primary("Close")).clicked() {
                    close = true;
                }
                if ui.button("Copy").on_hover_text("Copy all of it as text").clicked() {
                    ctx.copy_text(rows_text(&rows));
                }
            });
        });
        if close {
            self.details = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(json: &str) -> Item {
        let base = r#""id":"ab12","name":"Trip day 3.mp4","size":3254780,"added":1773000000,"modified":1772000000,"sha256":"deadbeef""#;
        serde_json::from_str(&format!("{{{base},{json}}}")).unwrap()
    }

    fn details(item: Item) -> MediaDetails {
        MediaDetails { item, album: None, tags: Vec::new(), private: false, file: PathBuf::from(r"C:\Lib\objects\ab\ab12.bin") }
    }

    fn get<'a>(rows: &'a Rows, label: &str) -> Option<&'a str> {
        rows.iter().find(|(k, _)| *k == label).map(|(_, v)| v.as_str())
    }

    #[test]
    fn a_video_says_everything_known_about_it() {
        let it = item(
            r#""kind":"video","mime":"video/mp4",
               "media":{"w":1920,"h":1080,"dur":3725.0,"fps":29.97,"vcodec":"h264","vprofile":"High","acodec":"aac","rot":90},
               "resume":{"pos":125,"dur":3725,"at":1773000000},
               "subs":[{"id":"s1","name":"Trip.en.srt","sha256":"x"},{"id":"s2","name":"Trip.id.srt","sha256":"y"}]"#,
        );
        let rows = media_rows(&details(it));
        let want = [
            ("Name", "Trip day 3.mp4"),
            ("Type", "Video  ·  video/mp4"),
            ("Size", "3.1 MB (3,254,780 bytes)"),
            ("Dimensions", "1920×1080"),
            ("Duration", "1:02:05"),
            ("Frame rate", "29.97 fps"),
            ("Video codec", "h264  (High)"),
            ("Audio codec", "aac"),
            ("Turned", "90° when shown"),
            ("Album", "Unsorted"),
            ("Subtitles", "Trip.en.srt\nTrip.id.srt"),
            ("Resume at", "2:05 of 1:02:05"),
            ("Where", "Library"),
            ("Stored as", r"C:\Lib\objects\ab\ab12.bin"),
            ("SHA-256", "deadbeef"),
        ];
        for (label, value) in want {
            assert_eq!(get(&rows, label), Some(value), "{label}");
        }
        assert!(get(&rows, "Added").unwrap().contains("Mar 2026, "), "{rows:?}");
        assert!(get(&rows, "Last watched").unwrap().contains("2026"));
        assert_eq!(get(&rows, "Tags"), None, "nothing to say is not a row");
    }

    #[test]
    fn a_photo_leaves_out_what_only_videos_have_and_says_when_it_is_unread() {
        // Not looked at yet.
        let rows = media_rows(&details(item(r#""kind":"image","mime":"image/jpeg","resume":{"pos":5,"dur":9,"at":1}"#)));
        assert_eq!(get(&rows, "Type"), Some("Photo  ·  image/jpeg"));
        assert_eq!(get(&rows, "Dimensions"), Some("Not read yet"));
        for gone in ["Duration", "Frame rate", "Video codec", "Audio codec", "Resume at", "Last watched", "Subtitles"] {
            assert_eq!(get(&rows, gone), None, "{gone}");
        }
        // Looked at, but unreadable.
        let rows = media_rows(&details(item(r#""kind":"image","mime":"image/jpeg","media":{"w":0,"h":0}"#)));
        assert_eq!(get(&rows, "Dimensions"), Some("Could not be read"));

        // In an album, in the private vault: the album's name and tags.
        let mut d = details(item(r#""kind":"image","mime":"image/jpeg","media":{"w":4032,"h":3024}"#));
        (d.album, d.tags, d.private) = (Some("Bali".into()), vec!["beach".into(), "2024".into()], true);
        let rows = media_rows(&d);
        assert_eq!(get(&rows, "Dimensions"), Some("4032×3024  ·  12.2 MP"), "a photo has megapixels, not \"4K\"");
        let tiny = media_rows(&details(item(r#""kind":"image","mime":"image/png","media":{"w":100,"h":100}"#)));
        assert_eq!(get(&tiny, "Dimensions"), Some("100×100"));
        assert_eq!(get(&rows, "Album"), Some("Bali"));
        assert_eq!(get(&rows, "Tags"), Some("#beach  #2024"));
        assert_eq!(get(&rows, "Where"), Some("Private vault (encrypted)"));
    }

    fn game(json: &str) -> Game {
        let base = r#""id":"g1","name":"Cool Game","exe":"bin/Cool.exe","size":1073741824,"content":900000000,"added":1773000000"#;
        serde_json::from_str(&format!("{{{base},{json}}}")).unwrap()
    }

    #[test]
    fn a_game_says_what_it_is_and_whether_it_is_running() {
        let file = Path::new(r"C:\Vault\objects\g1\g1.bin");
        let g = game(r#""exes":["bin/Cool.exe","unins000.exe","Launcher.exe"],"letter":"G","tags":["rpg"],"icon":"i1""#);
        let rows = game_rows(&g, None, file);
        let want = [
            ("Name", "Cool Game"),
            ("Program", "bin/Cool.exe"),
            ("Other programs", "unins000.exe\nLauncher.exe"),
            ("Game files", "858.3 MB (900,000,000 bytes)"),
            ("Container", "1.0 GB (1,073,741,824 bytes)"),
            ("Last played", "Never"),
            ("Drive letter", "G:"),
            ("Status", "Not started"),
            ("Tags", "#rpg"),
            ("Cover", "The game's icon"),
            ("Stored as", r"C:\Vault\objects\g1\g1.bin"),
        ];
        for (label, value) in want {
            assert_eq!(get(&rows, label), Some(value), "{label}");
        }

        let running = games::Mount { letter: 'G', state: MountState::Running };
        let rows = game_rows(&game(r#""last_played":1773000000"#), Some(running), file);
        assert_eq!(get(&rows, "Status"), Some("Running · G:"));
        assert!(get(&rows, "Last played").unwrap().contains("2026"));
        assert_eq!(get(&rows, "Drive letter"), Some("Not chosen yet"));
        assert_eq!(get(&rows, "Other programs"), None);

        // A long list of programs is cut short.
        let exes: Vec<String> = (0..12).map(|n| format!("\"tool{n}.exe\"")).collect();
        let rows = game_rows(&game(&format!(r#""exes":[{}]"#, exes.join(","))), None, file);
        let other = get(&rows, "Other programs").unwrap();
        assert_eq!((other.lines().count(), other.lines().last()), (9, Some("+ 4 more")));
    }

    #[test]
    fn the_copied_text_has_a_line_per_row() {
        let rows: Rows = vec![("Name", "a.jpg".into()), ("Subtitles", "x.srt\ny.srt".into())];
        assert_eq!(rows_text(&rows), "Name: a.jpg\nSubtitles: x.srt\ny.srt");
    }

    /// The label column stays put and the long values (a hash, a path without spaces) wrap inside the dialog.
    #[test]
    fn long_values_wrap_inside_the_dialog_and_the_list_scrolls() {
        const W: f32 = 460.0;
        let mut rows = media_rows(&details(item(r#""kind":"image","mime":"image/jpeg","media":{"w":4032,"h":3024}"#)));
        rows.push(("SHA-256", "0123456789abcdef".repeat(4)));
        rows.push(("Stored as", format!(r"C:\Users\someone\Documents\Library\objects\{}\file.bin", "x".repeat(70))));
        let many: Rows = (0..60).map(|n| ("Row", format!("value {n}"))).collect();

        let ctx = egui::Context::default();
        let measure = |rows: &Rows| {
            let mut size = egui::Vec2::ZERO;
            let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 900.0))), ..Default::default() };
            for _ in 0..2 {
                let _ = ctx.run(raw.clone(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        size = ui
                            .scope(|ui| {
                                ui.set_max_width(W);
                                details_body(ui, rows);
                            })
                            .response
                            .rect
                            .size();
                    });
                });
            }
            size
        };
        let size = measure(&rows);
        assert!(size.x <= W + 0.5, "the rows are {} wide, in a dialog {W} wide", size.x);
        assert!(size.y > 100.0 && size.y <= BODY_H + 0.5, "{}", size.y);
        // Sixty rows don't make the dialog taller than its limit.
        assert!(measure(&many).y <= BODY_H + 0.5);
    }
}
