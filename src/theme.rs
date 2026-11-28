//! M7: themes from data -- UI colors + 16 ANSI colors (shape of `scheme.theme`).

use std::path::PathBuf;

use eframe::egui;
use serde::Deserialize;

/// One theme: UI styles + ANSI palette; colors are `#rrggbb` or `#rrggbbaa`.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Theme {
    pub name: String,
    /// UI style keys: `background`, `foreground`, `cursor`, `selection`.
    pub style: Style,
    /// Optional chrome overrides (panel background, accent).
    #[serde(default)]
    pub ui: Ui,
    /// 16 ANSI colors in order (black..brightWhite), like `terminal.ansiBlack..`.
    pub ansi: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Style {
    pub background: String,
    pub foreground: String,
    pub cursor: String,
    pub selection: String,
}

/// Optional chrome overrides, so the panels can differ from the editor grid (Atom-style).
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct Ui {
    /// Sidebar / toolbar / tab-bar background; falls back to a blend of the terminal bg.
    #[serde(default)]
    pub panel: Option<String>,
    /// Theme accent (active tab, selection); the desktop accent is only the fallback.
    #[serde(default)]
    pub accent: Option<String>,
}

/// Bundled themes: hand-written, not WindTerm assets; the first is the default.
pub const BUNDLED: &[&str] = &[
    include_str!("../data/themes/dige-black.theme"),
    include_str!("../data/themes/dige-white.theme"),
    include_str!("../data/themes/one-dark.theme"),
    include_str!("../data/themes/one-light.theme"),
];

/// Name of the bundled theme used when none is chosen (`--theme` default).
pub const DEFAULT: &str = "dige-black";

/// `<data root>/themes`; a user theme replaces the bundled one of that name.
pub fn themes_root() -> PathBuf {
    crate::session::store::data_root().join("themes")
}

impl Theme {
    /// Load one theme from JSONC.
    pub fn parse(source: &str) -> Result<Self, String> {
        json5::from_str(source).map_err(|e| e.to_string())
    }

    /// The default bundled theme (`DEFAULT`).
    pub fn bundled() -> Result<Self, String> {
        let theme = Self::parse(BUNDLED[0])?;
        debug_assert_eq!(theme.name, DEFAULT);
        Ok(theme)
    }

    /// Named theme: `~/.neoterm/themes/<name>.theme` first, else a bundled one.
    pub fn load(name: &str) -> Result<Self, String> {
        let path = themes_root().join(format!("{name}.theme"));
        if let Ok(source) = std::fs::read_to_string(&path) {
            return Self::parse(&source);
        }
        for source in BUNDLED {
            if let Ok(theme) = Self::parse(source)
                && theme.name == name
            {
                return Ok(theme);
            }
        }
        Err(format!("tema tidak dikenal: {name}"))
    }

    /// Bundled theme names, in `BUNDLED` order (the default first).
    pub fn bundled_names() -> Vec<String> {
        BUNDLED
            .iter()
            .filter_map(|source| Self::parse(source).ok().map(|theme| theme.name))
            .collect()
    }

    /// User theme names + the bundled ones (no duplicates), for `--theme --list`.
    pub fn names() -> Vec<String> {
        let mut names = Vec::new();
        if let Ok(entries) = std::fs::read_dir(themes_root()) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("theme")
                    && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                {
                    names.push(stem.to_owned());
                }
            }
        }
        for name in Self::bundled_names() {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names.sort();
        names
    }

    /// `#rrggbb`/`#rrggbbaa` -> (r, g, b, a); `None` when malformed.
    pub fn rgba(color: &str) -> Option<(u8, u8, u8, u8)> {
        let hex = color.strip_prefix('#')?;
        let byte = |at: usize| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok();
        match hex.len() {
            6 => Some((byte(0)?, byte(2)?, byte(4)?, 0xff)),
            8 => Some((byte(0)?, byte(2)?, byte(4)?, byte(6)?)),
            _ => None,
        }
    }
}

/// UI color from a style key; invalid = black (never panic the GUI).
pub fn color32(value: &str) -> egui::Color32 {
    match Theme::rgba(value) {
        Some((r, g, b, a)) => egui::Color32::from_rgba_unmultiplied(r, g, b, a),
        None => egui::Color32::BLACK,
    }
}

/// This theme's ANSI palette: `[ansiBlack, .., ansiBrightWhite]`; others stay `None`.
pub fn ansi32(theme: &Theme) -> [Option<egui::Color32>; 16] {
    std::array::from_fn(|index| theme.ansi.get(index).map(|value| color32(value)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bundled_theme_has_a_full_ansi_palette() {
        for source in BUNDLED {
            let theme = Theme::parse(source).unwrap();
            assert_eq!(theme.ansi.len(), 16, "{} palet ANSI harus 16 warna", theme.name);
            let colors: Vec<&str> = theme
                .ansi
                .iter()
                .map(String::as_str)
                .chain([theme.style.background.as_str(), theme.style.cursor.as_str()])
                .collect();
            for color in colors {
                assert!(Theme::rgba(color).is_some(), "{}: {color} bukan warna hex", theme.name);
            }
        }
    }

    #[test]
    fn bundled_names_are_loadable_and_unique() {
        let names = Theme::bundled_names();
        assert_eq!(names.len(), BUNDLED.len());
        assert_eq!(names[0], DEFAULT);
        assert!(names.contains(&"one-dark".to_owned()));
        assert!(names.contains(&"one-light".to_owned()));
        for name in &names {
            assert!(Theme::load(name).is_ok(), "{name} tidak bisa dimuat");
        }
    }

    #[test]
    fn one_dark_ships_atom_panel_and_accent() {
        let theme = Theme::load("one-dark").unwrap();
        assert_eq!(theme.ui.panel.as_deref(), Some("#21252b"));
        assert_eq!(theme.ui.accent.as_deref(), Some("#528bff"));
        assert_ne!(theme.style.background, "#21252b", "bg editor != chrome panel");
    }

    #[test]
    fn colors_parse_with_and_without_alpha() {
        assert_eq!(Theme::rgba("#102030"), Some((0x10, 0x20, 0x30, 0xff)));
        assert_eq!(Theme::rgba("#10203040"), Some((0x10, 0x20, 0x30, 0x40)));
        assert_eq!(Theme::rgba("102030"), None);
        assert_eq!(Theme::rgba("#12345"), None);
    }

    #[test]
    fn unknown_theme_is_an_error_and_the_bundled_one_loads() {
        assert!(Theme::load("dige-black").is_ok());
        assert!(Theme::load("tidak-ada-tema-ini").is_err());
        assert!(Theme::names().contains(&"dige-black".to_owned()));
    }
}
