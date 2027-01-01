//! Tray icon (Linux): the same as on Windows, through StatusNotifierItem on D-Bus, so no GTK is needed.
//! KDE shows it as it is; GNOME needs the AppIndicator extension. Without a tray the app works as before.
//!
//! Runs on threads of its own, so it stays up while the window is closed.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{MenuItem, StandardItem};

use crate::instance::Signal;
use crate::server;
use crate::shared::Shared;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Off,
    On,
    /// Switched on but not running (port taken, no network password…).
    Failed,
}

#[derive(Clone, PartialEq)]
struct State {
    kind: Kind,
    url: Option<String>,
    has_pw: bool,
    error: String,
}

impl State {
    fn read(st: &Shared) -> Self {
        let enabled = st.config.lock().unwrap().server_enabled;
        let kind = match (enabled, server::is_running()) {
            (_, true) => Kind::On,
            (true, false) => Kind::Failed,
            (false, false) => Kind::Off,
        };
        let error = if kind == Kind::Failed { server::last_error() } else { String::new() };
        Self { kind, url: server::url(), has_pw: st.library().has_password(), error }
    }

    /// The menu's first line.
    fn status(&self) -> String {
        match self.kind {
            Kind::On => "Phone access: on".into(),
            Kind::Off => "Phone access: off".into(),
            Kind::Failed => format!("Phone access: not running ({})", self.why()),
        }
    }

    fn why(&self) -> &'static str {
        if !self.has_pw {
            "set a network password"
        } else if self.error.is_empty() {
            "not running"
        } else {
            "see Settings"
        }
    }
}

struct Tray {
    state: State,
    shared: Arc<Shared>,
    on_signal: Arc<dyn Fn(Signal) + Send + Sync>,
    /// Kept: what is copied lasts only as long as whoever copied it.
    clipboard: Option<arboard::Clipboard>,
}

fn item(label: impl Into<String>, enabled: bool, activate: impl Fn(&mut Tray) + Send + 'static) -> MenuItem<Tray> {
    // A single underscore would mark a shortcut letter.
    let activate = Box::new(move |t: &mut Tray, _: Option<String>| activate(t));
    StandardItem { label: label.into().replace('_', "__"), enabled, activate, ..Default::default() }.into()
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "dpersonal".into()
    }

    fn title(&self) -> String {
        "DPersonal".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![icon(self.state.kind)]
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        let description = match self.state.kind {
            Kind::On => format!("Phone access on\n{}", self.state.url.as_deref().unwrap_or("")),
            Kind::Off => "Phone access off".into(),
            Kind::Failed => format!("Phone access failed, {}", self.state.why()),
        };
        ksni::ToolTip { title: "DPersonal".into(), description, ..Default::default() }
    }

    /// A click on the icon.
    fn activate(&mut self, _x: i32, _y: i32, _token: Option<String>) {
        (self.on_signal)(Signal::Show);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let s = &self.state;
        let off = s.kind == Kind::Off;
        // Switching on needs a network password, which is asked for in Settings.
        let toggle = match (off, s.has_pw) {
            (true, true) => "Turn on phone access",
            (true, false) => "Turn on phone access (set a network password first)",
            (false, _) => "Turn off phone access",
        };
        let mut menu = vec![item(s.status(), false, |_| {})];
        if let Some(url) = &s.url {
            menu.push(item(url.clone(), false, |_| {}));
        }
        menu.extend([
            MenuItem::Separator,
            item("Open DPersonal", true, |t| (t.on_signal)(Signal::Show)),
            item("Copy phone address", s.url.is_some(), |t| {
                let Some(url) = server::url() else { return };
                if t.clipboard.is_none() {
                    t.clipboard = arboard::Clipboard::new().ok();
                }
                if let Some(c) = &mut t.clipboard {
                    let _ = c.set_text(url);
                }
            }),
            item(toggle, !off || s.has_pw, |t| {
                // Starting and stopping the server waits for its thread: not in the tray's.
                let st = t.shared.clone();
                std::thread::spawn(move || {
                    let on = !st.config.lock().unwrap().server_enabled;
                    server::set_enabled(&st, on);
                    st.notify();
                });
            }),
            MenuItem::Separator,
            item("Quit DPersonal", true, |t| (t.on_signal)(Signal::Stop)),
        ]);
        menu
    }
}

static TRAY: Mutex<Option<Handle<Tray>>> = Mutex::new(None);

/// Create the tray icon. `on_signal` is what a second `dpersonal` would cause: Show or Stop.
pub fn start(shared: Arc<Shared>, on_signal: Arc<dyn Fn(Signal) + Send + Sync>) {
    let state = State::read(&shared);
    let tray = Tray { state: state.clone(), shared: shared.clone(), on_signal, clipboard: None };
    // A panel that isn't up yet (started at login) picks the icon up when it is.
    let Ok(handle) = tray.assume_sni_available(true).spawn() else { return }; // no D-Bus: do without
    *TRAY.lock().unwrap() = Some(handle.clone());

    // Keeps the icon and menu up to date.
    std::thread::spawn(move || {
        let mut last = state;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let now = State::read(&shared);
            if now != last {
                last = now.clone();
                // None: the tray is gone.
                if handle.update(|t| t.state = now).is_none() {
                    break;
                }
            }
        }
    });
}

/// Remove the icon.
pub fn stop() {
    if let Some(handle) = TRAY.lock().unwrap().take() {
        handle.shutdown().wait();
    }
}

/// Nothing to do here: a thread of the tray's own keeps it up to date.
pub fn refresh() {}

/// The app icon with a status dot: green on, grey off, red when it should run but doesn't.
fn icon(kind: Kind) -> ksni::Icon {
    const SIZE: u32 = 32;
    let base = image::load_from_memory(include_bytes!("../icons/icon.png")).map(|i| i.to_rgba8()).unwrap_or_else(|_| image::RgbaImage::new(SIZE, SIZE));
    let mut img = image::imageops::resize(&base, SIZE, SIZE, image::imageops::FilterType::Lanczos3);
    let fill = match kind {
        Kind::On => [63, 185, 80],
        Kind::Off => [139, 148, 158],
        Kind::Failed => [248, 81, 73],
    };
    let (cx, cy, r) = (SIZE as f32 - 8.5, SIZE as f32 - 8.5, 7.5);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            if d <= r {
                // Dark rim so the dot reads on light and dark panels.
                let [pr, pg, pb] = if d > r - 1.8 { [22, 27, 34] } else { fill };
                img.put_pixel(x, y, image::Rgba([pr, pg, pb, 255]));
            }
        }
    }
    // The protocol wants ARGB.
    let data = img.pixels().flat_map(|p| [p[3], p[0], p[1], p[2]]).collect();
    ksni::Icon { width: SIZE as i32, height: SIZE as i32, data }
}
