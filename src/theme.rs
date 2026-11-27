//! M7: themes from data -- UI colors + 16 ANSI colors (shape of `scheme.theme`).

use std::path::{Path, PathBuf};

use eframe::egui;
use serde::Deserialize;

/// One theme: UI styles + ANSI palette; colors are `#rrggbb` or `#rrggbbaa`.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Theme {
    pub name: String,
    /// UI style keys: `background`, `foreground`, `cursor`, `selection`.
    pub style: Style,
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

/// Bundled theme: just one (`dige-black`), hand-written, not a WindTerm asset.
pub const BUNDLED: &str = include_str!("../data/themes/dige-black.theme");

/// `~/.neoterm/themes`; a user theme replaces the bundled one of that name.
pub fn themes_root() -> PathBuf {
    match std::env::var_os("HOME") {
        Some(home) => Path::new(&home).join(".neoterm/themes"),
        None => PathBuf::from(".neoterm/themes"),
    }
}

impl Theme {
    /// Load one theme from JSONC.
    pub fn parse(source: &str) -> Result<Self, String> {
        json5::from_str(source).map_err(|e| e.to_string())
    }

    /// Bundled theme.
    pub fn bundled() -> Result<Self, String> {
        Self::parse(BUNDLED)
    }

    /// Named theme: `~/.neoterm/themes/<name>.theme` first, else the bundled one.
    pub fn load(name: &str) -> Result<Self, String> {
        let path = themes_root().join(format!("{name}.theme"));
        if let Ok(source) = std::fs::read_to_string(&path) {
            return Self::parse(&source);
        }
        let bundled = Self::bundled()?;
        if bundled.name == name {
            return Ok(bundled);
        }
        Err(format!("tema tidak dikenal: {name}"))
    }

    /// User theme names + the bundled one (no duplicates), for `--theme --list`.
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
        if let Ok(bundled) = Self::bundled()
            && !names.contains(&bundled.name)
        {
            names.push(bundled.name);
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
    fn bundled_theme_has_a_full_ansi_palette() {
        let theme = Theme::bundled().unwrap();
        assert_eq!(theme.ansi.len(), 16, "palet ANSI harus 16 warna");
        let colors: Vec<&str> = theme
            .ansi
            .iter()
            .map(String::as_str)
            .chain([theme.style.background.as_str(), theme.style.cursor.as_str()])
            .collect();
        for color in colors {
            assert!(Theme::rgba(color).is_some(), "{color} bukan warna hex");
        }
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
