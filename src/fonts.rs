//! UI fonts: Segoe UI (+ Segoe UI Symbol for icons) on Windows, fontconfig's choice on Linux; egui defaults and CJK fonts as fallback.

use eframe::egui::{FontData, FontDefinitions, FontFamily};
use std::sync::Arc;

/// Every icon glyph the UI uses (checked by a test).
pub mod icon {
    pub const BACK: &str = "←";
    pub const CLOSE: &str = "✕";
    pub const PREV: &str = "‹";
    pub const NEXT: &str = "›";
    pub const PLAY: &str = "▶";
    pub const PAUSE: &str = "⏸";
    pub const VOLUME: &str = "🔊";
    pub const MUTED: &str = "🔇";
    pub const FULLSCREEN: &str = "⛶";
    pub const CHECK: &str = "✓";
    pub const ALBUM: &str = "🗀";
    pub const IMAGE: &str = "🖼";
    pub const LOCK: &str = "🔒";
    pub const SETTINGS: &str = "⚙";
    pub const DELETE: &str = "🗑";
    pub const MORE: &str = "⋯";
    pub const SEARCH: &str = "🔍";

    #[cfg(test)]
    pub const ALL: &[&str] =
        &[BACK, CLOSE, PREV, NEXT, PLAY, PAUSE, VOLUME, MUTED, FULLSCREEN, CHECK, ALBUM, IMAGE, LOCK, SETTINGS, DELETE, MORE, SEARCH];
}

#[cfg(windows)]
fn load(defs: &mut FontDefinitions, name: &str, file: &str) -> bool {
    let dir = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
    add(defs, name, &dir.join("Fonts").join(file), 0)
}

/// Best installed match for a fontconfig pattern.
#[cfg(not(windows))]
fn load(defs: &mut FontDefinitions, name: &str, pattern: &str) -> bool {
    let Ok(out) = std::process::Command::new("fc-match").args(["-f", "%{file}\n%{index}", pattern]).output() else { return false };
    let out = String::from_utf8_lossy(&out.stdout);
    let Some((file, index)) = out.split_once('\n') else { return false };
    // The high bits select a named instance of a variable font.
    let index = index.trim().parse::<u32>().unwrap_or(0) & 0xffff;
    add(defs, name, std::path::Path::new(file), index)
}

fn add(defs: &mut FontDefinitions, name: &str, path: &std::path::Path, index: u32) -> bool {
    let Ok(bytes) = std::fs::read(path) else { return false };
    let mut data = FontData::from_owned(bytes);
    data.index = index;
    defs.font_data.insert(name.into(), Arc::new(data));
    true
}

#[cfg(windows)]
const UI: [(&str, &str); 2] = [("ui", "segoeui.ttf"), ("symbols", "seguisym.ttf")];
#[cfg(windows)]
const CJK: &[(&str, &str)] = &[("cjk_ja", "YuGothM.ttc"), ("cjk_zh", "msyh.ttc"), ("cjk_ko", "malgun.ttf")];
#[cfg(not(windows))]
const UI: [(&str, &str); 2] = [("ui", "sans-serif:fontformat=TrueType"), ("symbols", "sans-serif:charset=1F5C0")];
// One Noto CJK file usually covers all three languages.
#[cfg(not(windows))]
const CJK: &[(&str, &str)] = &[("cjk", "sans-serif:lang=ja"), ("cjk_ko", "sans-serif:lang=ko")];

pub fn definitions() -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    let front: Vec<String> = UI.iter().filter(|(name, file)| load(&mut defs, name, file)).map(|(name, _)| name.to_string()).collect();
    let prop = defs.families.entry(FontFamily::Proportional).or_default();
    for (i, f) in front.iter().enumerate() {
        prop.insert(i, f.clone());
    }
    if front.iter().any(|f| f == "symbols") {
        defs.families.entry(FontFamily::Monospace).or_default().push("symbols".into());
    }
    // Fallbacks for Japanese / Chinese / Korean names.
    for (name, file) in CJK {
        if load(&mut defs, name, file) {
            for fam in [FontFamily::Proportional, FontFamily::Monospace] {
                defs.families.entry(fam).or_default().push(name.to_string());
            }
        }
    }
    defs
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Context, FontId};

    #[test]
    fn all_icons_have_glyphs() {
        let ctx = Context::default();
        ctx.set_fonts(definitions());
        let _ = ctx.run(Default::default(), |_| {});
        let missing: Vec<&str> = icon::ALL
            .iter()
            .copied()
            .filter(|s| !ctx.fonts(|f| s.chars().all(|c| f.has_glyph(&FontId::proportional(14.0), c))))
            .collect();
        assert!(missing.is_empty(), "missing glyphs: {missing:?}");
        // Japanese / Chinese / Korean file names.
        let cjk = "ゲーム起動中文게임";
        assert!(ctx.fonts(|f| cjk.chars().all(|c| f.has_glyph(&FontId::proportional(14.0), c))), "missing CJK glyphs");
    }
}
