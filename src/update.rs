//! Updates: look at the latest GitHub release, show what changed, download the installer and run it.
//!
//! Only the repository below is asked for releases, only files from its release downloads are fetched, and the file
//! must match the SHA-256 that GitHub publishes for it before anything runs. (That protects against a broken or cut
//! download. It is not a code signature: whoever can publish a release here decides what gets installed.)

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

use crate::config::Config;
use crate::shared::Shared;

const API: &str = "https://api.github.com/repos/dipras/DPersonal/releases/latest";
/// The page of the latest release, for a system without a self-installing update.
pub const PAGE: &str = "https://github.com/dipras/DPersonal/releases/latest";
const REPO_PAGES: &str = "https://github.com/dipras/DPersonal/";
const DOWNLOADS: &str = "https://github.com/dipras/DPersonal/releases/download/";
/// The installer that is also a program: runs `--update` without a window.
const INSTALLER: &str = "dpersonal-setup.exe";
const SUMS: &str = "SHA256SUMS";
const MAX_BYTES: u64 = 600 << 20;
const MAX_NOTES: usize = 20_000;

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// Updating by itself works where there is an installer to run (Windows). Elsewhere the release page opens.
pub const SELF_INSTALL: bool = cfg!(windows);

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    /// What changed, as written in the release.
    pub notes: String,
    pub page: String,
    pub asset: Option<Asset>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// GitHub's own SHA-256 of the file.
    pub sha256: Option<String>,
    /// A `SHA256SUMS` file next to it, if GitHub gave no digest.
    pub sums_url: Option<String>,
}

#[derive(Clone)]
pub enum State {
    Idle,
    Checking,
    UpToDate,
    Available(Arc<Release>),
    Downloading { release: Arc<Release>, done: u64, total: u64 },
    /// The installer is running; DPersonal closes and comes back updated.
    Installing(Arc<Release>),
    Failed { release: Option<Arc<Release>>, error: String },
}

pub struct Updater {
    state: Mutex<State>,
}

impl Updater {
    pub fn new() -> Self {
        Self { state: Mutex::new(State::Idle) }
    }

    pub fn state(&self) -> State {
        self.state.lock().unwrap().clone()
    }

    fn set(&self, s: State) {
        *self.state.lock().unwrap() = s;
    }

    /// Change to `Checking`/`Downloading` unless one of those is already going on.
    fn begin(&self, next: impl FnOnce(&State) -> Option<State>) -> bool {
        let mut s = self.state.lock().unwrap();
        if matches!(*s, State::Checking | State::Downloading { .. } | State::Installing(_)) {
            return false;
        }
        match next(&s) {
            Some(n) => {
                *s = n;
                true
            }
            None => false,
        }
    }
}

// ------------------------------------------------------------ versions

fn parse_version(s: &str) -> Option<Vec<u64>> {
    let core = s.trim().trim_start_matches(['v', 'V']).split(['-', '+']).next()?;
    let parts: Option<Vec<u64>> = core.split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|p| !p.is_empty() && p.len() <= 4)
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(mut a), Some(mut b)) => {
            let n = a.len().max(b.len());
            a.resize(n, 0);
            b.resize(n, 0);
            a > b
        }
        _ => false,
    }
}

// ------------------------------------------------------------ the release

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_release(v: &serde_json::Value) -> Result<Release> {
    if v["draft"].as_bool() == Some(true) || v["prerelease"].as_bool() == Some(true) {
        bail!("not a final release");
    }
    let tag = v["tag_name"].as_str().context("the release has no version")?;
    let version = tag.trim().trim_start_matches(['v', 'V']).to_string();
    if parse_version(&version).is_none() {
        bail!("unknown version \"{tag}\"");
    }
    let mut notes = v["body"].as_str().unwrap_or("").trim().to_string();
    if notes.len() > MAX_NOTES {
        let mut cut = MAX_NOTES;
        while !notes.is_char_boundary(cut) {
            cut -= 1;
        }
        notes.truncate(cut);
        notes.push('…');
    }
    let page = v["html_url"].as_str().filter(|u| u.starts_with(REPO_PAGES)).unwrap_or(PAGE).to_string();

    let assets = v["assets"].as_array().map(Vec::as_slice).unwrap_or_default();
    let find = |name: &str| assets.iter().find(|a| a["name"].as_str() == Some(name));
    let url_of = |a: &serde_json::Value| a["browser_download_url"].as_str().filter(|u| u.starts_with(DOWNLOADS)).map(str::to_string);
    let asset = if SELF_INSTALL {
        find(INSTALLER).and_then(|a| {
            Some(Asset {
                name: INSTALLER.to_string(),
                url: url_of(a)?,
                size: a["size"].as_u64().unwrap_or(0),
                sha256: a["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).filter(|h| is_sha256(h)).map(str::to_lowercase),
                sums_url: find(SUMS).and_then(url_of),
            })
        })
    } else {
        None
    };
    Ok(Release { version, notes, page, asset })
}

fn agent(global_timeout: Option<Duration>) -> ureq::Agent {
    // A generic name: nothing about this computer or the library is sent.
    ureq::Agent::config_builder()
        .user_agent("DPersonal-update-check")
        .timeout_global(global_timeout)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .build()
        .into()
}

/// The latest release if it is newer than this program.
pub fn check() -> Result<Option<Release>> {
    let body = agent(Some(Duration::from_secs(20)))
        .get(API)
        .header("Accept", "application/vnd.github+json")
        .call()
        .context("can't reach GitHub")?
        .body_mut()
        .read_to_string()
        .context("can't read GitHub's answer")?;
    let release = parse_release(&serde_json::from_str(&body).context("unexpected answer from GitHub")?)?;
    Ok(is_newer(&release.version, CURRENT).then_some(release))
}

// ------------------------------------------------------------ download

fn update_dir() -> PathBuf {
    Config::cache_dir().join("update")
}

/// The hash for `name` in a `SHA256SUMS` file ("<hash>  <name>" per line).
fn sum_for(text: &str, name: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let (hash, file) = l.trim().split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name && is_sha256(hash)).then(|| hash.to_lowercase())
    })
}

/// Download `url` to `dst` (via `dst.part`), keeping it only if size and SHA-256 are right.
fn fetch_to(agent: &ureq::Agent, url: &str, dst: &Path, size: u64, sha256: &str, mut progress: impl FnMut(u64, u64)) -> Result<()> {
    let part = dst.with_extension("part");
    let res = (|| -> Result<()> {
        let mut resp = agent.get(url).call().context("the download failed")?;
        let total = resp.body().content_length().unwrap_or(size);
        if total > MAX_BYTES {
            bail!("the file is unexpectedly large");
        }
        let mut reader = resp.body_mut().as_reader();
        let mut file = File::create(&part).context("can't write to the cache folder")?;
        let (mut hash, mut buf, mut done) = (Sha256::new(), vec![0u8; 64 * 1024], 0u64);
        loop {
            let n = reader.read(&mut buf).context("the download was interrupted")?;
            if n == 0 {
                break;
            }
            done += n as u64;
            if done > MAX_BYTES {
                bail!("the file is unexpectedly large");
            }
            hash.update(&buf[..n]);
            file.write_all(&buf[..n])?;
            progress(done, total);
        }
        file.flush()?;
        drop(file);
        if size > 0 && done != size {
            bail!("the download is incomplete ({done} of {size} bytes)");
        }
        if !hex::encode(hash.finalize()).eq_ignore_ascii_case(sha256) {
            bail!("the downloaded file doesn't match its checksum, so it was not used");
        }
        std::fs::rename(&part, dst).context("can't keep the downloaded file")
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    res
}

/// Download and verify the installer of `release`; returns where it is.
pub fn download(release: &Release, progress: impl FnMut(u64, u64)) -> Result<PathBuf> {
    let asset = release.asset.as_ref().context("this release has no installer for this system")?;
    let agent = agent(None);
    let want = match (&asset.sha256, &asset.sums_url) {
        (Some(h), _) => h.clone(),
        (None, Some(url)) => {
            let text = agent.get(url).call().context("can't get the checksum")?.body_mut().read_to_string()?;
            sum_for(&text, &asset.name).context("the checksum list doesn't mention the installer")?
        }
        _ => bail!("the release publishes no checksum, so the download can't be verified"),
    };
    let dir = update_dir();
    std::fs::create_dir_all(&dir).context("can't create the update folder")?;
    let dst = dir.join(&asset.name);
    fetch_to(&agent, &asset.url, &dst, asset.size, &want, progress)?;
    Ok(dst)
}

/// Run the installer; it closes DPersonal, replaces it and starts it again.
fn run_installer(path: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        std::process::Command::new(path).arg("--update").spawn().context("can't start the installer")?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        bail!("this system updates from the release page")
    }
}

// ------------------------------------------------------------ in the background

/// Check a few seconds after start and then twice a day (if the setting is on). Quiet when it fails.
pub fn spawn(st: Arc<Shared>) {
    let _ = std::fs::remove_dir_all(update_dir()); // an installer from the last update
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(20));
        if st.config.lock().unwrap().check_updates {
            check_now(st.clone(), false);
        }
        std::thread::sleep(Duration::from_secs(12 * 3600));
    });
}

/// Ask GitHub on a thread; the answer lands in `Shared::updater`. `manual`: also report failures.
pub fn check_now(st: Arc<Shared>, manual: bool) {
    if !st.updater.begin(|_| Some(State::Checking)) {
        return;
    }
    std::thread::spawn(move || {
        let state = match check() {
            Ok(Some(r)) => State::Available(Arc::new(r)),
            Ok(None) => State::UpToDate,
            Err(e) if manual => State::Failed { release: None, error: format!("{e:#}") },
            Err(_) => State::Idle,
        };
        st.updater.set(state);
        st.notify();
    });
}

/// Download the update on a thread, then run it.
pub fn install_now(st: Arc<Shared>) {
    let mut release = None;
    let started = st.updater.begin(|s| {
        release = match s {
            State::Available(r) => Some(r.clone()),
            State::Failed { release: Some(r), .. } => Some(r.clone()),
            _ => None,
        };
        release.clone().map(|r| State::Downloading { release: r, done: 0, total: 0 })
    });
    let Some(release) = release.filter(|_| started) else { return };
    st.notify();
    std::thread::spawn(move || {
        let r = release.clone();
        let mut shown = std::time::Instant::now();
        let res = download(&release, |done, total| {
            // The window only needs a few updates a second.
            if shown.elapsed() >= Duration::from_millis(200) || done == total {
                shown = std::time::Instant::now();
                st.updater.set(State::Downloading { release: r.clone(), done, total });
                st.notify();
            }
        })
        .and_then(|path| run_installer(&path));
        st.updater.set(match res {
            Ok(()) => State::Installing(release),
            Err(e) => State::Failed { release: Some(release), error: format!("{e:#}") },
        });
        st.notify();
    });
}

// ------------------------------------------------------------ notes

/// A piece of a line of release notes.
#[derive(Debug, PartialEq, Clone)]
pub enum Span {
    Plain(String),
    /// `**bold**`
    Bold(String),
    /// a backtick-quoted word
    Code(String),
}

/// One line of release notes, with what the window needs to draw it.
#[derive(Debug, PartialEq)]
pub enum Note {
    /// `### Added`: a section.
    Heading(String),
    /// A bullet; the level is how far it is indented (0, 1, 2 ...).
    Bullet(usize, Vec<Span>),
    Text(Vec<Span>),
    /// An empty line (never first, last or doubled).
    Gap,
}

/// Inline formatting of a line: `**bold**` and `code`.
fn spans(s: &str) -> Vec<Span> {
    let mut out = Vec::new();
    let mut rest = s;
    let mut plain = String::new();
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("**") {
            if let Some(end) = r.find("**") {
                if !plain.is_empty() {
                    out.push(Span::Plain(std::mem::take(&mut plain)));
                }
                out.push(Span::Bold(r[..end].to_string()));
                rest = &r[end + 2..];
                continue;
            }
        } else if let Some(r) = rest.strip_prefix('`') {
            if let Some(end) = r.find('`') {
                if !plain.is_empty() {
                    out.push(Span::Plain(std::mem::take(&mut plain)));
                }
                out.push(Span::Code(r[..end].to_string()));
                rest = &r[end + 1..];
                continue;
            }
        }
        let c = rest.chars().next().unwrap();
        plain.push(c);
        rest = &rest[c.len_utf8()..];
    }
    if !plain.is_empty() {
        out.push(Span::Plain(plain));
    }
    out
}

/// Release notes (Markdown) as lines for the window. The version heading is left out: the window says it already.
pub fn notes(md: &str) -> Vec<Note> {
    let mut out: Vec<Note> = Vec::new();
    for raw in md.lines() {
        let line = raw.trim_end().replace('\t', "    ");
        let t = line.trim_start();
        let note = if t.is_empty() {
            if out.is_empty() || matches!(out.last(), Some(Note::Gap)) {
                continue; // no leading or doubled blank lines
            }
            Note::Gap
        } else if t.starts_with('#') {
            let level = t.chars().take_while(|c| *c == '#').count();
            let title = t.trim_start_matches('#').trim();
            let is_version = title.trim_start_matches('v').starts_with(|c: char| c.is_ascii_digit());
            if level <= 2 && is_version {
                continue;
            }
            Note::Heading(title.replace("**", "").replace('`', ""))
        } else if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
            Note::Bullet(((line.len() - t.len()) / 2).min(3), spans(rest))
        } else {
            Note::Text(spans(t))
        };
        out.push(note);
    }
    while matches!(out.last(), Some(Note::Gap)) {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    #[test]
    fn versions_compare_by_number_not_by_text() {
        assert!(is_newer("1.5.1", "1.5.0"));
        assert!(is_newer("v1.10.0", "1.9.9"));
        assert!(is_newer("2.0", "1.99.99"));
        assert!(!is_newer("1.5.0", "1.5.0"));
        assert!(!is_newer("1.4.9", "1.5.0"));
        assert!(!is_newer("1.5.0-rc1", "1.5.0"));
        assert!(!is_newer("nightly", "1.5.0"));
    }

    fn release_json() -> serde_json::Value {
        let hash = "a".repeat(64);
        json!({
            "tag_name": "v1.6.0", "html_url": "https://github.com/dipras/DPersonal/releases/tag/v1.6.0",
            "body": "## 1.6.0\n- Something new", "draft": false, "prerelease": false,
            "assets": [
                {"name": "dpersonal-linux-x86_64.tar.gz", "size": 5, "browser_download_url": format!("{DOWNLOADS}v1.6.0/dpersonal-linux-x86_64.tar.gz")},
                {"name": "dpersonal-setup.exe", "size": 1234, "digest": format!("sha256:{hash}"), "browser_download_url": format!("{DOWNLOADS}v1.6.0/dpersonal-setup.exe")},
                {"name": "SHA256SUMS", "size": 99, "browser_download_url": format!("{DOWNLOADS}v1.6.0/SHA256SUMS")},
            ]
        })
    }

    #[test]
    fn release_is_read_from_github_json() {
        let r = parse_release(&release_json()).unwrap();
        assert_eq!(r.version, "1.6.0");
        assert!(r.notes.contains("Something new"));
        assert!(r.page.ends_with("/tag/v1.6.0"));
        if SELF_INSTALL {
            let a = r.asset.unwrap();
            assert_eq!((a.name.as_str(), a.size), ("dpersonal-setup.exe", 1234));
            assert_eq!(a.sha256.as_deref(), Some("a".repeat(64).as_str()));
            assert!(a.sums_url.is_some());
        } else {
            assert!(r.asset.is_none());
        }
    }

    #[test]
    fn only_downloads_of_this_repository_are_used() {
        let mut j = release_json();
        j["assets"][1]["browser_download_url"] = json!("https://evil.example/dpersonal-setup.exe");
        j["html_url"] = json!("https://evil.example/page");
        let r = parse_release(&j).unwrap();
        assert!(r.asset.is_none(), "a foreign download URL is never used");
        assert_eq!(r.page, PAGE, "nor a foreign page");
    }

    #[test]
    fn drafts_prereleases_and_odd_versions_are_ignored() {
        for (k, v) in [("draft", json!(true)), ("prerelease", json!(true)), ("tag_name", json!("nightly"))] {
            let mut j = release_json();
            j[k] = v;
            assert!(parse_release(&j).is_err(), "{k}");
        }
        let mut j = release_json();
        j["assets"][1]["digest"] = json!("sha256:nothex");
        if SELF_INSTALL {
            assert_eq!(parse_release(&j).unwrap().asset.unwrap().sha256, None, "a bad digest counts as none");
        }
    }

    #[test]
    fn checksum_list_is_searched_by_name() {
        let h1 = "1".repeat(64);
        let h2 = "B".repeat(64);
        let text = format!("{h1}  other.zip\n{h2} *dpersonal-setup.exe\nnot a line\n");
        assert_eq!(sum_for(&text, "dpersonal-setup.exe"), Some("b".repeat(64)));
        assert_eq!(sum_for(&text, "missing"), None);
        assert_eq!(sum_for("zz  dpersonal-setup.exe", "dpersonal-setup.exe"), None, "not a hash");
    }

    #[test]
    fn notes_keep_their_structure() {
        use Note::*;
        use Span::*;
        let md = "\n## 1.7.0\n\n### Added\n- **Sorting.** On the `phone`\n  - nested\n\n\n### Fixed\n* Another\n\n";
        assert_eq!(
            notes(md),
            vec![
                Heading("Added".into()),
                Bullet(0, vec![Bold("Sorting.".into()), Plain(" On the ".into()), Code("phone".into())]),
                Bullet(1, vec![Plain("nested".into())]),
                Gap,
                Heading("Fixed".into()),
                Bullet(0, vec![Plain("Another".into())]),
            ]
        );
        // An unclosed marker is just text; other headings stay.
        assert_eq!(notes("## Highlights\nsome **text"), vec![Heading("Highlights".into()), Text(vec![Plain("some **text".into())])]);
        assert!(notes("").is_empty());
    }

    /// Serve `body` once over plain HTTP on a local port.
    fn serve(body: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            while r.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = s.write_all(&body);
        });
        url
    }

    #[test]
    fn download_is_kept_only_when_size_and_checksum_match() {
        let dir = std::env::temp_dir().join(format!("dp-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let body: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let sha = hex::encode(Sha256::digest(&body));
        let agent = agent(None);

        let ok = dir.join("ok.exe");
        let mut last = (0, 0);
        fetch_to(&agent, &serve(body.clone()), &ok, body.len() as u64, &sha, |d, t| last = (d, t)).unwrap();
        assert_eq!(std::fs::read(&ok).unwrap(), body);
        assert_eq!(last, (body.len() as u64, body.len() as u64));

        let bad = dir.join("bad.exe");
        let err = fetch_to(&agent, &serve(body.clone()), &bad, body.len() as u64, &"0".repeat(64), |_, _| {}).unwrap_err();
        assert!(format!("{err:#}").contains("checksum"), "{err:#}");
        assert!(!bad.exists() && !bad.with_extension("part").exists(), "nothing is left behind");

        let short = dir.join("short.exe");
        let err = fetch_to(&agent, &serve(body.clone()), &short, body.len() as u64 + 1, &sha, |_, _| {}).unwrap_err();
        assert!(format!("{err:#}").contains("incomplete"), "{err:#}");
        assert!(!short.exists() && !short.with_extension("part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
