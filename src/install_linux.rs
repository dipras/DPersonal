//! Per-user install on Linux (no root):
//!   dpersonal --install     → ~/.local/bin/dpersonal, app menu entry, icon
//!   dpersonal --uninstall   → remove them (library and settings are kept)

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

use crate::config::{home, xdg_dir};
use crate::instance;

const ICON: &[u8] = include_bytes!("../icons/icon.png");

struct Paths {
    exe: PathBuf,
    desktop: PathBuf,
    icon: PathBuf,
}

fn paths() -> Paths {
    let data = xdg_dir("XDG_DATA_HOME", ".local/share");
    Paths {
        exe: home().join(".local/bin/dpersonal"),
        // Same name as the window's app id, so the taskbar shows the right icon.
        desktop: data.join("applications/dpersonal.desktop"),
        icon: data.join("icons/hicolor/512x512/apps/dpersonal.png"),
    }
}

/// Quote a path for the Exec key (Desktop Entry spec: string escapes on top of argument quoting).
fn exec_quote(p: &Path) -> String {
    let mut s = String::from("\"");
    for c in p.to_string_lossy().chars() {
        match c {
            '\\' => s.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                s.push_str(r"\\");
                s.push(c);
            }
            '%' => s.push_str("%%"),
            c => s.push(c),
        }
    }
    s.push('"');
    s
}

/// The icon is a full path: a running desktop can keep a cached "no such icon" for a new theme name.
fn desktop_entry(exe: &Path, icon: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=DPersonal\nComment=Media library with gallery and video player\n\
         Exec={}\nIcon={}\nTerminal=false\nCategories=Graphics;Viewer;\nStartupWMClass=dpersonal\n",
        exec_quote(exe),
        icon.to_string_lossy().replace('\\', r"\\")
    )
}

/// Write next to the target, then rename: works while the old program is still running.
fn put(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = path.parent().context("bad path")?;
    fs::create_dir_all(dir).with_context(|| format!("can't create {}", dir.display()))?;
    let tmp = path.with_extension("new");
    let res = fs::write(&tmp, bytes)
        .and_then(|_| fs::set_permissions(&tmp, fs::Permissions::from_mode(mode)))
        .and_then(|_| fs::rename(&tmp, path));
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res.with_context(|| format!("can't write {}", path.display()))
}

fn stop_running() -> Result<()> {
    if !instance::is_running() {
        return Ok(());
    }
    instance::signal(true);
    let t = Instant::now();
    while instance::is_running() {
        if t.elapsed() > Duration::from_secs(20) {
            bail!("DPersonal didn't close. Close it and try again.");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

pub fn install() -> Result<()> {
    stop_running()?;
    let p = paths();
    let me = fs::read(std::env::current_exe()?).context("can't read this program")?;
    put(&p.exe, &me, 0o755)?;
    put(&p.icon, ICON, 0o644)?;
    put(&p.desktop, desktop_entry(&p.exe, &p.icon).as_bytes(), 0o644)?;
    println!("DPersonal {} installed: {}", env!("CARGO_PKG_VERSION"), p.exe.display());
    let bin = p.exe.parent().unwrap();
    if !std::env::var_os("PATH").is_some_and(|v| std::env::split_paths(&v).any(|d| d == bin)) {
        println!("Start it from the app menu. For the `dpersonal` command, add {} to PATH.", bin.display());
    }
    if let Err(e) = crate::gl_video::load_libmpv() {
        println!("Videos won't play yet: {e}");
    }
    Ok(())
}

pub fn uninstall() -> Result<()> {
    stop_running()?;
    let p = paths();
    for f in [&p.desktop, &p.icon, &p.exe] {
        match fs::remove_file(f) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => bail!("can't delete {}: {e}", f.display()),
            _ => {}
        }
    }
    println!("DPersonal removed. Your library and settings are kept.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_entry_quotes_exec() {
        let e = desktop_entry(Path::new("/home/a b/.local/bin/dpersonal"), Path::new("/home/a b/i.png"));
        assert!(e.contains("\nExec=\"/home/a b/.local/bin/dpersonal\"\nIcon=/home/a b/i.png\n"), "{e}");
        assert_eq!(exec_quote(Path::new("/a%b$c")), r#""/a%%b\\$c""#);
    }
}
