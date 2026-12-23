//! Tray icon (Windows): shows at a glance whether phone access is on, and the common actions.
//!
//! Lives on the main thread for the whole process. Its messages are read by winit's loop while the
//! window is open and by `background::wait` while it isn't. `refresh` is called from both places.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::instance::Signal;
use crate::server;
use crate::shared::Shared;

const ID_OPEN: &str = "open";
const ID_COPY: &str = "copy";
const ID_TOGGLE: &str = "toggle";
const ID_QUIT: &str = "quit";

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

struct Tray {
    icon: TrayIcon,
    status: MenuItem,
    address: MenuItem,
    copy: MenuItem,
    toggle: MenuItem,
    shared: Arc<Shared>,
    last: Option<State>,
    has_pw: bool,
    pw_checked: Option<Instant>,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

/// Create the tray icon. `on_signal` is what a second `dpersonal` would cause: Show or Stop.
pub fn start(shared: Arc<Shared>, on_signal: Arc<dyn Fn(Signal) + Send + Sync>) {
    let status = MenuItem::new("Phone access: off", false, None);
    let address = MenuItem::new("", false, None);
    let open = MenuItem::with_id(ID_OPEN, "Open DPersonal", true, None);
    let copy = MenuItem::with_id(ID_COPY, "Copy phone address", false, None);
    let toggle = MenuItem::with_id(ID_TOGGLE, "Turn on phone access", true, None);
    let quit = MenuItem::with_id(ID_QUIT, "Quit DPersonal", true, None);
    let menu = Menu::new();
    let (sep1, sep2) = (PredefinedMenuItem::separator(), PredefinedMenuItem::separator());
    let _ = menu.append_items(&[&status, &address, &sep1, &open, &copy, &toggle, &sep2, &quit]);

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip("DPersonal")
        .with_icon(icon(Kind::Off))
        .build();
    let Ok(icon) = tray else { return }; // no tray (e.g. no shell yet): the app works without it

    {
        let (st, sig) = (shared.clone(), on_signal.clone());
        MenuEvent::set_event_handler(Some(move |e: MenuEvent| match e.id.0.as_str() {
            ID_OPEN => sig(Signal::Show),
            ID_QUIT => sig(Signal::Stop),
            ID_COPY => {
                if let Some(u) = server::url() {
                    copy_text(&u);
                }
            }
            ID_TOGGLE => {
                // Starting and stopping the server waits for its thread: not in the message loop.
                let st = st.clone();
                std::thread::spawn(move || {
                    let on = !st.config.lock().unwrap().server_enabled;
                    server::set_enabled(&st, on);
                    st.notify();
                });
            }
            _ => {}
        }));
    }
    {
        let sig = on_signal;
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| match e {
            TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }
            | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } => sig(Signal::Show),
            _ => {}
        }));
    }
    TRAY.with(|t| *t.borrow_mut() = Some(Tray { icon, status, address, copy, toggle, shared, last: None, has_pw: false, pw_checked: None }));
    refresh();
}

/// Remove the icon (otherwise it lingers until the mouse passes over it).
pub fn stop() {
    TRAY.with(|t| *t.borrow_mut() = None);
}

/// Bring the icon and menu up to date. Cheap; call as often as convenient, on the main thread.
pub fn refresh() {
    TRAY.with(|t| {
        let mut t = t.borrow_mut();
        let Some(t) = t.as_mut() else { return };
        if t.pw_checked.is_none_or(|at| at.elapsed() > Duration::from_secs(3)) {
            t.has_pw = t.shared.library().has_password();
            t.pw_checked = Some(Instant::now());
        }
        let enabled = t.shared.config.lock().unwrap().server_enabled;
        let running = server::is_running();
        let kind = match (enabled, running) {
            (_, true) => Kind::On,
            (true, false) => Kind::Failed,
            (false, false) => Kind::Off,
        };
        let state = State { kind, url: server::url(), has_pw: t.has_pw, error: if kind == Kind::Failed { server::last_error() } else { String::new() } };
        if t.last.as_ref() == Some(&state) {
            return;
        }
        t.apply(&state);
        t.last = Some(state);
    });
}

impl Tray {
    fn apply(&mut self, s: &State) {
        let prev = self.last.as_ref().map(|l| l.kind);
        if prev != Some(s.kind) {
            let _ = self.icon.set_icon(Some(icon(s.kind)));
        }
        let (status, tip) = match s.kind {
            Kind::On => ("Phone access: on".to_string(), format!("DPersonal: phone access on\n{}", s.url.as_deref().unwrap_or(""))),
            Kind::Off => ("Phone access: off".to_string(), "DPersonal: phone access off".to_string()),
            Kind::Failed => {
                let why = if !s.has_pw { "set a network password" } else if s.error.is_empty() { "not running" } else { "see Settings" };
                (format!("Phone access: not running ({why})"), format!("DPersonal: phone access failed, {why}"))
            }
        };
        let _ = self.icon.set_tooltip(Some(tip));
        self.status.set_text(status);
        self.address.set_text(s.url.as_deref().unwrap_or(""));
        self.address.set_enabled(false);
        self.copy.set_enabled(s.url.is_some());
        let off = s.kind == Kind::Off;
        self.toggle.set_text(if off { "Turn on phone access" } else { "Turn off phone access" });
        // Switching on needs a network password, which is asked for in Settings.
        self.toggle.set_enabled(!off || s.has_pw);
        if off && !s.has_pw {
            self.toggle.set_text("Turn on phone access (set a network password first)");
        }
    }
}

/// Windows' own `clip`: no clipboard code, and the address is plain ASCII.
fn copy_text(text: &str) {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    let Ok(mut child) = Command::new("clip").stdin(Stdio::piped()).creation_flags(0x0800_0000).spawn() else { return };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
    }
    let _ = child.wait();
}

/// The app icon with a status dot: green on, grey off, red when it should run but doesn't.
fn icon(kind: Kind) -> Icon {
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
                // Dark rim so the dot reads on light and dark taskbars.
                let [pr, pg, pb] = if d > r - 1.8 { [22, 27, 34] } else { fill };
                img.put_pixel(x, y, image::Rgba([pr, pg, pb, 255]));
            }
        }
    }
    Icon::from_rgba(img.into_raw(), SIZE, SIZE).expect("icon size matches")
}
