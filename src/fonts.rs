//! UI fonts: Segoe UI (+ Segoe UI Symbol for icons) from Windows, egui defaults and CJK fonts as fallback.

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

fn load(defs: &mut FontDefinitions, name: &str, file: &str) -> bool {
    let dir = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
    match std::fs::read(dir.join("Fonts").join(file)) {
        Ok(bytes) => {
            defs.font_data.insert(name.into(), Arc::new(FontData::from_owned(bytes)));
            true
        }
        Err(_) => false,
    }
}

pub fn definitions() -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    let mut front = Vec::new();
    for (name, file) in [("segoe", "segoeui.ttf"), ("segoe_sym", "seguisym.ttf")] {
        if load(&mut defs, name, file) {
            front.push(name.to_string());
        }
    }
    let prop = defs.families.entry(FontFamily::Proportional).or_default();
    for (i, f) in front.iter().enumerate() {
        prop.insert(i, f.clone());
    }
    if front.iter().any(|f| f == "segoe_sym") {
        defs.families.entry(FontFamily::Monospace).or_default().push("segoe_sym".into());
    }
    // Fallbacks for Japanese / Chinese / Korean names.
    for (name, file) in [("cjk_ja", "YuGothM.ttc"), ("cjk_zh", "msyh.ttc"), ("cjk_ko", "malgun.ttf")] {
        if load(&mut defs, name, file) {
            for fam in [FontFamily::Proportional, FontFamily::Monospace] {
                defs.families.entry(fam).or_default().push(name.into());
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
