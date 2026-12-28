//! Per-OS pieces: display probe, default shell, home dir, URI opener, proxy shell,
//! shell history, desktop theme/accent/font, terminal font files, console detach.

use std::path::PathBuf;

pub use imp::*;

#[cfg(not(windows))]
mod imp {
    use super::*;
    use eframe::egui::Color32;
    use std::process::Command;

    pub fn has_display() -> bool {
        std::env::var_os("DISPLAY").is_some_and(|value| !value.is_empty())
            || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty())
    }

    pub fn hide_console() {}

    pub fn default_shell() -> String {
        std::env::var("SHELL").unwrap_or_else(|_| "sh".to_owned())
    }

    pub fn home_dir() -> Option<PathBuf> {
        std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }

    pub fn user_name() -> String {
        std::env::var("USER").unwrap_or_else(|_| "root".to_owned())
    }

    pub fn open_uri(uri: &str) {
        let _ = Command::new("xdg-open").arg(uri).spawn();
    }

    /// Shell + flag that run a proxy command string.
    pub fn proxy_shell() -> (&'static str, &'static [&'static str]) {
        ("sh", &["-c"])
    }

    /// Login shell history file, when it exists.
    pub fn shell_history() -> Option<PathBuf> {
        let home = home_dir()?;
        let name = match std::env::var("SHELL") {
            Ok(shell) if shell.ends_with("zsh") => ".zsh_history",
            _ => ".bash_history",
        };
        let path = home.join(name);
        path.is_file().then_some(path)
    }

    /// Desktop dark-mode preference (GNOME `gsettings`, then KDE `kreadconfig`); `None` if no tool answers.
    pub fn desktop_is_dark() -> Option<bool> {
        if let Some(value) = shell_get(
            "gsettings",
            &["get", "org.gnome.desktop.interface", "color-scheme"],
        ) {
            let value = value.to_ascii_lowercase();
            if value.contains("dark") {
                return Some(true);
            }
            if value.contains("light") {
                return Some(false);
            }
        }
        // GTK3 has no `color-scheme`; its `gtk-theme` ends in `-dark` (GNOME, Mint, Cinnamon).
        if let Some(value) = shell_get(
            "gsettings",
            &["get", "org.gnome.desktop.interface", "gtk-theme"],
        ) {
            return Some(value.contains("dark"));
        }
        for tool in ["kreadconfig6", "kreadconfig5"] {
            if let Some(scheme) = kde_config(tool, "ColorScheme") {
                return Some(scheme.contains("dark"));
            }
        }
        None
    }

    /// KDE `kdeglobals` `[General]` value via `kreadconfig`, lowercased.
    fn kde_config(tool: &str, key: &str) -> Option<String> {
        shell_get(
            tool,
            &["--file", "kdeglobals", "--group", "General", "--key", key],
        )
    }

    /// The desktop's dark-mode setting, defaulting to dark when nothing answers.
    pub fn system_is_dark() -> bool {
        desktop_is_dark().unwrap_or(true)
    }

    /// Desktop accent: GNOME `accent-color`, the elementary theme name, or KDE `kdeglobals` `AccentColor`.
    pub fn desktop_accent() -> Option<Color32> {
        if let Some(name) = shell_get(
            "gsettings",
            &["get", "org.gnome.desktop.interface", "accent-color"],
        ) && let Some(color) = gnome_accent(&name)
        {
            return Some(color);
        }
        if let Some(theme) = shell_get(
            "gsettings",
            &["get", "org.gnome.desktop.interface", "gtk-theme"],
        ) && let Some(color) = [
            "blueberry",
            "bubblegum",
            "grape",
            "strawberry",
            "cocoa",
            "orange",
            "banana",
            "lime",
            "mint",
            "slate",
        ]
        .iter()
        .find(|name| theme.contains(*name))
        .and_then(|name| elementary_accent(name))
        {
            return Some(color);
        }
        for tool in ["kreadconfig6", "kreadconfig5"] {
            if let Some(value) = kde_config(tool, "AccentColor")
                && let Some(color) = parse_csv_rgb(&value)
            {
                return Some(color);
            }
        }
        None
    }

    /// KDE stores `AccentColor` as `"61,174,233"`.
    fn parse_csv_rgb(value: &str) -> Option<Color32> {
        let mut parts = value.split(',').map(|part| part.trim().parse::<u8>());
        match (parts.next()?, parts.next()?, parts.next()?) {
            (Ok(r), Ok(g), Ok(b)) => Some(Color32::from_rgb(r, g, b)),
            _ => None,
        }
    }

    /// GNOME accent names -> colors (the Adwaita palette).
    fn gnome_accent(name: &str) -> Option<Color32> {
        let hex = match name.trim().to_ascii_lowercase().as_str() {
            "blue" => 0x3584e4,
            "teal" => 0x2190a4,
            "green" => 0x3a944a,
            "yellow" => 0xc88800,
            "orange" => 0xed5b00,
            "red" => 0xe62d42,
            "pink" => 0xd56199,
            "purple" => 0x9141ac,
            "slate" => 0x6f8396,
            _ => return None,
        };
        Some(Color32::from_rgb(
            (hex >> 16) as u8,
            (hex >> 8) as u8,
            hex as u8,
        ))
    }

    /// elementary accent names -> their `*_500` color.
    fn elementary_accent(name: &str) -> Option<Color32> {
        let hex = match name {
            "blueberry" => 0x3689e6,
            "bubblegum" => 0xde3e80,
            "grape" => 0xa56de2,
            "strawberry" => 0xc6262e,
            "cocoa" => 0x986a44,
            "orange" => 0xf37329,
            "banana" => 0xf9c440,
            "lime" => 0x68b723,
            "mint" => 0x28bca3,
            "slate" => 0x667885,
            _ => return None,
        };
        Some(Color32::from_rgb(
            (hex >> 16) as u8,
            (hex >> 8) as u8,
            hex as u8,
        ))
    }

    /// Run a desktop setting tool and return the trimmed, lowercased stdout.
    fn shell_get(program: &str, args: &[&str]) -> Option<String> {
        let output = std::process::Command::new(program)
            .args(args)
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        Some(
            String::from_utf8_lossy(&output.stdout)
                .trim()
                .to_ascii_lowercase(),
        )
    }

    /// The desktop's monospace family (GNOME/KDE), used when `text.fontFamily1` is empty.
    pub fn system_mono_family() -> String {
        if let Some(value) = shell_get(
            "gsettings",
            &["get", "org.gnome.desktop.interface", "monospace-font-name"],
        ) {
            // "Roboto Mono 10" -> "roboto mono".
            let mut parts: Vec<&str> = value.split_whitespace().collect();
            if parts.last().is_some_and(|last| last.parse::<f32>().is_ok()) {
                parts.pop();
            }
            return parts.join(" ");
        }
        for tool in ["kreadconfig6", "kreadconfig5"] {
            // KDE format: "Roboto Mono,10,-1,5,50,..." -> family before the first comma.
            if let Some(value) = kde_config(tool, "fixed") {
                return value
                    .split(',')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
            }
        }
        String::new()
    }

    /// Fontconfig's file for `name`, only when it is monospace (`spacing` 100).
    pub fn mono_font_path(name: &str) -> Option<String> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        let output = std::process::Command::new("fc-match")
            .args(["-f", "%{file}\t%{spacing}", name])
            .output()
            .ok()?;
        let listed = String::from_utf8(output.stdout).ok()?;
        let (path, spacing) = listed.split_once('\t')?;
        (spacing.trim() == "100" && !path.is_empty()).then(|| path.to_owned())
    }

    /// Braille block (U+2800-28FF): progress bars and spinners draw with it, and most
    /// mono fonts ship none. Monospace first so the bar cells keep the grid.
    pub fn symbols_font_path() -> Option<String> {
        let output = std::process::Command::new("fc-list")
            .args(["-f", "%{file}\t%{spacing}\n", ":charset=2800-28ff"])
            .output()
            .ok()?;
        let listed = String::from_utf8(output.stdout).ok()?;
        let fonts: Vec<(&str, &str)> = listed
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .filter(|(path, _)| !path.is_empty())
            .collect();
        fonts
            .iter()
            .find(|(_, spacing)| spacing.trim() == "100")
            .or_else(|| fonts.first())
            .map(|(path, _)| (*path).to_owned())
    }

    /// `fc-match` can lack CJK glyphs, so use `fc-list :lang=zh` (coverage-filtered).
    pub fn cjk_font_path() -> Option<String> {
        let output = std::process::Command::new("fc-list")
            .args(["-f", "%{file}\n", ":lang=zh"])
            .output()
            .ok()?;
        let listed = String::from_utf8(output.stdout).ok()?;
        let paths: Vec<&str> = listed.lines().filter(|line| !line.is_empty()).collect();
        paths
            .iter()
            .find(|path| path.contains("NotoSansCJK-Regular"))
            .or_else(|| paths.first())
            .map(|path| (*path).to_owned())
    }

    #[cfg(test)]
    mod desktop_tests {
        use super::*;
        use crate::ui::install_fonts;
        use eframe::egui::{self, FontId};

        #[test]
        fn parses_desktop_accent_and_font_values() {
            // KDE `AccentColor` is `"r,g,b"`; unknown names give no color.
            assert_eq!(
                parse_csv_rgb("61, 174, 233"),
                Some(Color32::from_rgb(61, 174, 233))
            );
            assert_eq!(parse_csv_rgb("not,rgb"), None);
            // GNOME accent names and elementary theme names both resolve.
            assert!(gnome_accent("purple").is_some());
            assert!(gnome_accent("nope").is_none());
            assert_eq!(
                elementary_accent("blueberry"),
                Some(Color32::from_rgb(0x36, 0x89, 0xe6))
            );
            // An unmatched name is not a color.
            assert!(elementary_accent("default").is_none());
        }

        #[test]
        fn braille_progress_bars_get_a_font() {
            // Fontconfig is the source; a box without any braille font is out of scope here.
            if symbols_font_path().is_none() {
                return;
            }
            let ctx = egui::Context::default();
            install_fonts(&ctx, "");
            // compose v5 draws its pull bar and spinner with these exact cells.
            let wanted = "⠀⡀⣀⣄⣤⣦⣶⣷⣿⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏✔";
            let mut missing = Vec::new();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                ctx.fonts_mut(|fonts| {
                    for c in wanted.chars() {
                        if !fonts.has_glyph(&FontId::monospace(14.0), c) {
                            missing.push(c);
                        }
                    }
                });
            });
            assert!(missing.is_empty(), "bar tofu: {missing:?}");
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use eframe::egui::Color32;
    use std::process::Command;

    pub fn has_display() -> bool {
        true
    }

    /// Drop the console Explorer gave us; CLI modes keep theirs.
    pub fn hide_console() {
        unsafe extern "system" {
            fn FreeConsole() -> i32;
        }
        // SAFETY: no pointers involved; detaching leaves the GUI process without a console.
        unsafe {
            FreeConsole();
        }
    }

    pub fn default_shell() -> String {
        if on_path("pwsh.exe") {
            "pwsh.exe".to_owned()
        } else {
            "powershell.exe".to_owned()
        }
    }

    pub fn home_dir() -> Option<PathBuf> {
        std::env::var_os("USERPROFILE")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }

    pub fn user_name() -> String {
        std::env::var("USERNAME").unwrap_or_else(|_| "root".to_owned())
    }

    pub fn open_uri(uri: &str) {
        // ponytail: rundll32 avoids cmd's parser, so `&` in a URI cannot inject; ShellExecuteW once windows-sys is in.
        let _ = Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", uri])
            .spawn();
    }

    pub fn proxy_shell() -> (&'static str, &'static [&'static str]) {
        ("cmd.exe", &["/C"])
    }

    /// PSReadLine keeps the command history here.
    pub fn shell_history() -> Option<PathBuf> {
        let appdata = std::env::var_os("APPDATA")?;
        let path = PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("PowerShell")
            .join("PSReadLine")
            .join("ConsoleHost_history.txt");
        path.is_file().then_some(path)
    }

    fn on_path(name: &str) -> bool {
        let Some(path) = std::env::var_os("PATH") else {
            return false;
        };
        std::env::split_paths(&path).any(|dir| dir.join(name).is_file())
    }

    fn reg_dword(key: &str, value: &str) -> Option<u32> {
        let output = Command::new("reg")
            .args(["query", key, "/v", value])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        parse_dword(&String::from_utf8_lossy(&output.stdout), value)
    }

    fn parse_dword(text: &str, value: &str) -> Option<u32> {
        let line = text.lines().find(|line| line.contains(value))?;
        let hex = line
            .split_whitespace()
            .find(|part| part.starts_with("0x"))?;
        u32::from_str_radix(hex.trim_start_matches("0x"), 16).ok()
    }

    /// `AppsUseLightTheme` 0 = dark, 1 = light.
    pub fn desktop_is_dark() -> Option<bool> {
        let value = reg_dword(
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            "AppsUseLightTheme",
        )?;
        Some(value == 0)
    }

    /// DWM `AccentColor` is `0xAABBGGRR`.
    pub fn desktop_accent() -> Option<Color32> {
        let value = reg_dword(r"HKCU\Software\Microsoft\Windows\DWM", "AccentColor")?;
        Some(Color32::from_rgb(
            (value & 0xff) as u8,
            ((value >> 8) & 0xff) as u8,
            ((value >> 16) & 0xff) as u8,
        ))
    }

    pub fn system_is_dark() -> bool {
        desktop_is_dark().unwrap_or(true)
    }

    pub fn system_mono_family() -> String {
        "Consolas".to_owned()
    }

    fn windows_font(file: &str) -> Option<String> {
        let dir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_owned());
        let path = PathBuf::from(dir).join("Fonts").join(file);
        path.is_file().then(|| path.to_string_lossy().into_owned())
    }

    /// ponytail: no DirectWrite lookup yet; the common families map to their font files.
    pub fn mono_font_path(name: &str) -> Option<String> {
        const KNOWN: &[(&str, &str)] = &[
            ("consolas", "consola.ttf"),
            ("cascadia mono", "CascadiaMono.ttf"),
            ("cascadia code", "CascadiaCode.ttf"),
            ("courier new", "cour.ttf"),
            ("lucida console", "lucon.ttf"),
        ];
        let key = name.trim().to_ascii_lowercase();
        KNOWN
            .iter()
            .find(|(family, _)| *family == key)
            .and_then(|(_, file)| windows_font(file))
    }

    pub fn symbols_font_path() -> Option<String> {
        windows_font("seguisym.ttf")
    }

    pub fn cjk_font_path() -> Option<String> {
        windows_font("msyh.ttc").or_else(|| windows_font("msgothic.ttc"))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn parse_dword_reads_the_hex_value() {
            let text = "    AppsUseLightTheme    REG_DWORD    0x0\n";
            assert_eq!(parse_dword(text, "AppsUseLightTheme"), Some(0));
            assert_eq!(
                parse_dword(
                    "    AccentColor    REG_DWORD    0xff804020\n",
                    "AccentColor"
                ),
                Some(0xff804020)
            );
            assert_eq!(parse_dword("", "AppsUseLightTheme"), None);
            assert_eq!(
                parse_dword(
                    "    AppsUseLightTheme    REG_SZ    dark\n",
                    "AppsUseLightTheme"
                ),
                None
            );
        }
    }
}
