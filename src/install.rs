//! Install / uninstall: program folder, Start Menu + Desktop shortcuts, PATH, Apps & features entry.
//!
//! One exe, role by name:
//!   *setup*.exe (or --install)   → installer window
//!   dpersonal --uninstall         → remove shortcuts, PATH entry and the program folder (library is kept)
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use eframe::egui::{self, Color32, RichText};
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::Storage::FileSystem::{GetFileAttributesW, SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM, INVALID_FILE_ATTRIBUTES};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_EXPAND_SZ,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE};


pub const EXE_NAME: &str = "dpersonal.exe";
const DLL_NAME: &str = "libmpv-2.dll";

/// libmpv bundled into release builds (see build.rs), so the setup is a single file.
#[cfg(embed_mpv)]
const MPV_DLL: Option<&[u8]> = Some(include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/lib/libmpv-2.dll")));
#[cfg(not(embed_mpv))]
const MPV_DLL: Option<&[u8]> = None;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn install_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".")).join("DPersonal")
}

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().to_lowercase();
    norm(a) == norm(b)
}

/// This exe is the setup (named *setup*.exe).
pub fn is_setup_exe() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().to_lowercase()))
        .is_some_and(|s| s.contains("setup"))
}

/// Mark a file/folder Hidden + System (not shown in Explorer, not indexed).
pub fn hide(path: &Path) {
    let w = wide(&path.to_string_lossy());
    unsafe {
        let attrs = GetFileAttributesW(w.as_ptr());
        if attrs != INVALID_FILE_ATTRIBUTES {
            SetFileAttributesW(w.as_ptr(), attrs | FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM);
        }
    }
}

/// Undo `hide`.
pub fn unhide(path: &Path) {
    let w = wide(&path.to_string_lossy());
    unsafe {
        let attrs = GetFileAttributesW(w.as_ptr());
        if attrs != INVALID_FILE_ATTRIBUTES {
            SetFileAttributesW(w.as_ptr(), attrs & !(FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM));
        }
    }
}

// ------------------------------------------------------------ user PATH

struct EnvKey(HKEY);

impl EnvKey {
    fn open() -> Result<Self> {
        let mut key: HKEY = std::ptr::null_mut();
        let sub = wide("Environment");
        let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ | KEY_WRITE, &mut key) };
        if rc != ERROR_SUCCESS {
            bail!("can't open user environment (error {rc})");
        }
        Ok(Self(key))
    }

    fn get_path(&self) -> Result<String> {
        let name = wide("Path");
        let mut ty = 0u32;
        let mut size = 0u32;
        let rc = unsafe { RegQueryValueExW(self.0, name.as_ptr(), std::ptr::null(), &mut ty, std::ptr::null_mut(), &mut size) };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(String::new());
        }
        if rc != ERROR_SUCCESS {
            bail!("can't read PATH (error {rc})");
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2) + 1];
        let rc = unsafe { RegQueryValueExW(self.0, name.as_ptr(), std::ptr::null(), &mut ty, buf.as_mut_ptr() as *mut u8, &mut size) };
        if rc != ERROR_SUCCESS {
            bail!("can't read PATH (error {rc})");
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Ok(String::from_utf16_lossy(&buf[..len]))
    }

    fn set_path(&self, value: &str) -> Result<()> {
        let name = wide("Path");
        let data = wide(value);
        let rc = unsafe { RegSetValueExW(self.0, name.as_ptr(), 0, REG_EXPAND_SZ, data.as_ptr() as *const u8, (data.len() * 2) as u32) };
        if rc != ERROR_SUCCESS {
            bail!("can't write PATH (error {rc})");
        }
        Ok(())
    }
}

impl Drop for EnvKey {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

fn norm_entry(s: &str) -> String {
    s.trim().trim_end_matches('\\').to_lowercase()
}

/// New PATH value with `dir` added/removed, or None if nothing changes.
fn path_with(current: &str, dir: &str, add: bool) -> Option<String> {
    let target = norm_entry(dir);
    let mut parts: Vec<String> = current.split(';').filter(|p| !p.trim().is_empty()).map(str::to_string).collect();
    let present = parts.iter().any(|p| norm_entry(p) == target);
    if add == present {
        return None;
    }
    if add {
        parts.push(dir.to_string());
    } else {
        parts.retain(|p| norm_entry(p) != target);
    }
    Some(parts.join(";"))
}

#[cfg(test)]
mod tests {
    use super::path_with;

    #[test]
    fn user_path_edit() {
        let dir = r"C:\Users\x\AppData\Local\DPersonal";
        assert_eq!(path_with("", dir, true).as_deref(), Some(dir));
        assert_eq!(path_with(r"C:\a;%USERPROFILE%\bin", dir, true).unwrap(), format!(r"C:\a;%USERPROFILE%\bin;{dir}"));
        assert_eq!(path_with(&format!(r"C:\a;{}\;", dir.to_lowercase()), dir, true), None, "already there");
        assert_eq!(path_with(&format!(r"C:\a;{dir};C:\b"), dir, false).as_deref(), Some(r"C:\a;C:\b"));
        assert_eq!(path_with(r"C:\a", dir, false), None);
    }
}

/// Add (true) or remove (false) a folder in the user PATH. Returns true if PATH changed.
fn edit_user_path(dir: &Path, add: bool) -> Result<bool> {
    let key = EnvKey::open()?;
    let Some(new) = path_with(&key.get_path()?, &dir.to_string_lossy(), add) else { return Ok(false) };
    key.set_path(&new)?;
    // Tell Explorer so new terminals pick up the change.
    let env = wide("Environment");
    unsafe {
        SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, env.as_ptr() as isize, SMTO_ABORTIFHUNG, 3000, std::ptr::null_mut());
    }
    Ok(true)
}

// ------------------------------------------------------------ install / uninstall

pub struct Report {
    pub dir: PathBuf,
    pub dll: bool,
    pub shortcuts: bool,
}

const UNINSTALL_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\DPersonal";

fn hidden_cmd(program: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut c = std::process::Command::new(program);
    c.creation_flags(CREATE_NO_WINDOW);
    c
}

/// Start Menu (+ Desktop) shortcuts, or remove both.
fn shortcuts(exe: &Path, add: bool, desktop: bool) -> bool {
    let script = if add {
        r#"$w = New-Object -ComObject WScript.Shell
$dirs = @([Environment]::GetFolderPath('Programs'))
$desk = Join-Path ([Environment]::GetFolderPath('Desktop')) 'DPersonal.lnk'
if ($env:DP_DESKTOP -eq '1') { $dirs += [Environment]::GetFolderPath('Desktop') } else { Remove-Item -LiteralPath $desk -ErrorAction SilentlyContinue }
foreach ($d in $dirs) {
  $s = $w.CreateShortcut((Join-Path $d 'DPersonal.lnk'))
  $s.TargetPath = $env:DP_EXE; $s.WorkingDirectory = Split-Path $env:DP_EXE; $s.IconLocation = "$($env:DP_EXE),0"; $s.Save()
}"#
    } else {
        r#"foreach ($d in @([Environment]::GetFolderPath('Programs'), [Environment]::GetFolderPath('Desktop'))) {
  Remove-Item -LiteralPath (Join-Path $d 'DPersonal.lnk') -ErrorAction SilentlyContinue
}"#
    };
    hidden_cmd("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("DP_EXE", exe)
        .env("DP_DESKTOP", if desktop { "1" } else { "0" })
        .status()
        .is_ok_and(|s| s.success())
}

/// Entry in Settings → Apps (uninstall runs `dpersonal --uninstall`).
fn register(exe: &Path, add: bool) {
    let exe = exe.display().to_string();
    if !add {
        let _ = hidden_cmd("reg").args(["delete", UNINSTALL_KEY, "/f"]).status();
        return;
    }
    let values = [
        ("DisplayName", "REG_SZ", "DPersonal".to_string()),
        ("DisplayIcon", "REG_SZ", exe.clone()),
        ("Publisher", "REG_SZ", "DPersonal".to_string()),
        ("UninstallString", "REG_SZ", format!("\"{exe}\" --uninstall")),
        ("NoModify", "REG_DWORD", "1".to_string()),
        ("NoRepair", "REG_DWORD", "1".to_string()),
    ];
    for (name, kind, data) in values {
        let _ = hidden_cmd("reg").args(["add", UNINSTALL_KEY, "/v", name, "/t", kind, "/d", &data, "/f"]).status();
    }
}

/// Already installed (this run is an update).
pub fn is_installed() -> bool {
    install_dir().join(EXE_NAME).is_file()
}

pub const STEPS: [&str; 4] = ["Closing DPersonal", "Copying files", "Adding shortcuts", "Registering"];

/// `step(i)` before each of `STEPS`.
pub fn install(desktop: bool, step: &dyn Fn(usize)) -> Result<Report> {
    use std::time::{Duration, Instant};
    let dir = install_dir();
    let exe = dir.join(EXE_NAME);
    let me = std::env::current_exe()?;

    step(0);
    if crate::instance::is_running() || crate::instance::legacy_running() {
        crate::instance::signal(true);
        crate::instance::legacy_stop();
        let t = Instant::now();
        let running = || crate::instance::is_running() || crate::instance::legacy_running();
        while running() && t.elapsed() < Duration::from_secs(15) {
            std::thread::sleep(Duration::from_millis(200));
        }
        if running() {
            bail!("DPersonal didn't close. Close it and try again.");
        }
    }
    // The old exe can stay locked for a moment after the process exits.
    if exe.is_file() && !same_path(&me, &exe) {
        let t = Instant::now();
        while std::fs::OpenOptions::new().write(true).open(&exe).is_err() {
            if t.elapsed() > Duration::from_secs(10) {
                bail!("dpersonal.exe is in use. Close DPersonal and try again.");
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    step(1);
    std::fs::create_dir_all(&dir).context("can't create the program folder")?;
    // Older versions hid the program folder.
    unhide(&dir);
    if !same_path(&me, &exe) {
        std::fs::copy(&me, &exe).context("can't copy dpersonal.exe")?;
    }

    let dll_dst = dir.join(DLL_NAME);
    let dll = match MPV_DLL {
        Some(bytes) => std::fs::write(&dll_dst, bytes).map(|_| true).unwrap_or(dll_dst.is_file()),
        None => {
            let src = [me.parent().map(|p| p.join(DLL_NAME)), std::env::current_dir().ok().map(|d| d.join("lib").join(DLL_NAME))]
                .into_iter()
                .flatten()
                .find(|p| p.is_file() && !same_path(p, &dll_dst));
            match src {
                Some(s) => std::fs::copy(s, &dll_dst).is_ok(),
                None => dll_dst.is_file(),
            }
        }
    };

    step(2);
    let shortcuts = shortcuts(&exe, true, desktop);

    step(3);
    edit_user_path(&dir, true)?;
    register(&exe, true);
    remove_legacy();
    Ok(Report { dir, dll, shortcuts })
}

// ------------------------------------------------------------ old name (DPersonel ≤ 0.1)

fn legacy_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".")).join("DPersonel")
}

/// DPersonel (the old name) is installed.
pub fn has_legacy() -> bool {
    legacy_dir().join("dpersonel.exe").is_file()
}

/// Remove the old install: shortcuts, Apps entry, PATH entry, program folder. Its data was moved by `config::migrate_legacy`.
fn remove_legacy() {
    let dir = legacy_dir();
    let _ = edit_user_path(&dir, false);
    let _ = hidden_cmd("reg").args(["delete", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\DPersonel", "/f"]).status();
    let script = r#"foreach ($d in @([Environment]::GetFolderPath('Programs'), [Environment]::GetFolderPath('Desktop'))) {
  Remove-Item -LiteralPath (Join-Path $d 'DPersonel.lnk') -ErrorAction SilentlyContinue
}"#;
    let _ = hidden_cmd("powershell").args(["-NoProfile", "-NonInteractive", "-Command", script]).status();
    if dir.is_dir() {
        let cmd = format!("timeout /t 2 /nobreak >nul & attrib -h -s \"{0}\" & rmdir /s /q \"{0}\"", dir.display());
        let _ = hidden_cmd("cmd").args(["/c", &cmd]).spawn();
    }
}

/// Remove shortcuts, PATH entry, Apps entry and the program folder (after this process exits). Library and settings stay.
pub fn uninstall() -> Result<()> {
    let dir = install_dir();
    let exe = dir.join(EXE_NAME);
    edit_user_path(&dir, false)?;
    shortcuts(&exe, false, false);
    register(&exe, false);
    if dir.is_dir() {
        let cmd = format!("timeout /t 2 /nobreak >nul & attrib -h -s \"{0}\" & rmdir /s /q \"{0}\"", dir.display());
        hidden_cmd("cmd").args(["/c", &cmd]).spawn().context("can't remove the program folder")?;
    }
    Ok(())
}
/// The Desktop shortcut exists (an update keeps what the user chose at install time).
fn desktop_shortcut_exists() -> bool {
    let script = "if (Test-Path -LiteralPath (Join-Path ([Environment]::GetFolderPath('Desktop')) 'DPersonal.lnk')) { exit 0 } else { exit 1 }";
    hidden_cmd("powershell").args(["-NoProfile", "-NonInteractive", "-Command", script]).status().map(|s| s.success()).unwrap_or(false)
}

/// `dpersonal-setup.exe --update`, started by the program itself after it downloaded a new version: install over the
/// old one without a window (the running program is closed first), then start it again.
pub fn run_update() {
    match install(desktop_shortcut_exists(), &|_| {}) {
        Ok(r) if r.dll => launch(&r.dir),
        Ok(r) => message(rfd::MessageLevel::Warning, &format!("DPersonal was updated, but libmpv-2.dll is missing: copy it to {} to play videos.", r.dir.display())),
        Err(e) => message(rfd::MessageLevel::Error, &format!("The update didn't finish: {e:#}\n\nClose DPersonal and run the new setup again, or download it from the release page.")),
    }
}

fn message(level: rfd::MessageLevel, text: &str) {
    rfd::MessageDialog::new().set_title("DPersonal").set_level(level).set_description(text).show();
}

pub fn uninstall_interactive() {
    let confirm = rfd::MessageDialog::new()
        .set_title("DPersonal")
        .set_description("Uninstall DPersonal?\nYour library and settings are kept.")
        .set_buttons(rfd::MessageButtons::YesNo)
        .show();
    if confirm != rfd::MessageDialogResult::Yes {
        return;
    }
    let (level, text) = match uninstall() {
        Ok(()) => (rfd::MessageLevel::Info, "Uninstalled.".to_string()),
        Err(e) => (rfd::MessageLevel::Error, format!("Uninstall failed: {e:#}")),
    };
    rfd::MessageDialog::new().set_title("DPersonal").set_level(level).set_description(text).show();
}

// ------------------------------------------------------------ setup window

const BG: Color32 = Color32::from_rgb(21, 24, 30);
const SURFACE: Color32 = Color32::from_rgb(30, 34, 42);
const ACCENT: Color32 = Color32::from_rgb(91, 140, 255);
const MUTED: Color32 = Color32::from_rgb(140, 147, 160);
const OK: Color32 = Color32::from_rgb(62, 207, 142);
const WARN: Color32 = Color32::from_rgb(245, 183, 74);
const DANGER: Color32 = Color32::from_rgb(255, 99, 112);
const ICON_PNG: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/icons/icon.png"));

enum Msg {
    Step(usize),
    Done(Result<Report, String>),
}

enum Stage {
    Ready,
    Working { step: usize, rx: std::sync::mpsc::Receiver<Msg> },
    Done(Report),
    Failed(String),
}

struct Setup {
    stage: Stage,
    update: bool,
    desktop: bool,
    open_after: bool,
    icon: Option<egui::TextureHandle>,
}

fn primary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).color(Color32::WHITE).strong()).fill(ACCENT).min_size(egui::vec2(124.0, 34.0))
}

fn secondary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(text).min_size(egui::vec2(90.0, 34.0))
}

fn launch(dir: &Path) {
    let _ = std::process::Command::new(dir.join(EXE_NAME)).current_dir(dir).spawn();
}

impl Setup {
    /// Install on a worker thread; the window stays responsive and shows each step.
    fn start(&mut self, ctx: &egui::Context) {
        let (tx, rx) = std::sync::mpsc::channel();
        let (desktop, ctx) = (self.desktop, ctx.clone());
        std::thread::spawn(move || {
            let (step_tx, c) = (tx.clone(), ctx.clone());
            let res = install(desktop, &move |i| {
                let _ = step_tx.send(Msg::Step(i));
                c.request_repaint();
            });
            let _ = tx.send(Msg::Done(res.map_err(|e| format!("{e:#}"))));
            ctx.request_repaint();
        });
        self.stage = Stage::Working { step: 0, rx };
    }

    fn header(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if let Some(t) = &self.icon {
                ui.add(egui::Image::new(t).fit_to_exact_size(egui::vec2(44.0, 44.0)));
                ui.add_space(4.0);
            }
            ui.vertical(|ui| {
                ui.label(RichText::new("DPersonal").size(22.0).strong().color(Color32::WHITE));
                ui.label(RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION"))).color(MUTED).small());
            });
        });
    }
}

impl eframe::App for Setup {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let mut next: Option<Stage> = None;
        if let Stage::Working { step, rx } = &mut self.stage {
            while let Ok(m) = rx.try_recv() {
                match m {
                    Msg::Step(i) => *step = i,
                    Msg::Done(Ok(r)) => next = Some(Stage::Done(r)),
                    Msg::Done(Err(e)) => next = Some(Stage::Failed(e)),
                }
            }
        }
        if let Some(s) = next {
            if let (Stage::Done(r), true) = (&s, self.open_after) {
                if r.dll {
                    launch(&r.dir);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            self.stage = s;
        }

        let (mut start, mut close) = (false, false);
        let label = if self.update { "Update" } else { "Install" };
        egui::TopBottomPanel::bottom("buttons")
            .frame(egui::Frame::default().fill(SURFACE).inner_margin(egui::Margin::symmetric(24, 14)))
            .show(ctx, |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| match &self.stage {
                    Stage::Ready => {
                        if ui.add(primary_button(label)).clicked() {
                            start = true;
                        }
                        if ui.add(secondary_button("Cancel")).clicked() {
                            close = true;
                        }
                    }
                    Stage::Working { .. } => {
                        ui.add_enabled(false, primary_button(if self.update { "Updating…" } else { "Installing…" }));
                    }
                    Stage::Done(r) => {
                        if ui.add(primary_button("Open DPersonal")).clicked() {
                            launch(&r.dir);
                            close = true;
                        }
                        if ui.add(secondary_button("Close")).clicked() {
                            close = true;
                        }
                    }
                    Stage::Failed(_) => {
                        if ui.add(primary_button("Try again")).clicked() {
                            start = true;
                        }
                        if ui.add(secondary_button("Close")).clicked() {
                            close = true;
                        }
                    }
                });
            });

        egui::CentralPanel::default().frame(egui::Frame::default().fill(BG).inner_margin(egui::Margin::symmetric(24, 20))).show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            self.header(ui);
            ui.add_space(12.0);
            match &self.stage {
                Stage::Ready => {
                    if self.update {
                        ui.label(RichText::new(if has_legacy() { "Replaces DPersonel (the old name)" } else { "Update the installed version" }).strong());
                        ui.label(RichText::new("Your library, private vault and settings stay as they are.").color(MUTED));
                    } else {
                        ui.label(RichText::new("Install for this Windows user").strong());
                        ui.label(RichText::new("No admin rights needed. Uninstall from Settings → Apps.").color(MUTED));
                    }
                    if crate::instance::is_running() {
                        ui.label(RichText::new("DPersonal is running. It will be closed first.").color(WARN));
                    }
                    ui.add_space(4.0);
                    ui.checkbox(&mut self.desktop, "Desktop shortcut");
                    ui.checkbox(&mut self.open_after, "Open DPersonal when done");
                }
                Stage::Working { step, .. } => {
                    for (i, name) in STEPS.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.add_sized([18.0, 18.0], |ui: &mut egui::Ui| {
                                if i < *step {
                                    ui.label(RichText::new(crate::fonts::icon::CHECK).color(OK))
                                } else if i == *step {
                                    ui.add(egui::Spinner::new().size(14.0))
                                } else {
                                    ui.label(RichText::new("·").color(MUTED))
                                }
                            });
                            let text = RichText::new(*name);
                            ui.label(if i == *step { text.strong() } else { text.color(MUTED) });
                        });
                    }
                }
                Stage::Done(r) => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(crate::fonts::icon::CHECK).size(20.0).color(OK));
                        ui.label(RichText::new(if self.update { "DPersonal is updated" } else { "DPersonal is installed" }).size(16.0).strong());
                    });
                    if r.shortcuts {
                        ui.label(RichText::new("Find it in the Start Menu. You can delete this setup file.").color(MUTED));
                    } else {
                        ui.label(RichText::new(format!("Couldn't add shortcuts. Start {}", r.dir.join(EXE_NAME).display())).color(WARN));
                    }
                    if !r.dll {
                        ui.label(RichText::new(format!("libmpv-2.dll is missing: copy it to {} to play videos.", r.dir.display())).color(WARN));
                    }
                }
                Stage::Failed(e) => {
                    ui.label(RichText::new(if self.update { "Update failed" } else { "Install failed" }).size(16.0).strong().color(DANGER));
                    ui.label(e.as_str());
                }
            }
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                ui.label(RichText::new(install_dir().display().to_string()).color(MUTED).small());
            });
        });

        if start {
            self.start(ctx);
        }
        if close {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

pub fn run_setup() -> eframe::Result<()> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("DPersonal Setup")
        .with_inner_size([460.0, 340.0])
        .with_resizable(false)
        .with_maximize_button(false);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(ICON_PNG) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions { viewport, centered: true, renderer: eframe::Renderer::Glow, ..Default::default() };
    eframe::run_native(
        "DPersonal Setup",
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_fonts(crate::fonts::definitions());
            let mut visuals = egui::Visuals::dark();
            visuals.panel_fill = BG;
            visuals.selection.bg_fill = ACCENT;
            cc.egui_ctx.set_visuals(visuals);
            let icon = eframe::icon_data::from_png_bytes(ICON_PNG).ok().map(|d| {
                let img = egui::ColorImage::from_rgba_unmultiplied([d.width as usize, d.height as usize], &d.rgba);
                cc.egui_ctx.load_texture("setup-icon", img, egui::TextureOptions::LINEAR)
            });
            Ok(Box::new(Setup { stage: Stage::Ready, update: is_installed() || has_legacy(), desktop: true, open_after: true, icon }))
        }),
    )
}

