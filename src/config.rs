//! App settings, stored at %APPDATA%\DPersonal\config.json (Linux: ~/.config/DPersonal/config.json).

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    /// Public library folder. The private vault lives hidden inside it (see `PRIVATE_DIR`).
    pub library_path: PathBuf,
    /// Old standalone vault location; moved into the library on setup.
    pub vault_path: PathBuf,
    pub delete_after_import: bool,
    pub auto_lock_minutes: u32,
    /// Tag filter: true = must have all selected tags, false = any of them.
    pub tag_match_all: bool,
    /// Same, for the game tag filter.
    pub game_tag_match_all: bool,
    /// Order of the games page (its own setting: the media order is `sort_by`).
    pub game_sort_by: GameSortBy,
    pub game_sort_desc: bool,
    /// Phone access over the network. Keeps running in the background when the window is closed.
    pub server_enabled: bool,
    pub server_port: u16,
    pub server_bind: Bind,
    /// Off = plain HTTP, for a tunnel or VPN that does the encryption.
    pub server_https: bool,
    /// Trusted HTTPS through a local CA the phone installs once, so the web app can be installed (see `ca`).
    pub server_pwa: bool,
    /// Order of media and albums.
    pub sort_by: SortBy,
    pub sort_desc: bool,
    /// The "Continue watching" row on the albums home is folded away to its title.
    pub continue_collapsed: bool,
    /// Albums and media, in the public library and in private (the games page has its own).
    pub library_view: ViewMode,
    pub game_view: ViewMode,
    /// Phone quality: converted video is kept this many days after it was last watched (0 = until the size limit).
    pub transcode_ttl_days: u32,
    /// ... and at most this many MB in total; the least recently watched goes first.
    pub transcode_cap_mb: u64,
    /// Look for a newer release on GitHub right at start and twice a day.
    pub check_updates: bool,
    /// A version the user chose to skip (no reminder for it).
    pub skip_update: String,
    /// How far a double click or tap on the side of a video jumps.
    pub skip_seconds: u32,
}

/// Who can reach the server.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum Bind {
    /// 127.0.0.1: only this computer, so also a tunnel running on it.
    Localhost,
    /// 0.0.0.0
    #[default]
    Ipv4,
    /// [::], IPv4 included.
    Ipv6,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum SortBy {
    /// When it was imported.
    #[default]
    Added,
    /// The file's own date (last modified before import).
    Date,
    Name,
}

/// How a page lays out its albums, media or games.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    /// Pictures side by side, the name only under the pointer.
    #[default]
    Grid,
    /// One row each: a small picture, the name, and what the grid leaves out (size, date, length ...).
    List,
}

/// What the games page is ordered by.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum GameSortBy {
    /// When it was last played; games never played come last, by name.
    #[default]
    Played,
    /// When it was added.
    Added,
    Name,
    /// Size of the game files (not of the container).
    Size,
}

fn env_dir(var: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

/// The user's home folder.
pub fn home() -> PathBuf {
    env_dir(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
}

/// An XDG base folder; the spec says to ignore relative values.
#[cfg(not(windows))]
pub fn xdg_dir(var: &str, default: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home().join(default))
}

/// Where apps keep their settings folder.
fn settings_root() -> PathBuf {
    #[cfg(windows)]
    return env_dir("APPDATA");
    #[cfg(not(windows))]
    xdg_dir("XDG_CONFIG_HOME", ".config")
}

impl Default for Config {
    fn default() -> Self {
        Self {
            library_path: home().join("DPersonal Library"),
            // Default location of standalone vaults before 1.0 (moved into the library on setup).
            vault_path: home().join("DPersonelVault"),
            delete_after_import: true,
            auto_lock_minutes: 10,
            tag_match_all: true,
            game_tag_match_all: true,
            game_sort_by: GameSortBy::Played,
            game_sort_desc: true,
            server_enabled: false,
            server_port: 8443,
            server_bind: Bind::Ipv4,
            server_https: true,
            server_pwa: false,
            sort_by: SortBy::Added,
            sort_desc: true,
            continue_collapsed: false,
            library_view: ViewMode::Grid,
            game_view: ViewMode::Grid,
            transcode_ttl_days: 7,
            transcode_cap_mb: 5 * 1024,
            check_updates: true,
            skip_update: String::new(),
            skip_seconds: 10,
        }
    }
}

/// Private vault folder inside the library (Hidden + System).
pub const PRIVATE_DIR: &str = ".cache";

impl Config {
    pub fn private_path(&self) -> PathBuf {
        self.library_path.join(PRIVATE_DIR)
    }

    pub fn default_path() -> PathBuf {
        Self::dir().join("config.json")
    }

    /// Where things that can be made again are kept (not the roaming settings folder).
    pub fn cache_dir() -> PathBuf {
        #[cfg(windows)]
        return env_dir("LOCALAPPDATA").join("DPersonal").join("cache");
        #[cfg(not(windows))]
        xdg_dir("XDG_CACHE_HOME", ".cache").join("DPersonal")
    }

    /// Folder of config.json (also holds the server certificate).
    pub fn dir() -> PathBuf {
        settings_root().join("DPersonal")
    }

    /// The app was called DPersonel before 1.0: move its settings folder (config + certificate) once.
    pub fn migrate_legacy() {
        let (old, new) = (settings_root().join("DPersonel"), Self::dir());
        if new.exists() || !old.join("config.json").is_file() {
            return;
        }
        if fs::rename(&old, &new).is_err() {
            // Copy what matters if the folder can't be renamed (in use).
            let _ = fs::create_dir_all(&new);
            for f in ["config.json", "server-cert.pem", "server-key.pem"] {
                let _ = fs::copy(old.join(f), new.join(f));
            }
        }
    }

    pub fn load(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(path, serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continue_row_setting_defaults_to_shown_and_persists() {
        // A config written before the setting existed.
        let old: Config = serde_json::from_str(r#"{"sort_desc": false, "auto_lock_minutes": 3}"#).unwrap();
        assert!(!old.continue_collapsed);
        assert!(!old.sort_desc && old.auto_lock_minutes == 3);

        let path = std::env::temp_dir().join(format!("dpv-cfg-{}", crate::crypto::random_id())).join("config.json");
        let folded = Config { continue_collapsed: true, ..Config::default() };
        folded.save(&path).unwrap();
        assert!(Config::load(&path).continue_collapsed);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn view_modes_default_to_grid_and_persist_separately() {
        // A config written before the list view existed keeps the grid everywhere.
        let old: Config = serde_json::from_str(r#"{"sort_desc": false}"#).unwrap();
        assert_eq!((old.library_view, old.game_view), (ViewMode::Grid, ViewMode::Grid));

        // Written as words, so the file stays readable and a typo can't turn into another mode.
        let list = serde_json::to_string(&ViewMode::List).unwrap();
        assert_eq!(list, "\"list\"");

        let path = std::env::temp_dir().join(format!("dpv-cfg-{}", crate::crypto::random_id())).join("config.json");
        Config { library_view: ViewMode::List, ..Config::default() }.save(&path).unwrap();
        let back = Config::load(&path);
        assert_eq!((back.library_view, back.game_view), (ViewMode::List, ViewMode::Grid));
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
