//! Games in VeraCrypt containers: create, mount, run, auto-unmount.
//!
//! One container per game, stored as objects/xx/<id>.bin (NTFS, AES, SHA-512).
//! Its password is derived from the vault master key and never touches disk.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED, WAIT_TIMEOUT};
use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetLogicalDrives};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Shell::{ShellExecuteExW, ShellExecuteW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};
use zeroize::Zeroizing;

use crate::crypto;
use crate::importer::Progress;
use crate::index::Game;
use crate::shared::{now, Session, Shared};

const MIB: u64 = 1024 * 1024;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// The error when the UAC prompt is declined; a queue of games stops on it instead of asking again.
const DECLINED: &str = "Admin permission declined";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MountState {
    Mounting,
    Running,
    Browsing,
    Unmounting,
}

#[derive(Clone, Copy, Debug)]
pub struct Mount {
    pub letter: char,
    pub state: MountState,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ------------------------------------------------------------ VeraCrypt CLI

pub struct VeraCrypt {
    exe: PathBuf,
    format: PathBuf,
}

impl VeraCrypt {
    /// Install folder from the registry (any location), then the default Program Files folders.
    pub fn find() -> Option<Self> {
        let defaults =
            ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"].iter().filter_map(std::env::var_os).map(|d| PathBuf::from(d).join("VeraCrypt"));
        registry_dir()
            .into_iter()
            .chain(defaults)
            .find(|d| d.join("VeraCrypt.exe").is_file() && d.join("VeraCrypt Format.exe").is_file())
            .map(|d| Self { exe: d.join("VeraCrypt.exe"), format: d.join("VeraCrypt Format.exe") })
    }

    pub fn require() -> Result<Self> {
        Self::find().ok_or_else(|| anyhow!("VeraCrypt is not installed"))
    }

    fn run(&self, args: &[&str]) -> Result<()> {
        let st = std::process::Command::new(&self.exe)
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .context("can't start VeraCrypt")?;
        if !st.success() {
            bail!("VeraCrypt failed (exit {})", st.code().unwrap_or(-1));
        }
        Ok(())
    }

    /// New NTFS container. Runs elevated (NTFS formatting needs admin): one UAC prompt.
    fn create(&self, path: &Path, size: u64, password: &str, mut tick: impl FnMut()) -> Result<()> {
        let params = format!(
            "/create \"{}\" /size {}M /password {} /encryption AES /hash sha512 /filesystem NTFS /silent /force",
            path.display(),
            size / MIB,
            password
        );
        let code = run_elevated(&self.format, &params, &mut tick)?;
        let len = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        if code != 0 || len < size {
            bail!("VeraCrypt Format failed (exit {code})");
        }
        Ok(())
    }

    fn mount(&self, path: &Path, letter: char, password: &str) -> Result<()> {
        let (p, l) = (path.to_string_lossy(), letter.to_string());
        let args =
            ["/volume", &p, "/letter", &l, "/password", password, "/hash", "sha512", "/quit", "/silent", "/history", "n", "/cache", "n", "/nowaitdlg", "y"];
        self.run(&args).context("mount failed")?;
        let t = Instant::now();
        while !drive_present(letter) {
            if t.elapsed() > Duration::from_secs(10) {
                bail!("mount failed: {letter}: did not appear");
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(())
    }

    fn dismount(&self, letter: char, force: bool) -> Result<()> {
        let l = letter.to_string();
        let mut args = vec!["/dismount", l.as_str(), "/quit", "/silent"];
        if force {
            args.push("/force");
        }
        let _ = self.run(&args);
        if drive_present(letter) {
            bail!("{letter}: is in use");
        }
        Ok(())
    }

    /// Normal dismount, retried while files are still being closed; then forced.
    fn unmount(&self, letter: char) -> Result<()> {
        for _ in 0..8 {
            if self.dismount(letter, false).is_ok() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        self.dismount(letter, true)
    }
}

/// VeraCrypt's folder from its .hc file association: "E:\app\VeraCrypt\VeraCrypt.exe" /v "%1".
fn registry_dir() -> Option<PathBuf> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ};
    let sub = wide(r"SOFTWARE\Classes\VeraCryptVolume\Shell\open\command");
    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        let mut buf = [0u16; 1024];
        let mut size = (buf.len() * 2) as u32;
        let rc = unsafe {
            RegGetValueW(root, sub.as_ptr(), std::ptr::null(), RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut size)
        };
        if rc != 0 {
            continue;
        }
        let cmd = String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)]);
        if let Some(dir) = exe_from_command(&cmd).and_then(|p| p.parent().map(Path::to_path_buf)) {
            return Some(dir);
        }
    }
    None
}

/// First token of a command line, quoted or not.
fn exe_from_command(cmd: &str) -> Option<PathBuf> {
    let cmd = cmd.trim();
    let exe = match cmd.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?,
        None => cmd.split(' ').next()?,
    };
    (!exe.is_empty()).then(|| PathBuf::from(exe))
}

/// ShellExecuteEx "runas" and wait; `tick` runs every 250 ms. Returns the exit code.
fn run_elevated(exe: &Path, params: &str, tick: &mut dyn FnMut()) -> Result<u32> {
    let (verb, file, params) = (wide("runas"), wide(&exe.to_string_lossy()), wide(params));
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = SW_HIDE;
        if ShellExecuteExW(&mut info) == 0 {
            if GetLastError() == ERROR_CANCELLED {
                bail!(DECLINED);
            }
            bail!("can't start VeraCrypt Format (error {})", GetLastError());
        }
        if info.hProcess.is_null() {
            bail!("VeraCrypt Format did not start");
        }
        while WaitForSingleObject(info.hProcess, 250) == WAIT_TIMEOUT {
            tick();
        }
        let mut code = 0u32;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        Ok(code)
    }
}

// ------------------------------------------------------------ Windows helpers

fn drive_present(letter: char) -> bool {
    let bit = 1u32 << (letter as u32 - 'A' as u32);
    unsafe { GetLogicalDrives() & bit != 0 }
}

/// A letter for a game: free in Windows and not mounted by another game. Letters no game has claimed come
/// first; once those run out, games share them (only two mounted at the same time would clash).
fn free_letter(mounted: &[char], claimed: &[char]) -> Option<char> {
    let used = unsafe { GetLogicalDrives() };
    let free = |c: &char| used & (1 << (*c as u32 - 'A' as u32)) == 0 && !mounted.contains(c);
    ('G'..='Z').rev().filter(free).find(|c| !claimed.contains(c)).or_else(|| ('G'..='Z').rev().find(free))
}

pub fn disk_free(path: &Path) -> Option<u64> {
    let w = wide(&path.to_string_lossy());
    let mut free = 0u64;
    let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free)
}

/// Processes whose exe lives on the drive.
fn processes_on(letter: char) -> usize {
    let prefix = format!("{letter}:\\").to_lowercase();
    let mut n = 0;
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap as isize == -1 {
            return 0;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e) != 0;
        while ok {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, e.th32ProcessID);
            if !h.is_null() {
                let mut buf = [0u16; 1024];
                let mut len = buf.len() as u32;
                if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) != 0
                    && String::from_utf16_lossy(&buf[..len as usize]).to_lowercase().starts_with(&prefix)
                {
                    n += 1;
                }
                CloseHandle(h);
            }
            ok = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
    n
}

/// Start the exe like Explorer would (handles "run as admin" manifests).
fn launch(exe: &Path) -> Result<()> {
    let dir = exe.parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default();
    let (verb, file, dir_w) = (wide("open"), wide(&exe.to_string_lossy()), wide(&dir));
    let r = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), std::ptr::null(), dir_w.as_ptr(), SW_SHOWNORMAL) };
    if (r as isize) <= 32 {
        bail!("can't start {} (error {})", exe.display(), r as isize);
    }
    Ok(())
}

fn open_explorer(letter: char) {
    let _ = std::process::Command::new("explorer").arg(format!("{letter}:\\")).spawn();
}

fn password(sess: &Session, id: &str) -> Zeroizing<String> {
    // Old app name on purpose: changing it would lock out every existing game container.
    let k = crypto::subkey(&sess.master, format!("dpersonel/veracrypt/{id}").as_bytes());
    Zeroizing::new(hex::encode(&k[..]))
}

/// Game files + 20% (at least 512 MiB) for saves and updates, in whole MiB.
pub fn container_size(content: u64) -> u64 {
    (content + (content / 5).max(512 * MIB)).div_ceil(MIB) * MIB
}

// ------------------------------------------------------------ images

/// Read an image file and store it as the game's cover.
pub fn set_cover_from_file(sess: &Session, id: &str, path: &Path) -> Result<()> {
    let bytes = fs::read(path).with_context(|| format!("can't read {}", path.display()))?;
    let jpeg = crate::thumbs::cover_jpeg(&bytes).context("not a supported image")?;
    sess.set_game_image(id, true, Some(&jpeg))
}

/// The exe's largest icon (up to 256 px) as PNG.
pub fn exe_icon_png(exe: &Path) -> Option<Vec<u8>> {
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, PrivateExtractIconsW, ICONINFO};

    let path = wide(&exe.to_string_lossy());
    unsafe {
        let mut hicon = std::ptr::null_mut();
        let mut icon_id = 0u32;
        let n = PrivateExtractIconsW(path.as_ptr(), 0, 256, 256, &mut hicon, &mut icon_id, 1, 0);
        if n == 0 || n == u32::MAX || hicon.is_null() {
            return None;
        }
        let mut info: ICONINFO = std::mem::zeroed();
        let ok = GetIconInfo(hicon, &mut info) != 0 && !info.hbmColor.is_null();
        let mut pixels = None;
        if ok {
            let mut bm: BITMAP = std::mem::zeroed();
            GetObjectW(info.hbmColor, std::mem::size_of::<BITMAP>() as i32, (&mut bm as *mut BITMAP).cast());
            let (w, h) = (bm.bmWidth, bm.bmHeight);
            if w > 0 && h > 0 {
                let mut bmi: BITMAPINFO = std::mem::zeroed();
                bmi.bmiHeader = BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..std::mem::zeroed()
                };
                let mut buf = vec![0u8; (w * h * 4) as usize];
                let dc = CreateCompatibleDC(std::ptr::null_mut());
                if GetDIBits(dc, info.hbmColor, 0, h as u32, buf.as_mut_ptr().cast(), &mut bmi, DIB_RGB_COLORS) == h {
                    pixels = Some((w as u32, h as u32, buf));
                }
                DeleteDC(dc);
            }
        }
        if !info.hbmColor.is_null() {
            DeleteObject(info.hbmColor);
        }
        if !info.hbmMask.is_null() {
            DeleteObject(info.hbmMask);
        }
        DestroyIcon(hicon);

        let (w, h, mut buf) = pixels?;
        let has_alpha = buf.chunks_exact(4).any(|p| p[3] != 0);
        for p in buf.chunks_exact_mut(4) {
            p.swap(0, 2); // BGRA -> RGBA
            if !has_alpha {
                p[3] = 255;
            }
        }
        let img = image::RgbaImage::from_raw(w, h, buf)?;
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).ok()?;
        Some(out)
    }
}

// ------------------------------------------------------------ scanning a game folder

#[derive(Clone, Debug)]
pub struct Scan {
    pub root: PathBuf,
    pub name: String,
    /// Relative paths.
    pub dirs: Vec<PathBuf>,
    pub files: Vec<(PathBuf, u64)>,
    pub total: u64,
    /// Relative exe paths, best guess first.
    pub exes: Vec<String>,
    /// From a ZIP/RAR (`root` is the archive): the path inside the archive for each of `files`.
    pub archive: Option<Vec<String>>,
    /// The password that opened the archive, kept for extracting it.
    pub password: Option<ArchivePw>,
}

impl Scan {
    pub fn is_archive(&self) -> bool {
        self.archive.is_some()
    }

    fn password(&self) -> Option<&str> {
        self.password.as_ref().map(|p| p.0.as_str())
    }
}

/// An archive's password. It lives in memory only, is wiped when dropped and never shows up in a `{:?}`.
#[derive(Clone)]
pub struct ArchivePw(Zeroizing<String>);

impl ArchivePw {
    fn new(pw: &str) -> Self {
        Self(Zeroizing::new(pw.to_string()))
    }
}

impl std::fmt::Debug for ArchivePw {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ArchivePw(..)")
    }
}

/// How to ask for the password of an archive that has one: its file name, and whether the last try didn't fit.
/// `Some(password)`, or `None` to leave the archive out.
pub type AskPassword<'a> = &'a mut dyn FnMut(&str, bool) -> Option<String>;

/// Like `scan`, and an archive that needs a password asks for it. Whatever opens it is in the result.
pub fn scan_asking(root: &Path, ask: AskPassword) -> Result<Scan> {
    scan_with(root, None, ask)
}

/// `first` is tried before anyone is asked (the password that opened the last archive of a batch).
fn scan_with(root: &Path, first: Option<&str>, ask: AskPassword) -> Result<Scan> {
    let mut pw = first.map(|p| Zeroizing::new(p.to_string()));
    // The password in use was typed for this archive, not carried over.
    let mut typed = false;
    loop {
        let err = match scan(root, pw.as_deref().map(String::as_str)) {
            Ok(s) => return Ok(s),
            Err(e) => e,
        };
        let Some(wrong) = crate::archive::password_error(&err).map(|pe| pe.wrong) else { return Err(err) };
        let name = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        match ask(&name, wrong && typed) {
            Some(p) => {
                pw = Some(Zeroizing::new(p));
                typed = true;
            }
            None => bail!("No password given"),
        }
    }
}

/// A game folder, or a ZIP/RAR/7z with the game inside. `password` is for an encrypted archive: without it
/// (or with one that doesn't fit) the error is a `archive::PasswordError`.
pub fn scan(root: &Path, password: Option<&str>) -> Result<Scan> {
    if root.is_file() {
        return scan_archive(root, password);
    }
    let name = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Game".into());
    let (mut dirs, mut files, mut total) = (Vec::new(), Vec::new(), 0u64);
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        for e in fs::read_dir(root.join(&rel)).with_context(|| format!("can't read {}", root.join(&rel).display()))? {
            let e = e?;
            let meta = fs::symlink_metadata(e.path())?;
            let r = rel.join(e.file_name());
            if meta.is_symlink() {
                continue;
            }
            if meta.is_dir() {
                dirs.push(r.clone());
                stack.push(r);
            } else {
                total += meta.len();
                files.push((r, meta.len()));
            }
        }
    }
    if files.is_empty() {
        bail!("The folder is empty");
    }
    let exes = rank_exes(&files, &name);
    if exes.is_empty() {
        bail!("No .exe found in the folder");
    }
    Ok(Scan { root: root.to_path_buf(), name, dirs, files, total, exes, archive: None, password: None })
}

fn scan_archive(path: &Path, password: Option<&str>) -> Result<Scan> {
    if crate::archive::format(path).is_none() {
        bail!("Pick a game folder, or a .zip / .rar");
    }
    let mut list = crate::archive::list_all(path, password)?;
    if list.is_empty() {
        bail!("The archive is empty");
    }
    // "Game/..." for every file: drop that top folder.
    let first = list[0].1.components().next().map(|c| c.as_os_str().to_owned());
    if let Some(top) = first {
        if list.iter().all(|(_, rel, _)| rel.components().count() > 1 && rel.components().next().map(|c| c.as_os_str()) == Some(top.as_os_str())) {
            for (_, rel, _) in list.iter_mut() {
                *rel = rel.components().skip(1).collect();
            }
        }
    }
    let name = crate::archive::album_name(path);
    let mut dirs: Vec<PathBuf> = list.iter().flat_map(|(_, rel, _)| rel.ancestors().skip(1).filter(|a| !a.as_os_str().is_empty()).map(Path::to_path_buf)).collect();
    dirs.sort();
    dirs.dedup();
    let files: Vec<(PathBuf, u64)> = list.iter().map(|(_, rel, size)| (rel.clone(), *size)).collect();
    let total = files.iter().map(|f| f.1).sum();
    let exes = rank_exes(&files, &name);
    if exes.is_empty() {
        bail!("No .exe found in the archive");
    }
    let archive = Some(list.into_iter().map(|(inner, _, _)| inner).collect());
    Ok(Scan { root: path.to_path_buf(), name, dirs, files, total, exes, archive, password: password.map(ArchivePw::new) })
}

// ------------------------------------------------------------ several games at once

/// One thing scanned for bulk adding: a game, or why it isn't one.
#[derive(Clone, Debug)]
pub enum Found {
    Game(Scan),
    Skipped { name: String, why: String },
}

/// What to scan in a folder full of games: each subfolder, and each ZIP/RAR/7z (RAR volumes after the first are read
/// through part 1). Hidden entries and the drive's own system folders are left out.
pub fn children(parent: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for e in fs::read_dir(parent).with_context(|| format!("can't read {}", parent.display()))? {
        let e = e?;
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name.starts_with('$') || name.eq_ignore_ascii_case("System Volume Information") {
            continue;
        }
        let Ok(kind) = e.file_type() else { continue };
        let path = e.path();
        if kind.is_dir() || (kind.is_file() && crate::archive::format(&path).is_some()) {
            out.push(path);
        }
    }
    out.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    Ok(out)
}

/// Scan each path as one game, one after the other. `each` gets the result as soon as it is ready and says whether to go on.
/// An encrypted archive asks `ask` for its password; the one that opened the previous archive is tried first, since
/// a folder of games usually shares one.
pub fn discover(paths: &[PathBuf], ask: AskPassword, mut each: impl FnMut(Found) -> bool) {
    let mut last: Option<ArchivePw> = None;
    for p in paths {
        let found = match scan_with(p, last.as_ref().map(|l| l.0.as_str()), ask) {
            Ok(s) => {
                if s.password.is_some() {
                    last = s.password.clone();
                }
                Found::Game(s)
            }
            Err(e) => Found::Skipped { name: item_name(p), why: format!("{e:#}") },
        };
        if !each(found) {
            break;
        }
    }
}

fn item_name(p: &Path) -> String {
    if p.is_file() {
        return crate::archive::album_name(p);
    }
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.display().to_string())
}

/// Exes, most likely main exe first: not an installer/helper, name like the folder, shallow, big.
fn rank_exes(files: &[(PathBuf, u64)], folder: &str) -> Vec<String> {
    const SKIP: [&str; 12] =
        ["unins", "setup", "install", "redist", "vcredist", "dxsetup", "dotnet", "crash", "report", "prereq", "helper", "update"];
    let folder: String = folder.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
    let mut exes: Vec<(i64, String)> = files
        .iter()
        .filter(|(p, _)| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")))
        .map(|(p, size)| {
            let stem: String = p.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
            let compact: String = stem.chars().filter(|c| c.is_alphanumeric()).collect();
            let mut score = (*size / MIB).min(500) as i64 - 10 * p.components().count() as i64;
            if SKIP.iter().any(|s| stem.contains(s)) {
                score -= 10_000;
            }
            if !folder.is_empty() && (compact.contains(&folder) || folder.contains(&compact)) {
                score += 1_000;
            }
            (score, p.to_string_lossy().to_string())
        })
        .collect();
    exes.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    exes.into_iter().map(|(_, p)| p).collect()
}

// ------------------------------------------------------------ add a game

struct Reporter<'a> {
    st: &'a Shared,
    p: Progress,
    last: Instant,
}

impl Reporter<'_> {
    fn set(&mut self, f: impl FnOnce(&mut Progress)) {
        f(&mut self.p);
        if self.last.elapsed() >= Duration::from_millis(100) {
            self.flush();
        }
    }

    fn flush(&mut self) {
        self.last = Instant::now();
        *self.st.progress.lock().unwrap() = Some(self.p.clone());
        self.st.notify();
    }
}

/// One game to add: what was scanned, the name and main exe to use, and the tags it starts with.
pub struct Job {
    pub scan: Scan,
    pub name: String,
    pub exe: String,
    pub tags: Vec<String>,
}

/// Background job: create the container, copy the game in, unmount, add to the index.
pub fn add(st: Arc<Shared>, sess: Arc<Session>, scan: Scan, name: String, exe: String, cover: Option<PathBuf>, delete_original: bool) {
    let job = Job { scan, name, exe, tags: Vec::new() };
    let mut rep = Reporter { st: &st, p: Progress { title: format!("Adding {}", job.name), started: Some(Instant::now()), ..Default::default() }, last: Instant::now() };
    let id = crypto::random_id();
    let res = add_inner(&st, &sess, &job, &id, &mut rep);
    st.mounts.lock().unwrap().remove(&id);

    rep.p.finished = true;
    match res {
        Ok(()) => {
            rep.p.title = format!("{} added", job.name);
            rep.p.imported = 1;
            let problems = finish(&sess, &id, &job, cover.as_deref(), delete_original);
            rep.p.errors.extend(problems);
        }
        Err(e) => {
            rep.p.title = format!("Adding {} failed", job.name);
            rep.p.errors.push(format!("{e:#}"));
            let _ = fs::remove_file(sess.vault.object_path(&id));
        }
    }
    rep.flush();
    st.importing.store(false, Ordering::SeqCst);
    st.bump_index();
}

/// Once a game is in: its icon, its cover and the original files. Returns what went wrong; none of it is fatal.
fn finish(sess: &Session, id: &str, job: &Job, cover: Option<&Path>, delete_original: bool) -> Vec<String> {
    let scan = &job.scan;
    let mut problems = Vec::new();
    // From an archive the icon is taken on the first mount.
    if !scan.is_archive() {
        if let Some(png) = exe_icon_png(&scan.root.join(&job.exe)) {
            let _ = sess.set_game_image(id, false, Some(&png));
        }
    }
    if let Some(path) = cover {
        if let Err(e) = set_cover_from_file(sess, id, path) {
            problems.push(format!("Cover: {e:#}"));
        }
    }
    if delete_original && !(scan.is_archive() && crate::archive::is_multipart(&scan.root)) {
        let r = if scan.is_archive() { fs::remove_file(&scan.root) } else { fs::remove_dir_all(&scan.root) };
        if let Err(e) = r {
            problems.push(format!("Couldn't delete the original: {e}"));
        }
    }
    problems
}

/// Background job for several games, one after the other. A game that fails doesn't stop the rest; declining the admin
/// prompt, a missing VeraCrypt or a locked vault does. Progress shows the current game, the title where it is in the queue.
pub fn add_many(st: Arc<Shared>, sess: Arc<Session>, jobs: Vec<Job>, delete_original: bool) {
    let total = jobs.len();
    let mut rep = Reporter { st: &st, p: Progress { started: Some(Instant::now()), ..Default::default() }, last: Instant::now() };
    let mut tried = 0;
    let mut stop = VeraCrypt::require().err().map(|e| format!("{e:#}"));
    for job in &jobs {
        if stop.is_none() && !st.is_current(&sess) {
            stop = Some("the vault was locked".into());
        }
        if stop.is_some() {
            break;
        }
        tried += 1;
        // A fresh bar for this game; the count and the errors carry over.
        let (imported, errors) = (rep.p.imported, std::mem::take(&mut rep.p.errors));
        rep.p = Progress { title: format!("Adding {tried} of {total}: {}", job.name), started: Some(Instant::now()), imported, errors, ..Default::default() };
        rep.flush();

        let id = crypto::random_id();
        let res = add_inner(&st, &sess, job, &id, &mut rep);
        st.mounts.lock().unwrap().remove(&id);
        match res {
            Ok(()) => {
                rep.p.imported += 1;
                for problem in finish(&sess, &id, job, None, delete_original) {
                    rep.p.errors.push(format!("{}: {problem}", job.name));
                }
                st.bump_index();
            }
            Err(e) => {
                let msg = format!("{e:#}");
                let _ = fs::remove_file(sess.vault.object_path(&id));
                rep.p.errors.push(format!("{}: {msg}", job.name));
                if msg.contains(DECLINED) {
                    stop = Some("admin permission declined".into());
                }
            }
        }
    }

    let left = total - tried;
    if let Some(why) = stop {
        if left > 0 {
            rep.p.errors.push(format!("Stopped ({why}): {} not added.", count_games(left)));
        }
    }
    rep.p.finished = true;
    rep.p.current.clear();
    rep.p.title = summary_title(rep.p.imported, total);
    rep.flush();
    st.importing.store(false, Ordering::SeqCst);
    st.bump_index();
}

fn count_games(n: usize) -> String {
    if n == 1 {
        "1 game".into()
    } else {
        format!("{n} games")
    }
}

/// "3 games added" when all went in, else "2 of 3 games added".
fn summary_title(added: usize, total: usize) -> String {
    if added == total {
        format!("{} added", count_games(total))
    } else {
        format!("{added} of {} added", count_games(total))
    }
}

fn add_inner(st: &Shared, sess: &Arc<Session>, job: &Job, id: &str, rep: &mut Reporter) -> Result<()> {
    let scan = &job.scan;
    let vc = VeraCrypt::require()?;
    let path = sess.vault.object_path(id);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let size = container_size(scan.total);
    if let Some(free) = disk_free(&sess.vault.root) {
        if free < size + 256 * MIB {
            bail!("Not enough disk space: need {} MB, {} MB free", size / MIB, free / MIB);
        }
    }
    let pw = password(sess, id);

    // 1. Create (progress = container file growing).
    rep.set(|p| {
        p.total = scan.files.len();
        p.bytes_total = size + scan.total;
        p.phase = "Creating";
        p.current = "Container (confirm the admin prompt)".into();
        p.file_size = size;
    });
    rep.flush();
    vc.create(&path, size, &pw, || {
        let n = fs::metadata(&path).map(|m| m.len()).unwrap_or(0).min(size);
        rep.set(|p| p.file_work = 2 * n);
    })?;
    rep.set(|p| {
        p.bytes_done = size;
        p.file_work = 0;
    });

    // 2. Mount.
    let others = sess.game_letters(id);
    let letter = {
        let mut m = st.mounts.lock().unwrap();
        let mounted: Vec<char> = m.values().map(|x| x.letter).collect();
        let l = free_letter(&mounted, &others).ok_or_else(|| anyhow!("No free drive letter"))?;
        m.insert(id.to_string(), Mount { letter: l, state: MountState::Mounting });
        l
    };
    rep.set(|p| {
        p.phase = "Mounting";
        p.current = format!("{letter}:");
    });
    vc.mount(&path, letter, &pw)?;
    let res = copy_in(st, sess, scan, letter, rep);

    // 3. Unmount (also on copy errors).
    rep.set(|p| {
        p.phase = "Unmounting";
        p.current = format!("{letter}:");
    });
    rep.flush();
    let un = vc.unmount(letter);
    res?;
    un?;

    sess.add_game(Game {
        id: id.to_string(),
        name: job.name.trim().to_string(),
        exe: job.exe.clone(),
        exes: scan.exes.clone(),
        size,
        content: scan.total,
        added: now(),
        last_played: None,
        letter: Some(letter),
        tags: job.tags.clone(),
        cover: None,
        icon: None,
    })
}

fn copy_in(st: &Shared, sess: &Arc<Session>, scan: &Scan, letter: char, rep: &mut Reporter) -> Result<()> {
    let dst = PathBuf::from(format!("{letter}:\\"));
    for d in &scan.dirs {
        fs::create_dir_all(dst.join(d))?;
    }
    if let Some(inner) = &scan.archive {
        extract_in(st, sess, scan, inner, &dst, rep)?;
    } else {
        copy_files(st, sess, scan, &dst, rep)?;
    }
    // Quick check: every file is there with the right size.
    rep.set(|p| {
        p.done = scan.files.len();
        p.phase = "Checking";
        p.current.clear();
    });
    for (rel, size) in &scan.files {
        let len = fs::metadata(dst.join(rel)).map(|m| m.len()).ok();
        if len != Some(*size) {
            bail!("Copy check failed: {}", rel.display());
        }
    }
    Ok(())
}

/// Straight from the archive into the mounted container (nothing extracted elsewhere).
fn extract_in(st: &Shared, sess: &Arc<Session>, scan: &Scan, inner: &[String], dst: &Path, rep: &mut Reporter) -> Result<()> {
    let files: Vec<(String, PathBuf)> = inner.iter().cloned().zip(scan.files.iter().map(|(rel, _)| dst.join(rel))).collect();
    let mut cur = usize::MAX;
    let mut locked = false;
    crate::archive::extract(&scan.root, &files, scan.password(), &mut |i, n| {
        if i != cur {
            if cur != usize::MAX {
                let done = scan.files[cur].1;
                rep.set(|p| p.bytes_done += done);
            }
            cur = i;
            locked |= !st.is_current(sess);
            let (rel, size) = &scan.files[i];
            rep.set(|p| {
                p.done += 1;
                p.phase = "Extracting";
                p.current = rel.display().to_string();
                p.file_size = *size;
            });
        }
        rep.set(|p| p.file_work = 2 * n);
    })?;
    if locked {
        bail!("Vault locked");
    }
    Ok(())
}

fn copy_files(st: &Shared, sess: &Arc<Session>, scan: &Scan, dst: &Path, rep: &mut Reporter) -> Result<()> {
    let mut buf = vec![0u8; 4 * MIB as usize];
    for (i, (rel, size)) in scan.files.iter().enumerate() {
        if !st.is_current(sess) {
            bail!("Vault locked");
        }
        rep.set(|p| {
            p.done = i;
            p.phase = "Copying";
            p.current = rel.display().to_string();
            p.file_size = *size;
            p.file_work = 0;
        });
        let mut src = File::open(scan.root.join(rel)).with_context(|| format!("can't read {}", rel.display()))?;
        let mut out = File::create(dst.join(rel)).with_context(|| format!("can't write {}", rel.display()))?;
        let mut n = 0u64;
        loop {
            let k = src.read(&mut buf)?;
            if k == 0 {
                break;
            }
            out.write_all(&buf[..k])?;
            n += k as u64;
            rep.set(|p| p.file_work = 2 * n);
        }
        out.sync_all()?;
        if n != *size {
            bail!("{} changed while copying", rel.display());
        }
        rep.set(|p| {
            p.bytes_done += size;
            p.file_work = 0;
        });
    }
    Ok(())
}

// ------------------------------------------------------------ play / browse / stop

/// Reserve the game's own drive letter (assigned now if it has none). None if already mounted.
fn reserve(st: &Shared, sess: &Session, game: &Game) -> Result<Option<char>> {
    let others = sess.game_letters(&game.id);
    let (letter, new) = {
        let mut m = st.mounts.lock().unwrap();
        if m.contains_key(&game.id) {
            return Ok(None);
        }
        let (l, new) = match game.letter {
            Some(l) => {
                if drive_present(l) || m.values().any(|x| x.letter == l) {
                    bail!("Drive {l}: is in use. Pick another letter in Edit.");
                }
                (l, false)
            }
            None => {
                let mounted: Vec<char> = m.values().map(|x| x.letter).collect();
                (free_letter(&mounted, &others).ok_or_else(|| anyhow!("No free drive letter"))?, true)
            }
        };
        m.insert(game.id.clone(), Mount { letter: l, state: MountState::Mounting });
        (l, new)
    };
    if new {
        sess.set_game_letter(&game.id, letter)?;
        st.bump_index();
    }
    Ok(Some(letter))
}

/// Letters a game can use (G–Z), with whether Windows already uses each one right now.
/// Games may share a letter: it only has to be free while the game is mounted.
pub fn letter_choices(_sess: &Session, _id: &str) -> Vec<(char, bool)> {
    ('G'..='Z').map(|c| (c, drive_present(c))).collect()
}

fn set_state(st: &Shared, id: &str, state: MountState) {
    if let Some(m) = st.mounts.lock().unwrap().get_mut(id) {
        m.state = state;
    }
    st.notify();
}

/// Mount in the background, then run `then` with the drive letter.
fn mount_then(st: Arc<Shared>, game: Game, then: impl FnOnce(&Arc<Shared>, &Arc<Session>, char) -> Result<()> + Send + 'static) {
    let Some(sess) = st.private() else { return };
    let letter = match reserve(&st, &sess, &game) {
        Ok(Some(l)) => l,
        Ok(None) => return,
        Err(e) => return st.game_msg(format!("{e:#}")),
    };
    st.notify();
    std::thread::spawn(move || {
        let res = (|| -> Result<()> {
            let vc = VeraCrypt::require()?;
            vc.mount(&sess.vault.object_path(&game.id), letter, &password(&sess, &game.id))?;
            if !st.is_current(&sess) || !st.mounts.lock().unwrap().contains_key(&game.id) {
                let _ = vc.dismount(letter, true);
                bail!("Vault locked");
            }
            if game.icon.is_none() {
                if let Some(png) = exe_icon_png(&PathBuf::from(format!("{letter}:\\")).join(&game.exe)) {
                    if sess.set_game_image(&game.id, false, Some(&png)).is_ok() {
                        st.bump_index();
                    }
                }
            }
            then(&st, &sess, letter)
        })();
        if let Err(e) = res {
            if st.mounts.lock().unwrap().remove(&game.id).is_some() {
                if let Some(vc) = VeraCrypt::find() {
                    let _ = vc.dismount(letter, true);
                }
            }
            st.game_msg(format!("{}: {e:#}", game.name));
        }
        st.notify();
    });
}

pub fn play(st: Arc<Shared>, game: Game) {
    let current = st.mounts.lock().unwrap().get(&game.id).copied();
    match current {
        // Already open for browsing: just start it.
        Some(Mount { letter, state: MountState::Browsing }) => {
            let st2 = st.clone();
            std::thread::spawn(move || {
                if let Err(e) = start_game(&st2, &game, letter) {
                    st2.game_msg(format!("{}: {e:#}", game.name));
                }
            });
        }
        Some(_) => {}
        None => {
            let g = game.clone();
            mount_then(st, game, move |st, _, letter| start_game(st, &g, letter));
        }
    }
}

fn start_game(st: &Arc<Shared>, game: &Game, letter: char) -> Result<()> {
    launch(&PathBuf::from(format!("{letter}:\\")).join(&game.exe))?;
    set_state(st, &game.id, MountState::Running);
    if let Some(sess) = st.private() {
        let _ = sess.game_played(&game.id);
        st.bump_index();
    }
    let (st, id) = (st.clone(), game.id.clone());
    std::thread::spawn(move || watch(st, id, letter));
    Ok(())
}

/// Unmount once nothing runs from the drive for ~6 s (or nothing started within 30 s).
fn watch(st: Arc<Shared>, id: String, letter: char) {
    let started = Instant::now();
    let (mut seen, mut idle) = (false, 0);
    loop {
        std::thread::sleep(Duration::from_secs(2));
        match st.mounts.lock().unwrap().get(&id) {
            Some(m) if m.state == MountState::Running => {}
            _ => return, // stopped, or vault locked
        }
        if processes_on(letter) > 0 {
            seen = true;
            idle = 0;
        } else {
            idle += 1;
        }
        let done = if seen { idle >= 3 } else { started.elapsed() > Duration::from_secs(30) };
        if done {
            return stop_now(&st, &id);
        }
    }
}

/// Mount and open the drive in Explorer (manage files, mods, saves).
pub fn browse(st: Arc<Shared>, game: Game) {
    let current = st.mounts.lock().unwrap().get(&game.id).copied();
    match current {
        Some(Mount { letter, state: MountState::Running | MountState::Browsing }) => open_explorer(letter),
        Some(_) => {}
        None => mount_then(st, game.clone(), move |st, _, letter| {
            set_state(st, &game.id, MountState::Browsing);
            open_explorer(letter);
            Ok(())
        }),
    }
}

pub fn stop(st: Arc<Shared>, id: String) {
    std::thread::spawn(move || stop_now(&st, &id));
}

fn stop_now(st: &Shared, id: &str) {
    let letter = {
        let mut m = st.mounts.lock().unwrap();
        match m.get_mut(id) {
            Some(x) if x.state != MountState::Unmounting && x.state != MountState::Mounting => {
                x.state = MountState::Unmounting;
                x.letter
            }
            _ => return,
        }
    };
    st.notify();
    let res = VeraCrypt::require().and_then(|vc| vc.unmount(letter));
    st.mounts.lock().unwrap().remove(id);
    if let Err(e) = res {
        st.game_msg(format!("Unmount {letter}: failed: {e:#}"));
    }
    st.notify();
}

/// On lock / exit: force-unmount everything.
pub fn unmount_all(st: &Shared) {
    let letters: Vec<char> = st.mounts.lock().unwrap().drain().map(|(_, m)| m.letter).collect();
    if letters.is_empty() {
        return;
    }
    if let Some(vc) = VeraCrypt::find() {
        for l in letters {
            let _ = vc.dismount(l, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_and_extract_archives() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("dpv-garc-{}", crypto::random_id()));
        let src = dir.join("src").join("Cool Game");
        fs::create_dir_all(src.join("data")).unwrap();
        fs::write(src.join("CoolGame.exe"), vec![1u8; 3000]).unwrap();
        fs::write(src.join("unins000.exe"), vec![2u8; 10]).unwrap();
        fs::write(src.join("data").join("level.pak"), vec![3u8; 70_000]).unwrap();

        // ZIP with a single top folder (stripped) and an unsafe entry (skipped).
        let zip_path = dir.join("Cool Game v1.zip");
        {
            let mut w = zip::ZipWriter::new(File::create(&zip_path).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            for rel in ["CoolGame.exe", "unins000.exe", "data/level.pak"] {
                w.start_file(format!("Cool Game/{rel}"), o).unwrap();
                w.write_all(&fs::read(src.join(rel)).unwrap()).unwrap();
            }
            w.finish().unwrap();
        }
        let mut archives = vec![zip_path];
        let rar_exe = Path::new(r"C:\Program Files\WinRAR\Rar.exe");
        if rar_exe.exists() {
            let rar_path = dir.join("Cool Game.rar");
            let ok = std::process::Command::new(rar_exe).args(["a", "-r", "-ep1", "-idq"]).arg(&rar_path).arg(&src).status().unwrap().success();
            assert!(ok);
            archives.push(rar_path);
        }
        for a in archives {
            let s = scan(&a, None).unwrap();
            assert!(s.is_archive());
            assert_eq!(s.exes[0], "CoolGame.exe", "{}", a.display());
            assert_eq!(s.total, 73_010);
            assert!(s.dirs.contains(&PathBuf::from("data")));
            let out = dir.join(format!("out-{}", crypto::random_id()));
            let files: Vec<(String, PathBuf)> =
                s.archive.clone().unwrap().into_iter().zip(s.files.iter().map(|(r, _)| out.join(r))).collect();
            crate::archive::extract(&a, &files, None, &mut |_, _| {}).unwrap();
            assert_eq!(fs::read(out.join("data").join("level.pak")).unwrap(), vec![3u8; 70_000]);
            assert_eq!(fs::read(out.join("CoolGame.exe")).unwrap().len(), 3000);
        }
        assert!(crate::archive::list_all(Path::new("x.txt"), None).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    /// A tiny game as a ZIP, encrypted when `pw` is given.
    fn game_zip(path: &Path, pw: Option<&'static str>) {
        use std::io::Write;
        let mut w = zip::ZipWriter::new(File::create(path).unwrap());
        let opts = match pw {
            Some(pw) => zip::write::SimpleFileOptions::default().with_aes_encryption(zip::AesMode::Aes256, pw),
            None => zip::write::SimpleFileOptions::default(),
        };
        for (rel, len, fill) in [("Game.exe", 3000usize, 1u8), ("data/level.pak", 70_000, 3)] {
            w.start_file(rel, opts).unwrap();
            w.write_all(&vec![fill; len]).unwrap();
        }
        w.finish().unwrap();
    }

    /// Some(whether the password was wrong) when the error is about a password.
    fn password_wrong(e: &anyhow::Error) -> Option<bool> {
        crate::archive::password_error(e).map(|p| p.wrong)
    }

    /// Extract everything `s` lists into `out`, with the password the scan kept.
    fn extract_all(s: &Scan, out: &Path) -> Result<()> {
        let files: Vec<(String, PathBuf)> = s.archive.clone().unwrap().into_iter().zip(s.files.iter().map(|(r, _)| out.join(r))).collect();
        crate::archive::extract(&s.root, &files, s.password(), &mut |_, _| {})
    }

    #[test]
    fn encrypted_zip_needs_its_password_to_scan_and_extract() {
        let dir = std::env::temp_dir().join(format!("dpv-gpw-{}", crypto::random_id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Secret Game.zip");
        game_zip(&path, Some("hunter2"));

        assert_eq!(password_wrong(&scan(&path, None).unwrap_err()), Some(false));
        assert_eq!(password_wrong(&scan(&path, Some("nope")).unwrap_err()), Some(true));
        let s = scan(&path, Some("hunter2")).unwrap();
        assert_eq!((s.exes[0].as_str(), s.total), ("Game.exe", 73_000));
        assert!(!format!("{s:?}").contains("hunter2"), "the password stays out of debug output");

        let out = dir.join("out");
        extract_all(&s, &out).unwrap();
        assert_eq!(fs::read(out.join("data").join("level.pak")).unwrap(), vec![3u8; 70_000]);
        assert_eq!(fs::read(out.join("Game.exe")).unwrap(), vec![1u8; 3000]);

        // Without the password, extracting says so instead of writing garbage.
        let files: Vec<(String, PathBuf)> = vec![("Game.exe".into(), dir.join("nope.exe"))];
        let e = crate::archive::extract(&path, &files, None, &mut |_, _| {}).unwrap_err();
        assert_eq!(password_wrong(&e), Some(false));
        assert!(!dir.join("nope.exe").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn scan_asking_retries_until_the_password_fits_or_is_skipped() {
        let dir = std::env::temp_dir().join(format!("dpv-gask-{}", crypto::random_id()));
        fs::create_dir_all(&dir).unwrap();
        let (secret, plain) = (dir.join("Secret Game.zip"), dir.join("Plain Game.zip"));
        game_zip(&secret, Some("hunter2"));
        game_zip(&plain, None);

        // A wrong try comes back as "wrong" on the next question.
        let mut asked = Vec::new();
        let mut answers = vec!["hunter2", "nope"]; // taken from the back
        let s = scan_asking(&secret, &mut |name, wrong| {
            asked.push((name.to_string(), wrong));
            answers.pop().map(String::from)
        })
        .unwrap();
        assert!(s.password.is_some());
        assert_eq!(asked, [("Secret Game.zip".to_string(), false), ("Secret Game.zip".to_string(), true)]);

        // Skipping gives the archive up; one that needs nothing is never asked about.
        let e = scan_asking(&secret, &mut |_, _| None).unwrap_err();
        assert_eq!(format!("{e:#}"), "No password given");
        assert!(scan_asking(&plain, &mut |_, _| panic!("asked about an archive with no password")).is_ok());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn discover_tries_the_last_password_before_asking_again() {
        let dir = std::env::temp_dir().join(format!("dpv-gmany-{}", crypto::random_id()));
        fs::create_dir_all(&dir).unwrap();
        game_zip(&dir.join("A.zip"), Some("hunter2"));
        game_zip(&dir.join("B.zip"), Some("hunter2"));
        game_zip(&dir.join("C.zip"), Some("other"));
        game_zip(&dir.join("D.zip"), None);
        let paths: Vec<PathBuf> = ["A", "B", "C", "D"].iter().map(|n| dir.join(format!("{n}.zip"))).collect();

        let mut asked = Vec::new();
        let mut got = Vec::new();
        discover(
            &paths,
            &mut |name, wrong| {
                asked.push((name.to_string(), wrong));
                Some(if name == "A.zip" { "hunter2" } else { "other" }.to_string())
            },
            |f| {
                got.push(f);
                true
            },
        );
        // B opens with A's password, C doesn't and is asked (nothing was typed for it yet, so not "wrong"),
        // D has no password at all.
        assert_eq!(asked, [("A.zip".to_string(), false), ("C.zip".to_string(), false)]);
        assert_eq!(got.len(), 4);
        assert!(got.iter().all(|f| matches!(f, Found::Game(_))), "{got:?}");
        fs::remove_dir_all(dir).unwrap();
    }

    /// Real RAR and 7z archives, made with WinRAR / 7-Zip when they are installed.
    #[test]
    fn encrypted_rar_and_7z_open_with_their_password() {
        let (rar_exe, sz_exe) = (Path::new(r"C:\Program Files\WinRAR\Rar.exe"), Path::new(r"C:\Program Files\7-Zip\7z.exe"));
        let dir = std::env::temp_dir().join(format!("dpv-gpw2-{}", crypto::random_id()));
        let src = dir.join("src").join("Cool Game");
        fs::create_dir_all(src.join("data")).unwrap();
        fs::write(src.join("CoolGame.exe"), vec![1u8; 3000]).unwrap();
        fs::write(src.join("data").join("level.pak"), vec![3u8; 70_000]).unwrap();

        let mut archives: Vec<PathBuf> = Vec::new();
        let run = |exe: &Path, args: &[&str], out: &Path, from: &Path| {
            assert!(std::process::Command::new(exe).args(args).arg(out).arg(from).status().unwrap().success(), "{}", out.display());
        };
        if rar_exe.exists() {
            // File data only, and file names too.
            for (name, flag) in [("rar-data", "-psecret"), ("rar-names", "-hpsecret")] {
                let p = dir.join(format!("{name}.rar"));
                run(rar_exe, &["a", "-r", "-ep1", "-idq", flag], &p, &src);
                archives.push(p);
            }
        }
        if sz_exe.exists() {
            for (name, flags) in [("7z-data", vec!["-psecret"]), ("7z-names", vec!["-psecret", "-mhe=on"])] {
                let p = dir.join(format!("{name}.7z"));
                let mut args = vec!["a", "-bd", "-y"];
                args.extend(flags);
                run(sz_exe, &args, &p, &src);
                archives.push(p);
            }
        }
        for a in &archives {
            let what = a.display().to_string();
            assert_eq!(password_wrong(&scan(a, None).unwrap_err()), Some(false), "{what}");
            assert_eq!(password_wrong(&scan(a, Some("wrong")).unwrap_err()), Some(true), "{what}");
            let s = scan(a, Some("secret")).unwrap_or_else(|e| panic!("{what}: {e:#}"));
            assert_eq!((s.exes[0].as_str(), s.total), ("CoolGame.exe", 73_000), "{what}");
            let out = dir.join(format!("out-{}", crypto::random_id()));
            extract_all(&s, &out).unwrap_or_else(|e| panic!("{what}: {e:#}"));
            assert_eq!(fs::read(out.join("data").join("level.pak")).unwrap(), vec![3u8; 70_000], "{what}");
            assert_eq!(fs::read(out.join("CoolGame.exe")).unwrap(), vec![1u8; 3000], "{what}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn children_are_folders_and_first_archive_volumes() {
        let dir = std::env::temp_dir().join(format!("dpv-gkids-{}", crypto::random_id()));
        for d in ["Beta Game", "alpha game", ".hidden", "$RECYCLE.BIN", "System Volume Information"] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        for f in ["Gamma.zip", "Delta.part1.rar", "Delta.part2.rar", "notes.txt", "Epsilon.7z"] {
            fs::write(dir.join(f), b"x").unwrap();
        }
        let names: Vec<String> = children(&dir).unwrap().iter().map(|p| p.file_name().unwrap().to_string_lossy().to_string()).collect();
        assert_eq!(names, ["alpha game", "Beta Game", "Delta.part1.rar", "Epsilon.7z", "Gamma.zip"]);
        assert!(children(&dir.join("nope")).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn discover_separates_games_from_the_rest() {
        let dir = std::env::temp_dir().join(format!("dpv-gfind-{}", crypto::random_id()));
        let (game, empty, docs) = (dir.join("Cool Game"), dir.join("Empty"), dir.join("Docs"));
        for d in [&game, &empty, &docs] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(game.join("CoolGame.exe"), vec![1u8; 100]).unwrap();
        fs::write(docs.join("readme.txt"), b"hi").unwrap();
        let paths = vec![game, empty, docs, dir.join("Missing.txt")];

        let mut got = Vec::new();
        discover(&paths, &mut |_, _| None, |f| {
            got.push(f);
            true
        });
        assert_eq!(got.len(), 4);
        match &got[0] {
            Found::Game(s) => assert_eq!((s.name.as_str(), s.exes.as_slice()), ("Cool Game", &["CoolGame.exe".to_string()][..])),
            f => panic!("{f:?}"),
        }
        match &got[1] {
            Found::Skipped { name, why } => assert_eq!((name.as_str(), why.as_str()), ("Empty", "The folder is empty")),
            f => panic!("{f:?}"),
        }
        match &got[2] {
            Found::Skipped { name, why } => assert_eq!((name.as_str(), why.as_str()), ("Docs", "No .exe found in the folder")),
            f => panic!("{f:?}"),
        }
        assert!(matches!(&got[3], Found::Skipped { name, .. } if name == "Missing.txt"));

        // Stops as soon as the receiver is gone.
        let mut n = 0;
        discover(&paths, &mut |_, _| None, |_| {
            n += 1;
            false
        });
        assert_eq!(n, 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn queue_summary() {
        assert_eq!(summary_title(1, 1), "1 game added");
        assert_eq!(summary_title(3, 3), "3 games added");
        assert_eq!(summary_title(2, 3), "2 of 3 games added");
        assert_eq!(summary_title(0, 1), "0 of 1 game added");
    }

    #[test]
    fn exe_icon_extracts_png() {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        let png = exe_icon_png(&Path::new(&windir).join("explorer.exe")).expect("explorer.exe has an icon");
        let img = image::load_from_memory(&png).unwrap();
        assert!(img.width() >= 32 && img.height() >= 32);
        assert!(exe_icon_png(Path::new(r"C:\does\not\exist.exe")).is_none());
    }

    #[test]
    fn veracrypt_path_from_association() {
        assert_eq!(exe_from_command(r#""E:\app\Veracrypt\VeraCrypt.exe" /v "%1""#), Some(PathBuf::from(r"E:\app\Veracrypt\VeraCrypt.exe")));
        assert_eq!(exe_from_command(r"C:\VC\VeraCrypt.exe /v %1"), Some(PathBuf::from(r"C:\VC\VeraCrypt.exe")));
        assert_eq!(exe_from_command(""), None);
    }

    #[test]
    fn size_and_exe_guess() {
        assert_eq!(container_size(0), 512 * MIB);
        assert_eq!(container_size(10_000 * MIB), 12_000 * MIB);
        let f = |p: &str, mb: u64| (PathBuf::from(p), mb * MIB);
        let files = vec![
            f("unins000.exe", 3),
            f("redist\\vc_redist.x64.exe", 25),
            f("bin\\Hollow Knight.exe", 1),
            f("UnityCrashHandler64.exe", 2),
            f("data.pak", 900),
        ];
        assert_eq!(rank_exes(&files, "Hollow Knight")[0], "bin\\Hollow Knight.exe");
        let files = vec![f("Game\\Binaries\\Win64\\Game-Win64-Shipping.exe", 80), f("Launcher.exe", 1), f("unins000.exe", 3)];
        assert_eq!(rank_exes(&files, "Something")[0], "Game\\Binaries\\Win64\\Game-Win64-Shipping.exe");
    }
}
