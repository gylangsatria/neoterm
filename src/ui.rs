//! egui renderer for one session + keyboard input -> PTY bytes (cells drawn per run).

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::selection::SelectionType;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use eframe::egui::{self, Align2, Color32, FontId, Key, Modifiers, Pos2, Rect, Stroke, Vec2};
use eframe::glow::HasContext as _;

use crate::data::Registry;
use crate::lang::{L, Lang, t};
use crate::menu::{Item, Menubar};
use crate::script::Engine;
use crate::session::Session;
use crate::session::store::{Profile, StoredPassword};
use crate::sftp::human_size;
use crate::statusbar::Statusbar;
use crate::sysmon::{HISTORY, Sysmon};
use crate::term::{Request, Screen};
use crate::theme::Theme;

/// M3 lock screen; `unlocked` starts `true` when `NEOTERM_MASTER_PASSWORD` matches.
pub struct LockState {
    profile: Profile,
    input: String,
    error: Option<String>,
    unlocked: bool,
    /// Master password of this run; kept only while unlocked, so sealing/unsealing works.
    master: String,
    /// Verification in flight: PBKDF2 runs off-thread so a wrong guess never freezes the UI.
    checking: Option<std::sync::mpsc::Receiver<bool>>,
}

impl LockState {
    fn new(profile: Profile, password: &str) -> Self {
        // Without a master password verification always fails, so skip the lock, do not lock.
        let locked = profile.has_master_password();
        if !locked {
            eprintln!(
                "neoterm: profil {} belum punya master password, layar kunci dilewati \
                 (set dengan --profile --master-password)",
                profile.name
            );
        }
        // Empty password = interactive unlock, so skip the (pointless) 100k-iteration check here.
        let unlocked =
            !locked || (!password.is_empty() && profile.verify_master_password(password));
        Self {
            unlocked,
            master: if unlocked {
                password.to_owned()
            } else {
                String::new()
            },
            profile,
            input: String::new(),
            error: None,
            checking: None,
        }
    }

    /// Kick off a check of the typed password on a worker thread (one PBKDF2, ~100 ms).
    fn begin(&mut self) {
        if self.checking.is_some() {
            return;
        }
        self.error = None;
        let (sender, receiver) = std::sync::mpsc::channel();
        let profile = self.profile.clone();
        let password = self.input.clone();
        std::thread::spawn(move || {
            let _ = sender.send(profile.verify_master_password(&password));
        });
        self.checking = Some(receiver);
    }

    /// Poll the worker started by [`LockState::begin`]; `true` once the unlock finished.
    fn poll(&mut self) -> bool {
        let Some(receiver) = self.checking.as_ref() else {
            return false;
        };
        match receiver.try_recv() {
            Ok(true) => {
                self.checking = None;
                self.unlocked = true;
                self.master = std::mem::take(&mut self.input);
                self.error = None;
                true
            }
            Ok(false) => {
                self.checking = None;
                self.error = Some("master password salah".to_owned());
                self.input.clear();
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.checking = None;
                self.error = Some("master password salah".to_owned());
                self.input.clear();
                false
            }
        }
    }

    /// Relock after idle; the password is dropped and the input state cleared.
    fn relock(&mut self) {
        self.unlocked = false;
        self.master.clear();
        self.input.clear();
        self.error = None;
        self.checking = None;
    }
}

/// Session factory for new tabs (Ctrl+Shift+T); `Err` means the tab cannot open.
pub type Spawn = Box<dyn Fn(Option<String>) -> Result<Box<dyn Session>, String>>;

/// A session opened from a saved entry: the terminal plus an optional SFTP pane.
pub struct Opened {
    pub session: Box<dyn Session>,
    pub sftp: Option<crate::sftp::Sftp>,
}

/// Opens a saved entry as a new tab; `cwd` = the active tab's directory, Shell only.
pub type SessionSpawn = std::sync::Arc<
    dyn Fn(&crate::session::store::StoredSession, Option<String>) -> Result<Opened, String>
        + Send
        + Sync,
>;

/// See `TermApp::new`: the spawn/CLI options are passed straight through from the CLI.
#[allow(clippy::too_many_arguments)]
pub fn run(
    session: Box<dyn Session>,
    lock: Option<(Profile, String)>,
    protocol: &str,
    spawn: Option<Spawn>,
    session_spawn: Option<SessionSpawn>,
    shell: Option<ShellSpawn>,
    lang: Option<Lang>,
) -> Result<(), Box<dyn std::error::Error>> {
    let lock = lock.map(|(profile, password)| LockState::new(profile, &password));
    let protocol = protocol.to_owned();
    let (width, height) = match &shell {
        Some(shell) => {
            let font = shell.settings.font_size;
            (
                f32::from(shell.columns) * font * 0.6 + 260.0,
                f32::from(shell.rows) * font * 1.25 + 80.0,
            )
        }
        None => (960.0, 600.0),
    };
    let options = eframe::NativeOptions {
        viewport: {
            let mut viewport = egui::ViewportBuilder::default()
                .with_title("neoterm")
                .with_app_id("neoterm")
                .with_inner_size([width, height])
                .with_min_inner_size([160.0, 80.0])
                .with_decorations(false);
            if let Some(icon) = app_icon() {
                viewport = viewport.with_icon(icon);
            }
            viewport
        },
        ..Default::default()
    };
    eframe::run_native(
        "neoterm",
        options,
        Box::new(move |cc| {
            Ok(Box::new(TermApp::new(
                session,
                lock,
                protocol,
                spawn,
                session_spawn,
                shell,
                lang,
                cc,
            )))
        }),
    )?;
    Ok(())
}

struct Palette {
    fg: Color32,
    bg: Color32,
    cursor: Color32,
    ansi: [Color32; 16],
    /// Blend direction for the chrome: `true` mixes the bg toward the fg (dark).
    dark: bool,
    /// Desktop accent (`org.gnome.desktop.interface accent-color`, GNOME 47+); fallback when the theme sets none.
    accent: Option<Color32>,
    /// Theme chrome override (`ui.panel`); `None` blends the terminal bg instead.
    panel: Option<Color32>,
    /// Theme accent (`ui.accent`); wins over the desktop accent.
    theme_accent: Option<Color32>,
}

impl Palette {
    /// Palette from a theme (`data/themes/*.theme`); unreadable colors fall back to defaults.
    fn from_theme(theme: &Theme, appearance: Appearance) -> Self {
        let base = Self::default();
        let ansi = crate::theme::ansi32(theme);
        let bg = crate::theme::color32(&theme.style.background);
        Self {
            fg: crate::theme::color32(&theme.style.foreground),
            bg,
            cursor: crate::theme::color32(&theme.style.cursor),
            ansi: std::array::from_fn(|index| ansi[index].unwrap_or(base.ansi[index])),
            // A pinned appearance wins; otherwise the theme background decides (light themes on a dark desktop).
            dark: match appearance {
                Appearance::System => (bg.r() as u16 + bg.g() as u16 + bg.b() as u16) < 0x180,
                other => other.is_dark(),
            },
            accent: desktop_accent(),
            panel: theme.ui.panel.as_deref().map(crate::theme::color32),
            theme_accent: theme.ui.accent.as_deref().map(crate::theme::color32),
        }
    }

    /// Panel/toolbar background: the theme's `ui.panel`, else the terminal bg nudged toward the fg.
    fn chrome(&self) -> Color32 {
        if let Some(panel) = self.panel {
            return panel;
        }
        let toward = if self.dark { self.fg } else { Color32::BLACK };
        blend(self.bg, toward, 0.06)
    }

    /// Scrollbar thumb / stronger chrome accents.
    fn chrome_strong(&self) -> Color32 {
        let toward = if self.dark { self.fg } else { Color32::BLACK };
        blend(self.chrome(), toward, 0.35)
    }
}

impl Default for Palette {
    fn default() -> Self {
        // xterm defaults: 16 ANSI colors.
        const ANSI: [u32; 16] = [
            0x000000, 0xcd0000, 0x00cd00, 0xcdcd00, 0x0000ee, 0xcd00cd, 0x00cdcd, 0xe5e5e5,
            0x7f7f7f, 0xff0000, 0x00ff00, 0xffff00, 0x5c5cff, 0xff00ff, 0x00ffff, 0xffffff,
        ];
        Self {
            fg: Color32::from_rgb(0xd0, 0xd0, 0xd0),
            bg: Color32::from_rgb(0x10, 0x10, 0x10),
            cursor: Color32::from_rgb(0xd0, 0xd0, 0xd0),
            ansi: ANSI.map(|c| Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)),
            dark: true,
            accent: None,
            panel: None,
            theme_accent: None,
        }
    }
}

/// Chrome appearance (`application.appearance`): `System` follows the desktop, the rest pin it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    fn from_id(id: &str) -> Self {
        match id.trim().to_ascii_lowercase().as_str() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn label_key(self) -> L {
        match self {
            Self::System => L::AppearanceSystem,
            Self::Light => L::AppearanceLight,
            Self::Dark => L::AppearanceDark,
        }
    }

    fn all() -> [Appearance; 3] {
        [Self::System, Self::Light, Self::Dark]
    }

    /// Resolve to concrete dark/light (never `System`), reading the desktop when needed.
    fn is_dark(self) -> bool {
        match self {
            Self::Light => false,
            Self::Dark => true,
            Self::System => system_is_dark(),
        }
    }
}

/// Desktop dark-mode preference (GNOME `gsettings`, then KDE `kreadconfig`); `None` if no tool answers.
fn desktop_is_dark() -> Option<bool> {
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
fn system_is_dark() -> bool {
    desktop_is_dark().unwrap_or(true)
}

/// Desktop accent: GNOME `accent-color`, the elementary theme name, or KDE `kdeglobals` `AccentColor`.
fn desktop_accent() -> Option<Color32> {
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
fn system_mono_family() -> String {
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

/// Menu commands mapped to the UI; the rest run as script actions.
enum MenuCommand {
    /// Opens the New Session dialog — the same one as the sidebar's `+ New`.
    NewSession,
    CloseTab,
    Copy,
    Paste,
    SelectAll,
    FullScreen(bool),
    Theme(String),
    Palette,
    /// Whole-window zoom; `Zoom(1.0)` resets it.
    Zoom(f32),
    /// GUI Settings dialog (`Window.OpenSettings`).
    Settings,
    /// `Terminal.ReconnectSession`: re-open the active session's transport.
    Reconnect,
    /// Per-profile saved passwords (`Application.PasswordManager`).
    PasswordManager,
    /// Profiles dialog (`Application.SwitchProfile` / `Application.NewProfile`).
    Profiles,
    ToggleSidebar,
    /// `Mux.SplitPane*`: split the active pane, opening a second session.
    SplitPane(crate::panes::Split),
    /// `Mux.SelectPane*`: move the keyboard to a neighbouring pane.
    SelectPane(crate::panes::Side),
    /// `Mux.SwapPane*`: exchange the active pane with its neighbour.
    SwapPane(crate::panes::Side),
    /// `Mux.TogglePaneZoom`.
    ZoomPane,
    /// `Mux.KillPane`: close the active pane (the tab closes with the last one).
    ClosePane,
    /// `Mux.RenamePane`.
    RenamePane,
    About,
    Quit,
    Script(String),
}

/// Menubar from data; a broken config means no menu, the GUI still runs.
fn menubar_of(engine: &Engine) -> Option<Menubar> {
    match Menubar::bundled(engine.registry()) {
        Ok(menubar) => Some(menubar),
        Err(error) => {
            eprintln!("neoterm: menu dilewati: {error}");
            None
        }
    }
}

/// True when the label is the placeholder `<name>` produced for an unmapped `CommandBar`.
fn is_command_bar(label: &str, name: &str) -> bool {
    label == format!("<{name}>")
}

/// Hand-drawn UI icons: egui's bundled fonts render the old emoji glyphs as tofu boxes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Icon {
    Sidebar,
    Plus,
    Close,
    Sessions,
    Explorer,
    Remote,
    History,
    Passwords,
    Minimize,
    Maximize,
    Restore,
    Terminal,
    Up,
    Refresh,
    Trash,
    Edit,
    File,
    Play,
    Pause,
    /// Pane header: split into two columns (`Mux.SplitPaneLeft`/`Right`).
    SplitVertical,
    /// Pane header: split into two rows (`Mux.SplitPaneUp`/`Down`).
    SplitHorizontal,
}

impl Icon {
    /// Paint the icon centered in `rect`, scaled to `size`.
    fn paint(self, painter: &egui::Painter, rect: Rect, color: Color32, size: f32) {
        let stroke = Stroke::new(1.3, color);
        let c = rect.center();
        let r = size * 0.5;
        let v = |x: f32, y: f32| c + Vec2::new(x * r, y * r);
        match self {
            Icon::Sidebar => {
                painter.rect_stroke(
                    Rect::from_min_max(v(-0.75, -0.75), v(0.75, 0.75)),
                    1.5,
                    stroke,
                    egui::StrokeKind::Inside,
                );
                painter.line_segment([v(0.0, -0.75), v(0.0, 0.75)], stroke);
            }
            Icon::Plus => {
                painter.line_segment([v(-0.6, 0.0), v(0.6, 0.0)], stroke);
                painter.line_segment([v(0.0, -0.6), v(0.0, 0.6)], stroke);
            }
            Icon::Close => {
                painter.line_segment([v(-0.55, -0.55), v(0.55, 0.55)], stroke);
                painter.line_segment([v(-0.55, 0.55), v(0.55, -0.55)], stroke);
            }
            Icon::Sessions => {
                painter.rect_stroke(
                    Rect::from_min_max(v(-0.85, -0.6), v(0.85, 0.6)),
                    2.0,
                    stroke,
                    egui::StrokeKind::Inside,
                );
                painter.line_segment([v(-0.55, 0.0), v(-0.15, 0.3)], stroke);
                painter.line_segment([v(-0.15, 0.3), v(0.55, -0.35)], stroke);
            }
            Icon::Explorer => {
                let pts = [
                    v(-0.85, -0.55),
                    v(-0.2, -0.55),
                    v(0.0, -0.3),
                    v(0.85, -0.3),
                    v(0.85, 0.6),
                    v(-0.85, 0.6),
                    v(-0.85, -0.55),
                ];
                painter.line(pts.to_vec(), stroke);
            }
            Icon::Remote => {
                painter.circle_stroke(c, r * 0.55, stroke);
                painter.circle_stroke(c, r * 0.18, stroke);
                painter.line_segment([v(0.6, -0.75), v(0.15, -0.2)], stroke);
            }
            Icon::History => {
                painter.circle_stroke(c, r * 0.72, stroke);
                painter.line_segment([c, v(0.0, -0.42)], stroke);
                painter.line_segment([c, v(0.32, 0.18)], stroke);
            }
            Icon::Passwords => {
                painter.circle_stroke(v(-0.3, -0.15), r * 0.4, stroke);
                painter.line_segment([v(0.0, 0.1), v(0.7, 0.75)], stroke);
                painter.line_segment([v(0.4, 0.45), v(0.6, 0.25)], stroke);
            }
            Icon::Minimize => {
                painter.line_segment([v(-0.6, 0.0), v(0.6, 0.0)], stroke);
            }
            Icon::Maximize => {
                painter.rect_stroke(
                    Rect::from_min_max(v(-0.6, -0.6), v(0.6, 0.6)),
                    0.0,
                    stroke,
                    egui::StrokeKind::Inside,
                );
            }
            Icon::Restore => {
                painter.rect_stroke(
                    Rect::from_min_max(v(-0.6, -0.25), v(0.35, 0.6)),
                    0.0,
                    stroke,
                    egui::StrokeKind::Inside,
                );
                painter.line(vec![v(-0.35, -0.6), v(0.6, -0.6), v(0.6, 0.25)], stroke);
            }
            Icon::Terminal => {
                painter.line(vec![v(-0.6, -0.4), v(-0.1, 0.0), v(-0.6, 0.4)], stroke);
                painter.line_segment([v(0.1, 0.4), v(0.7, 0.4)], stroke);
            }
            Icon::Up => {
                painter.line(vec![v(-0.5, 0.2), v(0.0, -0.4), v(0.5, 0.2)], stroke);
            }
            Icon::Refresh => {
                painter.circle_stroke(c, r * 0.65, stroke);
                painter.line(vec![v(0.3, -0.8), v(0.75, -0.65), v(0.6, -0.2)], stroke);
            }
            Icon::Trash => {
                painter.line_segment([v(-0.6, -0.45), v(0.6, -0.45)], stroke);
                painter.line_segment([v(-0.2, -0.7), v(0.2, -0.7)], stroke);
                painter.line(
                    vec![v(-0.4, -0.45), v(-0.32, 0.65), v(0.32, 0.65), v(0.4, -0.45)],
                    stroke,
                );
            }
            Icon::Edit => {
                painter.line_segment([v(-0.65, 0.65), v(0.45, -0.45)], stroke);
                painter.line_segment([v(0.2, -0.7), v(0.7, -0.2)], stroke);
            }
            Icon::File => {
                painter.line(
                    vec![
                        v(-0.5, -0.75),
                        v(0.2, -0.75),
                        v(0.55, -0.4),
                        v(0.55, 0.75),
                        v(-0.5, 0.75),
                        v(-0.5, -0.75),
                    ],
                    stroke,
                );
            }
            Icon::Play => {
                painter.line(
                    vec![v(-0.35, -0.6), v(0.65, 0.0), v(-0.35, 0.6), v(-0.35, -0.6)],
                    stroke,
                );
            }
            Icon::Pause => {
                painter.line_segment([v(-0.35, -0.6), v(-0.35, 0.6)], stroke);
                painter.line_segment([v(0.35, -0.6), v(0.35, 0.6)], stroke);
            }
            Icon::SplitVertical => {
                painter.rect_stroke(
                    Rect::from_min_max(v(-0.75, -0.75), v(0.75, 0.75)),
                    1.5,
                    stroke,
                    egui::StrokeKind::Inside,
                );
                painter.line_segment([v(0.0, -0.75), v(0.0, 0.75)], stroke);
            }
            Icon::SplitHorizontal => {
                painter.rect_stroke(
                    Rect::from_min_max(v(-0.75, -0.75), v(0.75, 0.75)),
                    1.5,
                    stroke,
                    egui::StrokeKind::Inside,
                );
                painter.line_segment([v(-0.75, 0.0), v(0.75, 0.0)], stroke);
            }
        }
    }
}

/// Icon button: an egui button with the shape glyph painted on top.
fn icon_button(ui: &mut egui::Ui, icon: Icon, selected: bool, size: f32) -> egui::Response {
    let color = ui.visuals().text_color();
    let side = size + ui.spacing().button_padding.x * 2.0;
    let response = ui.add_sized([side, side], egui::Button::new("").selected(selected));
    icon.paint(ui.painter(), response.rect, color, size);
    response
}

/// `icon_button` honoring an `enabled` flag (greyed out and click-proof when false).
fn icon_button_enabled(ui: &mut egui::Ui, icon: Icon, enabled: bool, size: f32) -> egui::Response {
    ui.add_enabled_ui(enabled, |ui| icon_button(ui, icon, false, size))
        .inner
}

/// Small icon-only button (pane headers, list rows).
fn icon_small_button(ui: &mut egui::Ui, icon: Icon, size: f32) -> egui::Response {
    let color = ui.visuals().text_color();
    let side = size + ui.spacing().button_padding.x * 2.0;
    let response = ui.add_sized([side, side], egui::Button::new("").small());
    icon.paint(ui.painter(), response.rect, color, size);
    response
}

/// `icon_small_button` honoring an `enabled` flag.
fn icon_small_button_enabled(
    ui: &mut egui::Ui,
    icon: Icon,
    enabled: bool,
    size: f32,
) -> egui::Response {
    ui.add_enabled_ui(enabled, |ui| icon_small_button(ui, icon, size))
        .inner
}

/// A selectable list row with a leading icon (Explorer / remote listings).
fn icon_selectable(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    selected: bool,
    hover: &str,
) -> egui::Response {
    let size = egui::vec2(ui.available_width(), 22.0);
    let (rect, response) = ui.allocate_at_least(size, egui::Sense::click());

    let text_color = if selected {
        ui.visuals().selection.stroke.color
    } else {
        ui.visuals().text_color()
    };

    if response.hovered() || selected {
        let fill = if selected {
            ui.visuals().selection.bg_fill
        } else {
            ui.visuals().widgets.hovered.bg_fill
        };
        ui.painter().rect_filled(rect, 4.0, fill);
    }

    let icon_rect = Rect::from_center_size(
        egui::pos2(rect.left() + 14.0, rect.center().y),
        Vec2::splat(14.0),
    );
    icon.paint(ui.painter(), icon_rect, text_color, 14.0);

    ui.painter().with_clip_rect(rect).text(
        egui::pos2(rect.left() + 28.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        text_color,
    );

    if hover != label {
        response.on_hover_text(hover)
    } else {
        response
    }
}

/// A horizontal `icon + label` button (toolbar rows, not vertical menus).
fn icon_label_button(ui: &mut egui::Ui, icon: Icon, label: &str) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), egui::Sense::hover());
    let color = ui.visuals().text_color();
    icon.paint(ui.painter(), rect, color, 14.0);
    ui.button(label)
}

/// Accent cached once: `desktop_accent` spawns `gsettings`, too slow to call per frame.
fn accent_color() -> Color32 {
    static ACCENT: std::sync::OnceLock<Color32> = std::sync::OnceLock::new();
    *ACCENT.get_or_init(|| desktop_accent().unwrap_or(Color32::from_rgb(0x36, 0x89, 0xe6)))
}

/// Close/minimize/maximize; called in a right-to-left layout, so close comes first (rightmost).
fn window_controls(ui: &mut egui::Ui, ctx: &egui::Context) {
    let close_color = Color32::from_rgb(0xc6, 0x26, 0x2e); // elementary STRAWBERRY_500
    let button = |ui: &mut egui::Ui, icon: Icon, base: Color32| {
        // Force the button to be 24px wide and centered vertically in the 32px bar.
        let (rect, response) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
        let hovered = response.hovered();
        // Muted dot at rest, full color under the pointer (elementary titlebar style).
        let fill = if hovered {
            base
        } else {
            Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 160)
        };
        ui.painter().circle_filled(rect.center(), 8.0, fill);
        let icon_color = if hovered {
            Color32::WHITE
        } else {
            Color32::from_black_alpha(180)
        };
        icon.paint(ui.painter(), rect, icon_color, 8.0);
        response
    };

    if button(ui, Icon::Close, close_color).clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
    let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    let icon = if maximized {
        Icon::Restore
    } else {
        Icon::Maximize
    };
    if button(ui, icon, accent_color()).clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
    }
    if button(ui, Icon::Minimize, Color32::from_gray(130)).clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
    }
}

fn selection_color() -> Color32 {
    Color32::from_rgba_unmultiplied(0x5c, 0x7c, 0xc8, 0x80)
}

/// Linear mix of two colors, `t` = weight of `b` (0 = `a`, 1 = `b`).
fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
    let mix = |x: u8, y: u8| (f32::from(x) * (1.0 - t) + f32::from(y) * t).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

/// Desktop icon; X11 uses it directly, Wayland maps the app id to the installed `.desktop`.
fn app_icon() -> Option<egui::IconData> {
    eframe::icon_data::from_png_bytes(include_bytes!("../packaging/neoterm.png")).ok()
}

/// egui chrome derived from the terminal theme, so panels and dialogs match the grid.
fn apply_visuals(ctx: &egui::Context, theme: &Theme, palette: &Palette) {
    let mut visuals = if palette.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    let bg = palette.bg;
    let toward = if palette.dark {
        Color32::WHITE
    } else {
        Color32::BLACK
    };

    // elementary (Pantheon) geometry: 0.25rem widget radius, 8px popup radius.
    visuals.window_corner_radius = egui::CornerRadius::same(8);
    visuals.menu_corner_radius = egui::CornerRadius::same(8);

    let rounding = egui::CornerRadius::same(4);
    visuals.widgets.noninteractive.corner_radius = rounding;
    visuals.widgets.inactive.corner_radius = rounding;
    visuals.widgets.hovered.corner_radius = rounding;
    visuals.widgets.active.corner_radius = rounding;
    visuals.widgets.open.corner_radius = rounding;

    visuals.panel_fill = bg;
    visuals.window_fill = blend(bg, palette.fg, 0.08);
    visuals.window_stroke = Stroke::new(1.0, blend(bg, palette.fg, 0.15));
    visuals.extreme_bg_color = blend(bg, toward, 0.2);
    visuals.faint_bg_color = blend(bg, palette.fg, 0.05);
    // The theme's `ui.accent` wins, then the desktop accent, then the theme selection color.
    visuals.selection.bg_fill = match palette.theme_accent.or(palette.accent) {
        Some(accent) => Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 0x66),
        None => crate::theme::color32(&theme.style.selection),
    };
    visuals.hyperlink_color = crate::theme::color32(&theme.style.cursor);

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(6.0, 6.0);
    style.spacing.button_padding = egui::vec2(6.0, 3.0);
    style.spacing.menu_margin = egui::Margin::same(6);
    style.spacing.window_margin = egui::Margin::same(12);
    style.spacing.interact_size = egui::vec2(28.0, 26.0);
    ctx.set_style(style);
}

/// Width of the scrollbar strip on the right edge.
const SCROLLBAR_WIDTH: f32 = 8.0;
/// Terminal cursor: a beam, so a blinking caret never reads as a box.
const CURSOR_WIDTH: f32 = 2.0;

/// Pane header height: the title bar above every grid (split panes).
const HEADER_HEIGHT: f32 = 18.0;

/// `NEOTERM_SPLIT` value -> split side (`right`/`down`/`left`/`up`).
fn split_of(value: &str) -> Option<crate::panes::Split> {
    match value.trim() {
        "right" => Some(crate::panes::Split::Right),
        "down" => Some(crate::panes::Split::Down),
        "left" => Some(crate::panes::Split::Left),
        "up" => Some(crate::panes::Split::Up),
        _ => None,
    }
}

/// Inner padding of the bar panels (menu, tabs, find, status); one value keeps their edges aligned.
const PANEL_PAD: f32 = 6.0;

/// Sparkline box in the statusbar (`status_bar`).
const SPARK_W: f32 = 88.0;
const SPARK_H: f32 = 14.0;

/// Sidebar drag limits; the width persists as `ui.sidebarWidth`.
const SIDEBAR_MIN: f32 = 180.0;
const SIDEBAR_MAX: f32 = 520.0;

/// How long an error stays before the JS statusbar recomputes over it.
const ERROR_LINGER: Duration = Duration::from_secs(8);

/// Whole-window zoom bounds + per-step factor (also the `text.zoomFactor` range).
const ZOOM_MIN: f32 = 0.5;
const ZOOM_MAX: f32 = 3.0;
const ZOOM_STEP: f32 = 0.1;

/// Project homepage; shown in Help -> About and used by the appdata file.
const HOMEPAGE: &str = "https://github.com/gylangsatria/neoterm";

/// Lines this run's ghost text keeps before dropping the oldest (the file supplies the rest).
const SUBMITTED_KEEP: usize = 200;

fn find_color() -> Color32 {
    Color32::from_rgba_unmultiplied(0xd0, 0x90, 0x20, 0xa0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SidebarMode {
    Sessions,
    Explorer,
    Remote,
    History,
    Passwords,
}

/// Which kind of session a saved entry starts (WindTerm-style protocol tabs).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SessionKind {
    Shell,
    Ssh,
    Telnet,
}

impl SessionKind {
    fn name(self) -> &'static str {
        match self {
            SessionKind::Shell => "Shell",
            SessionKind::Ssh => "SSH",
            SessionKind::Telnet => "Telnet",
        }
    }

    fn all() -> [SessionKind; 3] {
        [SessionKind::Shell, SessionKind::Ssh, SessionKind::Telnet]
    }

    fn id(self) -> &'static str {
        match self {
            SessionKind::Shell => "shell",
            SessionKind::Ssh => "ssh",
            SessionKind::Telnet => "telnet",
        }
    }

    /// Unknown ids fall back to SSH, the common case for stored entries.
    fn from_id(id: &str) -> Self {
        match id {
            "shell" => SessionKind::Shell,
            "telnet" => SessionKind::Telnet,
            _ => SessionKind::Ssh,
        }
    }

    fn default_port(self) -> u16 {
        match self {
            SessionKind::Shell => 0,
            SessionKind::Ssh => 22,
            SessionKind::Telnet => 23,
        }
    }
}

/// One viewer inside a tab: a session + its own grid (M6 split panes).
struct View {
    /// Layout pane id (`panes::Pane::id`); the same id names the pane in `Layout`.
    id: usize,
    session: Box<dyn Session>,
    screen: Arc<Mutex<Screen>>,
    /// Shift+arrow selection anchor + caret as absolute grid points; `None` when idle.
    keyboard_sel: Option<(Point, Point)>,
}

impl View {
    fn new(id: usize, session: Box<dyn Session>) -> Self {
        let screen = session.screen();
        Self {
            id,
            session,
            screen,
            keyboard_sel: None,
        }
    }
}

/// One context-menu / drag action on a tab.
enum TabAction {
    Duplicate(usize),
    Rename(usize),
    Move(usize, isize),
    Close(usize),
}

/// One tab: a session + its own grid (M6 tabs); SSH tabs may carry an SFTP pane.
struct Tab {
    /// Pane tree over `views`; one pane per view.
    panes: crate::panes::Layout,
    views: Vec<View>,
    /// Pane id holding the keyboard; kept in sync with `Layout` (it survives a close).
    active_pane: usize,
    title: String,
    /// User renamed the tab, so an OSC title update must not overwrite it.
    title_locked: bool,
    /// Saved entry this tab was opened from, for `Duplicate`; `None` for the CLI tab.
    origin: Option<crate::session::store::StoredSession>,
    /// SFTP client for the remote Explorer pane (`None` until opened / for Shell tabs).
    remote: Option<Arc<crate::sftp::Sftp>>,
    /// Remote pane state: path, entries, error, loaded flag.
    remote_path: String,
    remote_entries: Vec<crate::sftp::Entry>,
    remote_error: Option<String>,
    remote_loaded: bool,
    /// Remote folder the upload dialog writes into.
    remote_folder: String,
    /// Transfer queue + the worker thread reading it (`None` without an SFTP client).
    queue: Option<Arc<crate::sftp::Queue>>,
    /// Per pane: cwd the branch was resolved for, that branch, and when it was read.
    git: BTreeMap<usize, (String, Option<String>, Instant)>,
}

/// How long a resolved branch stays cached. `git switch` lands within half a second, and the
/// render thread no longer walks the cwd's parents on every frame — that walk is `stat` per
/// path component, so a disk that spun down (or a hung mount) froze the whole window.
const BRANCH_TTL: Duration = Duration::from_millis(500);

/// The cache entry still describes `cwd` and is younger than [`BRANCH_TTL`].
fn branch_cache_valid(cached: Option<&(String, Option<String>, Instant)>, cwd: &str) -> bool {
    cached.is_some_and(|(cached_cwd, _, at)| cached_cwd == cwd && at.elapsed() < BRANCH_TTL)
}

impl Tab {
    /// Wrap a session; `sftp` is `Some` for SSH entries that asked for a remote pane.
    fn new(
        session: Box<dyn Session>,
        sftp: Option<crate::sftp::Sftp>,
        title: String,
        origin: Option<crate::session::store::StoredSession>,
    ) -> Self {
        let remote = sftp.map(Arc::new);
        let queue = remote.as_ref().map(|client| {
            let queue = Arc::new(crate::sftp::Queue::new());
            let (client, worker_queue) = (Arc::clone(client), Arc::clone(&queue));
            // One worker per tab: transfers stay sequential, the UI never blocks on the wire.
            std::thread::spawn(move || crate::sftp::work(client, worker_queue));
            queue
        });
        Self {
            panes: crate::panes::Layout::new(title.clone()),
            views: vec![View::new(0, session)],
            active_pane: 0,
            title,
            title_locked: false,
            origin,
            remote,
            remote_path: ".".to_owned(),
            remote_entries: Vec::new(),
            remote_error: None,
            remote_loaded: false,
            remote_folder: ".".to_owned(),
            queue,
            git: BTreeMap::new(),
        }
    }

    fn view(&self, id: usize) -> Option<&View> {
        self.views.iter().find(|view| view.id == id)
    }

    fn view_mut(&mut self, id: usize) -> Option<&mut View> {
        self.views.iter_mut().find(|view| view.id == id)
    }

    /// The view the keyboard talks to; falls back to the first one after a close.
    fn active(&self) -> &View {
        self.view(self.active_pane)
            .unwrap_or_else(|| &self.views[0])
    }

    fn active_mut(&mut self) -> &mut View {
        let id = self.active_pane;
        if self.view(id).is_none() {
            self.active_pane = self.views[0].id;
        }
        let id = self.active_pane;
        self.view_mut(id).expect("pane aktif tanpa view")
    }

    /// Pane's cwd and its git branch; the branch is re-read at most every [`BRANCH_TTL`] so a
    /// `git switch` shows up quickly without touching the filesystem on every frame.
    fn cwd_and_branch(&mut self, id: usize) -> (String, Option<String>) {
        // OSC 7 when the shell sends one, else the PTY's `/proc` cwd (bash sends nothing).
        let cwd = self.view(id).map_or(String::new(), |view| {
            let osc = view.screen.lock().unwrap().events().cwd();
            if osc.is_empty() {
                view.session.cwd().unwrap_or_default()
            } else {
                osc
            }
        });
        let cached = self.git.get(&id);
        if branch_cache_valid(cached, &cwd) {
            let branch = cached.and_then(|(_, branch, _)| branch.clone());
            return (cwd, branch);
        }
        let branch = crate::git::branch(&cwd);
        self.git.insert(id, (cwd.clone(), branch.clone(), Instant::now()));
        (cwd, branch)
    }
}

impl Drop for Tab {
    /// Stop this tab's transfer worker; otherwise its thread keeps running for the app's life.
    fn drop(&mut self) {
        if let Some(queue) = &self.queue {
            queue.shutdown();
        }
    }
}

/// Remote sysmon of the active SSH tab: worker receiver + host + parsed history.
struct RemoteSysmon {
    rx: mpsc::Receiver<String>,
    host: String,
    data: Sysmon,
}

struct TermApp {
    tabs: Vec<Tab>,
    active: usize,
    /// `None` = new tabs cannot be made (SSH sessions need credentials, see M6).
    spawn: Option<Spawn>,
    /// Script statusbar (`data/statusbar.json`); `None` = the engine failed to load.
    statusbar: Option<Statusbar>,
    status_line: String,
    status_at: Instant,
    /// Error notice hold-until instant (see `show_status`).
    notice_at: Option<Instant>,
    /// CPU/memory history behind the statusbar sparkline (`src/sysmon.rs`).
    sysmon: Sysmon,
    /// Active tab + host whose sysmon is shown; `None` = local. A change drops the worker.
    remote_peer: Option<(usize, String)>,
    remote_sysmon: Option<RemoteSysmon>,
    /// Spawn backoff, so a dead worker is not retried every frame.
    remote_retry_at: Instant,
    /// Idle auto-lock (M7): last activity + threshold; `Duration::ZERO` disables it.
    last_activity: Instant,
    idle: Duration,
    /// `view.protocolName` for the script engine (`Shell` / `SSH`).
    protocol: String,
    font: FontId,
    /// Whole-window zoom (`text.zoomFactor`); 1.0 = 100%.
    zoom: f32,
    /// Terminal-body area of the active tab, remembered each frame (`Mux.*` geometry).
    pane_area: Rect,
    palette: Palette,
    /// Active theme (M7): name + colors, switchable from the menu/shortcuts.
    theme: Theme,
    /// Menubar from `data/menu.config`.
    menubar: Option<Menubar>,
    /// Fullscreen state (used by the `Window.FullScreen*` actions).
    fullscreen: bool,
    /// Command palette (Ctrl+Shift+P): open flag + filter query.
    palette_open: bool,
    palette_query: String,
    /// About window (Help -> About NeoTerm): open flag.
    about_open: bool,
    snapshot: Option<Snapshot>,
    /// Find bar (Ctrl+Shift+F): `find_open` holds keyboard input, `find_range` is the match.
    find_open: bool,
    find_focus: bool,
    query: String,
    find_error: Option<String>,
    find_range: Option<(i32, usize, i32, usize)>,
    /// Regex hints (`data/hints.json`): rules, the label overlay, and the spans it marks.
    hints: crate::hints::Hints,
    hint_mode: bool,
    hint_spans: Vec<(usize, usize, usize, usize)>,
    /// GL renderer/version reported by eframe, read once for Help -> About.
    renderer: Option<String>,
    /// Repaint hook handed to the reader threads, so output wakes the UI instead of a 60 fps poll.
    wake: Option<crate::term::Wake>,
    /// Lock screen; `None` = unlocked from the start. See `LockState`.
    lock: Option<LockState>,
    /// WindTerm-style left sidebar: sessions / file explorer / command history.
    sidebar_open: bool,
    sidebar_mode: SidebarMode,
    /// Sidebar width in points, dragged by the user and saved as `ui.sidebarWidth`.
    sidebar_width: f32,
    /// Set once the width differs from the loaded one, so the drag persists in one write.
    sidebar_dirty: bool,
    profile: Profile,
    sessions: Vec<crate::session::store::StoredSession>,
    /// Directory listed by the explorer pane + its entries `(name, is_dir)`.
    explorer_path: String,
    explorer_entries: Vec<(String, bool)>,
    explorer_error: Option<String>,
    /// False until the first `refresh_explorer`, so the pane fills on open.
    explorer_loaded: bool,
    /// Explorer entry whose context menu is open.
    explorer_menu: Option<String>,
    /// Command history (from the shell history file) + filter query.
    history: Vec<String>,
    history_query: String,
    /// Last history reload; the pane re-reads the file while it is open.
    history_at: Instant,
    /// Opens a saved session as a new tab; `None` when the app cannot connect out.
    session_spawn: Option<SessionSpawn>,
    /// Session handshake running on a worker thread: `(label, result)`, polled each frame.
    session_opening: Option<mpsc::Receiver<(String, Result<Opened, String>)>>,
    /// Saved entry behind `session_opening`, so the finished tab can keep it for `Duplicate`.
    opening_origin: Option<crate::session::store::StoredSession>,
    /// Add/edit form for a saved session; `None` = the form is closed.
    session_form: Option<SessionForm>,
    /// Session whose password was not sealed; kept for this run.
    pending_password: Option<crate::session::store::StoredSession>,
    /// Alt-screen paste waiting for confirmation (`terminal.altScreen.pasteDialog`).
    pending_paste: Option<String>,
    /// Folder matches shown under the caret after an ambiguous `Tab`; cleared on the next keystroke.
    suggestions: Option<Vec<String>>,
    /// The line the shell has so far, as far as the keys we sent let us follow it.
    typed: String,
    /// False once a key we cannot follow (arrow, Ctrl+A, a paste wrapper) touched the line.
    typed_known: bool,
    /// `(tab, pane)` the `typed` buffer belongs to; another pane starts a new line.
    typed_at: (usize, usize),
    /// Commands submitted this run, newest last; the ghost text prefers these over the file.
    submitted_history: Vec<String>,
    /// History text drawn dim after the caret; `End`/`Right` sends it to the shell.
    ghost: Option<String>,
    /// GUI Settings dialog state (`Window.OpenSettings` / Ctrl+Shift+,).
    settings_open: bool,
    /// Password manager dialog (`Application.PasswordManager`): open flag + add/edit form.
    passwords_open: bool,
    password_form: Option<PasswordForm>,
    /// Saved passwords of the active profile, with plaintext for this run only.
    passwords: Vec<StoredPassword>,
    /// SFTP native file dialog, filled by a worker thread (the call blocks).
    picker: Option<std::sync::mpsc::Receiver<PickerResult>>,
    /// Where the last `Choose folder…` landed: the next folder dialog opens there.
    last_local_dir: String,
    /// Upload dialog (`Upload` button in the Remote pane); `None` = closed.
    upload_form: Option<UploadForm>,
    /// Download dialog: opened by clicking a file, or by its context menu.
    download_form: Option<DownloadForm>,
    /// Rename / delete / new-folder dialogs of the Remote pane.
    rename_form: Option<RenameForm>,
    /// Pane rename buffer (`Mux.RenamePane`): the header text being edited.
    pane_rename: Option<String>,
    pane_error: Option<String>,
    /// Tab rename dialog: `(tab index, buffer)`; `None` = closed.
    tab_rename: Option<(usize, String)>,
    tab_error: Option<String>,
    delete_form: Option<DeleteForm>,
    new_folder_form: Option<NewFolderForm>,
    /// Permissions dialog (`chmod`) for one remote entry.
    chmod_form: Option<ChmodForm>,
    /// Remote entry whose context menu is open; keeps that row looking selected.
    remote_menu: Option<String>,
    /// Tools -> Profile: profile list dialog + New Profile form.
    profiles_open: bool,
    profiles: Vec<String>,
    /// Profile whose deletion waits for confirmation (`🗑` in Tools -> Profiles).
    confirm_delete: Option<String>,
    new_profile: ProfileForm,
    /// Cached `user.config` values the GUI can edit; `settings_changed` applies them.
    settings: Settings,
    /// `(toggle, captured label)` while the dialog waits for a shortcut; `None` = not capturing.
    capture: Option<(Toggle, String)>,
    /// UI language (`application.language`); copied from `Settings` and changed live.
    lang: Lang,
    /// False until the saved sessions/passwords are unsealed for the current unlock.
    unlocked_loaded: bool,
    /// False until the password manager has been read for this run (`passwords_dialog`).
    passwords_loaded: bool,
}

/// UI string for the current language (kept short because it is used ~100 times).
impl TermApp {
    fn tr(&self, key: L) -> &'static str {
        t(self.lang, key)
    }

    /// Master password of this run; empty while the profile is locked or has none set.
    fn master(&self) -> &str {
        self.lock.as_ref().map_or("", |lock| lock.master.as_str())
    }

    /// Encrypt a plaintext secret into `path` under this run's master password.
    fn seal(&self, path: &str, plaintext: &str) -> Result<String, String> {
        let master = self.master();
        if master.is_empty() {
            return Err(self.tr(L::ManagerNeedsMaster).to_owned());
        }
        self.profile
            .save_secret(path, master, plaintext)
            .map(|()| format!("{{cipher}}{path}"))
            .map_err(|error| error.to_string())
    }
}

/// Add/edit dialog state for one saved session (`uuid` empty = new).
#[derive(Default, Clone)]
struct SessionForm {
    uuid: String,
    kind: String,
    label: String,
    host: String,
    user: String,
    port: String,
    password: String,
    /// SSH only: identity file, used when no password is stored.
    key: String,
    /// SSH only: passphrase of an encrypted `key` (`session.keyPassphrase`).
    key_passphrase: String,
    /// SSH only: `session.proxyCommand`, `%h`/`%p`/`%r` expanded.
    proxy_command: String,
    /// SSH only: offer `$SSH_AUTH_SOCK` to the server (`ssh.agentForwarding`).
    agent_forward: bool,
    /// SSH only: also list the remote tree through SFTP (WindTerm-style).
    sftp: bool,
    /// Name of the saved password to log in with; empty = manual `password`.
    one_key: String,
    error: Option<String>,
}

/// Add/edit dialog state for one password manager entry (`name` empty = new).
#[derive(Default, Clone)]
struct PasswordForm {
    name: String,
    user: String,
    password: String,
    error: Option<String>,
}

/// Profile dialog state: the New Profile form inside the Tools -> Profiles window.
#[derive(Default, Clone)]
struct ProfileForm {
    name: String,
    master: String,
    /// Field-level error, cleared when the name is edited.
    error: Option<String>,
}

/// What the Remote-pane context menu (or a click) asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RemoteAction {
    /// Click, or `Open` in the menu: folder navigates, file downloads.
    Open,
    Download,
    Chmod,
    Rename,
    Delete,
}

/// What the Explorer context menu asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LocalAction {
    Rename,
    Delete,
}

/// What one native file dialog was asked to pick (see [`TermApp::open_picker`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum PickerKind {
    /// Local file to upload.
    UploadFile,
    /// Local folder to download into.
    DownloadFolder,
}

/// What a native dialog was picking for, and what came back (`None` = cancelled).
struct PickerResult {
    kind: PickerKind,
    path: Option<std::path::PathBuf>,
}

/// Download dialog state: which remote file, and the local folder or file for it.
#[derive(Clone)]
struct DownloadForm {
    /// Full remote path being downloaded.
    remote: String,
    /// Empty = use the default folder (`~/Downloads/neoterm`).
    local: String,
    error: Option<String>,
}

/// Rename dialog: which entry, and the new name typed for it.
#[derive(Clone)]
struct RenameForm {
    /// Full path being renamed.
    path: String,
    name: String,
    error: Option<String>,
    /// Grab the keyboard once, when the dialog opens.
    focus: bool,
    /// Explorer form (`std::fs`) instead of the SFTP client.
    local: bool,
}

/// Delete confirmation for one entry (`dir` picks remove_dir over remove).
#[derive(Clone)]
struct DeleteForm {
    path: String,
    dir: bool,
    local: bool,
}

/// "New folder"/"New file" dialog: name + the folder it lands in.
#[derive(Clone)]
struct NewFolderForm {
    /// Parent folder.
    parent: String,
    name: String,
    error: Option<String>,
    /// Grab the keyboard once, when the dialog opens.
    focus: bool,
    /// Explorer form (`std::fs`) instead of the SFTP client.
    local: bool,
    /// Create a file instead of a folder.
    file: bool,
}

/// Upload dialog state: local file + the remote folder it is written into.
#[derive(Default, Clone)]
struct UploadForm {
    local: String,
    remote: String,
    error: Option<String>,
}

/// Permissions dialog state: the remote path and the `chmod` string typed for it.
#[derive(Clone)]
struct ChmodForm {
    path: String,
    mode: String,
    error: Option<String>,
}

impl SessionForm {
    /// A new entry, defaulting to SSH (the common case), port 22 prefilled.
    fn new_ssh() -> Self {
        Self {
            kind: "ssh".to_owned(),
            port: "22".to_owned(),
            ..Self::default()
        }
    }

    /// Edit an existing entry; the password stays in the profile (never shown back).
    fn from_stored(session: &crate::session::store::StoredSession) -> Self {
        Self {
            uuid: session.uuid.clone(),
            kind: SessionKind::from_id(&session.protocol).id().to_owned(),
            label: session.label.clone(),
            host: session.target.clone(),
            user: session.user.clone(),
            port: if session.port == 0 {
                String::new()
            } else {
                session.port.to_string()
            },
            password: String::new(),
            key: session.key.clone(),
            // Blank on edit keeps the stored secret (same rule as `password`).
            key_passphrase: String::new(),
            proxy_command: session.proxy_command.clone(),
            agent_forward: session.agent_forward,
            sftp: session.sftp,
            one_key: session.one_key.clone(),
            error: None,
        }
    }

    fn kind(&self) -> SessionKind {
        SessionKind::from_id(&self.kind)
    }

    /// Switch protocol tab; the port follows the new default unless the user set one.
    fn set_kind(&mut self, kind: SessionKind) {
        let current: u16 = self.port.trim().parse().unwrap_or(0);
        if current == 0 || current == self.kind().default_port() {
            self.port = match kind {
                SessionKind::Shell => String::new(),
                other => other.default_port().to_string(),
            };
        }
        if kind != SessionKind::Ssh {
            self.sftp = false;
        }
        self.kind = kind.id().to_owned();
        self.error = None;
    }
}

impl TermApp {
    /// Session behind the active pane; tabs are always filled except right after the last closes.
    fn session(&mut self) -> &mut Box<dyn Session> {
        &mut self.tabs[self.active].active_mut().session
    }

    /// Grid of the active pane; the guard stays locked while in use.
    fn screen(&self) -> std::sync::MutexGuard<'_, Screen> {
        self.tabs[self.active].active().screen.lock().unwrap()
    }

    /// Host snapshot for the script engine; refreshed whenever the statusbar recomputes.
    fn host(&self) -> crate::script::Host {
        // One guard only: two `self.screen()` calls in one statement deadlock (non-reentrant Mutex).
        let (columns, rows) = {
            let screen = self.screen();
            (screen.columns() as u16, screen.screen_lines() as u16)
        };
        crate::script::Host {
            columns,
            rows,
            protocol: self.protocol.clone(),
            lang: self.lang,
            ..Default::default()
        }
    }

    /// Recompute the status line through JS; called every 500 ms, not every frame.
    fn refresh_status(&mut self) {
        self.sysmon.sample();
        // A fresh notice must outlive the 500 ms status refresh.
        if self.notice_at.is_some_and(|until| Instant::now() < until) {
            return;
        }
        self.notice_at = None;
        let line = {
            let host = self.host();
            match self.statusbar.as_ref() {
                Some(statusbar) => statusbar.line(&host),
                None => Ok(String::new()),
            }
        };
        self.status_line = match line {
            Ok(line) => line,
            Err(error) => format!("statusbar: {error}"),
        };
        self.status_at = Instant::now();
    }

    /// Follow the active tab: local `/proc`, or a worker reading `/proc` over SSH.
    /// The SSH exec runs on its own runtime, never on the UI thread.
    fn sync_sysmon(&mut self) {
        let peer = self.tabs[self.active]
            .active()
            .session
            .sysmon_peer()
            .map(|host| (self.active, host));
        if peer != self.remote_peer {
            self.remote_peer = peer.clone();
            self.remote_sysmon = None;
            self.remote_retry_at = Instant::now();
        }
        let Some((_, host)) = peer else {
            return;
        };
        let mut dead = false;
        if let Some(remote) = &mut self.remote_sysmon {
            loop {
                match remote.rx.try_recv() {
                    Ok(text) => remote.data.feed(&text),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        dead = true;
                        break;
                    }
                }
            }
        }
        if dead {
            self.remote_sysmon = None;
        }
        if self.remote_sysmon.is_some() || Instant::now() < self.remote_retry_at {
            return;
        }
        self.remote_retry_at = Instant::now() + Duration::from_secs(1);
        let (tx, rx) = mpsc::channel();
        if self.tabs[self.active].active().session.spawn_sysmon(tx) {
            self.remote_sysmon = Some(RemoteSysmon {
                rx,
                host,
                data: Sysmon::default(),
            });
        }
    }

    /// Active tab's working directory from OSC 7; `None` until the shell reports one.
    fn active_cwd(&self) -> Option<String> {
        let cwd = self.screen().events().cwd();
        (!cwd.is_empty()).then_some(cwd)
    }

    /// New local shell tab from `spawn` (Ctrl+Shift+T); on failure it logs and opens nothing.
    fn new_tab(&mut self, ctx: &egui::Context) {
        let Some(spawn) = &self.spawn else {
            return;
        };
        match spawn(self.active_cwd()) {
            Ok(session) => {
                self.tabs.push(Tab::new(session, None, String::new(), None));
                self.active = self.tabs.len() - 1;
            }
            Err(error) => eprintln!("neoterm: tab baru gagal: {error}"),
        }
        ctx.request_repaint();
    }

    /// Re-open a tab's saved entry as a new tab; a local shell tab just copies its cwd.
    fn duplicate_tab(&mut self, index: usize) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        if let Some(origin) = tab.origin.clone() {
            self.open_session(&origin);
            return;
        }
        // CLI / split-spawned tab with no saved entry: a fresh shell in the same directory.
        let cwd = tab
            .views
            .first()
            .map(|view| view.screen.lock().unwrap().events().cwd())
            .filter(|cwd| !cwd.is_empty());
        let Some(spawn) = &self.spawn else {
            return;
        };
        match spawn(cwd) {
            Ok(session) => {
                self.tabs
                    .insert(index + 1, Tab::new(session, None, String::new(), None));
                self.active = index + 1;
            }
            Err(error) => eprintln!("neoterm: duplikat tab gagal: {error}"),
        }
    }

    /// Move tab `index` to position `to` (drag reorder); the active tab follows.
    fn reorder_tab(&mut self, from: usize, to: usize) {
        if from == to || from >= self.tabs.len() || to >= self.tabs.len() {
            return;
        }
        let active = self.active;
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = if active == from {
            to
        } else if from < active && to >= active {
            active - 1
        } else if from > active && to <= active {
            active + 1
        } else {
            active
        };
    }

    /// Move tab `index` by `step` (`-1` left, `+1` right); the active tab follows it.
    fn move_tab(&mut self, index: usize, step: isize) {
        let target = index as isize + step;
        if index >= self.tabs.len() || target < 0 || target >= self.tabs.len() as isize {
            return;
        }
        let target = target as usize;
        self.tabs.swap(index, target);
        // Keep the view on the tab the user just dragged.
        if self.active == index {
            self.active = target;
        } else if self.active == target {
            self.active = index;
        }
    }

    /// Close tab `index`; closing the last tab closes the window.
    fn close_tab(&mut self, index: usize, ctx: &egui::Context) {
        if index >= self.tabs.len() {
            return;
        }
        self.tabs.remove(index);
        if self.tabs.is_empty() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        self.active = self.active.min(self.tabs.len() - 1);
    }

    /// Switch tab: a positive `step` goes right and wraps.
    fn cycle_tab(&mut self, step: isize) {
        self.active = wrap_tab(self.active, step, self.tabs.len());
    }

    /// Menubar from `data/menu.config`; labels and submenus follow the data, not hardcode.
    fn menu_bar(&mut self, ctx: &egui::Context) {
        let Some(menubar) = &self.menubar else {
            return;
        };
        let menus = menubar.menus().to_vec();
        let mut command = None;
        let chrome = self.palette.chrome();
        egui::TopBottomPanel::top("menubar")
            .frame(egui::Frame::NONE.fill(chrome).inner_margin(PANEL_PAD))
            .show(ctx, |ui| {
                drag_strip(ui, 26.0); // pertama, sebelum widget apa pun
                ui.horizontal(|ui| {
                    egui::MenuBar::new().ui(ui, |ui| {
                        for menu in &menus {
                            ui.menu_button(menu.label.clone(), |ui| {
                                self.menu_items(ui, &menu.entries, &mut command);
                            });
                        }
                    });
                    // Window controls live on the toolbar row, top-right, as in a normal app.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        window_controls(ui, ctx);
                    });
                });
            });
        if let Some(command) = command {
            self.apply_command(command, ctx);
        }
    }

    /// Fill one submenu; actions are only recorded and run after the panel is drawn.
    fn menu_items(&self, ui: &mut egui::Ui, items: &[Item], command: &mut Option<MenuCommand>) {
        for item in items {
            match item {
                Item::Separator => {
                    ui.separator();
                }
                Item::Sub(menu) => {
                    let (label, entries) = (menu.label.clone(), menu.entries.clone());
                    ui.menu_button(label, |ui| self.menu_items(ui, &entries, command));
                }
                // An entry without a mapped action shows disabled, never hidden.
                Item::Action { label, id }
                    if id.is_empty() && is_command_bar(label, "commandPalette") =>
                {
                    if ui.button(self.tr(L::CommandPaletteMenuItem)).clicked() {
                        ui.close();
                        *command = Some(MenuCommand::Palette);
                    }
                }
                Item::Action { label, id }
                    if id.is_empty() && is_command_bar(label, "selectAll") =>
                {
                    if ui.button(self.tr(L::SelectAll)).clicked() {
                        ui.close();
                        *command = Some(MenuCommand::SelectAll);
                    }
                }
                Item::Action { label, id } if id.is_empty() => {
                    ui.add_enabled(false, egui::Button::new(label));
                }
                // The theme list is filled at runtime (`Theme::names()`), like WindTerm.
                Item::Action { id, .. } if id == "Application.ThemeList" => {
                    ui.menu_button("Themes", |ui| {
                        for name in Theme::names() {
                            let active = name == self.theme.name;
                            if ui.selectable_label(active, name.clone()).clicked() {
                                ui.close();
                                *command = Some(MenuCommand::Theme(name));
                            }
                        }
                    });
                }
                Item::Action { label, id } => {
                    if ui.button(label).clicked() {
                        ui.close();
                        *command = Some(self.pick_command(id));
                    }
                }
            }
        }
    }

    /// A local command when the id is known; otherwise run its dossier script.
    fn pick_command(&self, id: &str) -> MenuCommand {
        let local = match id {
            "Terminal.NewSession" => Some(MenuCommand::NewSession),
            "Window.Close" => Some(MenuCommand::CloseTab),
            "Editor.Copy" => Some(MenuCommand::Copy),
            "Editor.Paste" => Some(MenuCommand::Paste),
            "Editor.SelectAll" | "Terminal.SelectAll" => Some(MenuCommand::SelectAll),
            "Help.About" => Some(MenuCommand::About),
            "Application.Exit" => Some(MenuCommand::Quit),
            "Window.TogglePaneFiler" | "Window.ShowPaneFiler" | "Dock.TogglePaneFiler" => {
                Some(MenuCommand::ToggleSidebar)
            }
            "Text.ZoomIn" => Some(MenuCommand::Zoom(self.zoom + ZOOM_STEP)),
            "Text.ZoomOut" => Some(MenuCommand::Zoom(self.zoom - ZOOM_STEP)),
            "Text.ResetZoom" => Some(MenuCommand::Zoom(1.0)),
            "Window.OpenSettings" | "Terminal.OpenDefaultSessionSettings" => {
                Some(MenuCommand::Settings)
            }
            "Application.PasswordManager" => Some(MenuCommand::PasswordManager),
            "Terminal.ReconnectSession" => Some(MenuCommand::Reconnect),
            "Application.SwitchProfile" | "Application.NewProfile" => Some(MenuCommand::Profiles),
            "Mux.SplitPaneRight" => Some(MenuCommand::SplitPane(crate::panes::Split::Right)),
            "Mux.SplitPaneLeft" => Some(MenuCommand::SplitPane(crate::panes::Split::Left)),
            "Mux.SplitPaneUp" => Some(MenuCommand::SplitPane(crate::panes::Split::Up)),
            "Mux.SplitPaneDown" => Some(MenuCommand::SplitPane(crate::panes::Split::Down)),
            "Mux.SelectPaneLeft" => Some(MenuCommand::SelectPane(crate::panes::Side::Left)),
            "Mux.SelectPaneRight" => Some(MenuCommand::SelectPane(crate::panes::Side::Right)),
            "Mux.SelectPaneAbove" => Some(MenuCommand::SelectPane(crate::panes::Side::Up)),
            "Mux.SelectPaneBelow" => Some(MenuCommand::SelectPane(crate::panes::Side::Down)),
            "Mux.SwapPaneLeft" => Some(MenuCommand::SwapPane(crate::panes::Side::Left)),
            "Mux.SwapPaneRight" => Some(MenuCommand::SwapPane(crate::panes::Side::Right)),
            "Mux.SwapPaneUp" => Some(MenuCommand::SwapPane(crate::panes::Side::Up)),
            "Mux.SwapPaneDown" => Some(MenuCommand::SwapPane(crate::panes::Side::Down)),
            "Mux.TogglePaneZoom" => Some(MenuCommand::ZoomPane),
            "Mux.KillPane" => Some(MenuCommand::ClosePane),
            "Mux.RenamePane" => Some(MenuCommand::RenamePane),
            _ if id.starts_with("Window.FullScreen") || id == "Window.ToggleFullScreen" => {
                Some(MenuCommand::FullScreen(self.fullscreen))
            }
            _ => None,
        };
        local.unwrap_or_else(|| MenuCommand::Script(id.to_owned()))
    }

    /// Run a menu command; `&mut self` is only usable after the panel closes.
    fn apply_command(&mut self, command: MenuCommand, ctx: &egui::Context) {
        match command {
            // Same dialog as the sidebar's `+ New`, so both entries match.
            MenuCommand::NewSession => self.open_new_session_form(),
            MenuCommand::CloseTab => self.close_tab(self.active, ctx),
            MenuCommand::Copy => {
                if let Some(text) = self.screen().selection_text() {
                    ctx.copy_text(text);
                }
            }
            MenuCommand::Paste => {
                let mode = self.screen().mode();
                let text = clipboard_read(false);
                self.paste_text(&text, mode);
            }
            MenuCommand::FullScreen(current) => {
                self.fullscreen = !current;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
            }
            MenuCommand::Theme(name) => match Theme::load(&name) {
                Ok(theme) => {
                    self.palette = Palette::from_theme(&theme, self.settings.appearance);
                    self.theme = theme;
                    apply_visuals(ctx, &self.theme, &self.palette);
                    self.settings.theme = name;
                    let _ = self.settings.write(&self.profile);
                }
                Err(error) => {
                    self.status_line = error;
                    self.status_at = Instant::now();
                }
            },
            MenuCommand::Palette => {
                self.palette_open = true;
                self.palette_query.clear();
            }
            MenuCommand::Zoom(factor) => self.set_zoom(ctx, factor),
            MenuCommand::Settings => self.settings_open = true,
            MenuCommand::PasswordManager => self.passwords_open = true,
            MenuCommand::Reconnect => {
                let (columns, rows) = {
                    let screen = self.screen();
                    (screen.columns() as u16, screen.screen_lines() as u16)
                };
                let result = self.session().reconnect(columns, rows);
                self.status_line = match result {
                    Ok(()) => self.tr(L::ReconnectDone).to_owned(),
                    Err(error) => format!("{}: {error}", self.tr(L::ReconnectFailed)),
                };
                self.status_at = Instant::now();
            }
            MenuCommand::Profiles => {
                self.profiles = Profile::names();
                self.profiles_open = true;
            }
            MenuCommand::ToggleSidebar => self.sidebar_open = !self.sidebar_open,
            MenuCommand::SplitPane(side) => self.split_pane(side, ctx),
            MenuCommand::SelectPane(side) => self.select_pane(side),
            MenuCommand::SwapPane(side) => self.swap_pane(side),
            MenuCommand::ZoomPane => {
                let tab = &mut self.tabs[self.active];
                tab.panes.zoom(tab.active_pane);
            }
            MenuCommand::ClosePane => self.close_pane(ctx),
            MenuCommand::RenamePane => {
                let tab = &self.tabs[self.active];
                let title = tab
                    .panes
                    .title(tab.active_pane)
                    .unwrap_or_default()
                    .to_owned();
                self.pane_rename = Some(title);
                self.pane_error = None;
            }
            MenuCommand::SelectAll => {
                let (rows, columns) = {
                    let screen = self.screen();
                    (screen.screen_lines(), screen.columns())
                };
                let mut screen = self.screen();
                screen.selection_start(0, 0, SelectionType::Lines);
                screen.selection_update(rows.saturating_sub(1), columns.saturating_sub(1));
            }
            MenuCommand::About => self.about_open = true,
            MenuCommand::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            MenuCommand::Script(id) => self.run_script(&id),
        }
    }

    /// Actions without a local match run through the M4 engine; output/errors go to the status line.
    fn run_script(&mut self, id: &str) {
        let result = self
            .statusbar
            .as_ref()
            .ok_or_else(|| self.tr(L::EngineUnavailable).to_owned())
            .and_then(|statusbar| crate::menu::run_action(statusbar.engine(), id));
        self.status_line = match result {
            Ok(output) if output.is_empty() => id.to_owned(),
            Ok(output) => output,
            Err(error) => format!("{id}: {error}"),
        };
        self.status_at = Instant::now();
    }
    /// Actions matching the query: the id plus the action `text` (case-insensitive).
    fn search_actions(&self, query: &str) -> Vec<(String, String)> {
        let Some(statusbar) = self.statusbar.as_ref() else {
            return Vec::new();
        };
        let needle = query.trim().to_lowercase();
        let mut hits: Vec<(String, String)> = statusbar
            .engine()
            .registry()
            .actions
            .iter()
            .filter(|(id, meta)| {
                needle.is_empty()
                    || id.to_lowercase().contains(&needle)
                    || meta.text.to_lowercase().contains(&needle)
            })
            .map(|(id, meta)| (id.clone(), crate::menu::clean(&meta.text)))
            .collect();
        hits.truncate(50);
        hits
    }

    /// Command palette: action list from the registry, Enter runs the selection.
    fn palette(&mut self, ctx: &egui::Context) {
        let hits = self.search_actions(&self.palette_query);
        let mut chosen = None;
        let lang = self.lang;
        egui::Window::new(t(lang, L::CommandPalette))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 80.0))
            .show(ctx, |ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.palette_query)
                        .hint_text(t(lang, L::CommandPaletteHint))
                        .desired_width(320.0),
                );
                field.request_focus();
                let enter = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
                let escape = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
                egui::ScrollArea::vertical()
                    .max_height(240.0)
                    .show(ui, |ui| {
                        for (id, label) in &hits {
                            if ui.button(format!("{label}  ({id})")).clicked() {
                                chosen = Some(id.clone());
                            }
                        }
                    });
                if escape {
                    self.palette_open = false;
                }
                if enter && let Some((id, _)) = hits.first() {
                    chosen = Some(id.clone());
                }
            });
        if let Some(id) = chosen {
            self.palette_open = false;
            self.apply_command(self.pick_command(&id), ctx);
        }
    }

    /// About window: name + version + the project homepage link.
    fn about(&mut self, ctx: &egui::Context) {
        let mut open = self.about_open;
        let mut escape = false;
        let lang = self.lang;
        egui::Window::new("About NeoTerm")
            .collapsible(false)
            .resizable(false)
            // No anchor: an anchored window cannot be dragged.
            .default_pos(ctx.content_rect().center() - Vec2::new(150.0, 80.0))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(egui::RichText::new("NeoTerm").heading());
                ui.label(format!("version {}", env!("CARGO_PKG_VERSION")));
                ui.label(t(lang, L::AboutDesc));
                ui.separator();
                if let Some(renderer) = &self.renderer {
                    ui.label(egui::RichText::new(renderer).weak());
                }
                if ui.link(HOMEPAGE).clicked() {
                    open_link(HOMEPAGE);
                }
                ui.label(t(lang, L::License));
                escape = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
            });
        self.about_open = open && !escape;
    }

    /// Password manager (`Application.PasswordManager`): saved logins for this profile.
    fn passwords_dialog(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let mut open = self.passwords_open;
        if !open {
            return;
        }
        // First open reads the profile store; later edits work on the in-memory copy.
        if !self.passwords_loaded {
            self.passwords_loaded = true;
            self.reload_passwords();
        }
        let mut edit: Option<PasswordForm> = None;
        let mut remove: Option<String> = None;
        let mut form = self.password_form.take();
        let (mut form_save, mut form_cancel) = (false, false);
        // Without a master password there is nowhere to seal the entries.
        let locked = self.master().is_empty();

        egui::Window::new(t(lang, L::PasswordManager))
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(format!(
                    "{} — {}",
                    self.profile.name,
                    t(lang, L::SavedPasswords)
                ));
                if locked {
                    ui.weak(t(lang, L::ManagerNeedsMaster));
                }
                ui.separator();
                if self.passwords.is_empty() {
                    ui.weak(t(lang, L::PasswordsEmpty));
                }
                for entry in &self.passwords {
                    ui.horizontal(|ui| {
                        let name = if entry.user.is_empty() {
                            entry.name.clone()
                        } else {
                            format!("{} ({})", entry.name, entry.user)
                        };
                        ui.label(name);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_small_button_enabled(ui, Icon::Trash, !locked, 12.0)
                                .on_hover_text(t(lang, L::DeletePassword))
                                .clicked()
                            {
                                remove = Some(entry.name.clone());
                            }
                            if icon_small_button_enabled(ui, Icon::Edit, !locked, 12.0)
                                .on_hover_text(t(lang, L::EditPassword))
                                .clicked()
                            {
                                edit = Some(PasswordForm {
                                    name: entry.name.clone(),
                                    user: entry.user.clone(),
                                    password: entry.password.clone(),
                                    error: None,
                                });
                            }
                        });
                    });
                }
                ui.separator();
                let add = if form.as_ref().is_some_and(|form| !form.name.is_empty()) {
                    L::EditPassword
                } else {
                    L::NewPassword
                };
                if ui
                    .add_enabled(!locked, egui::Button::new(t(lang, add)))
                    .clicked()
                {
                    edit = Some(PasswordForm::default());
                }
                if let Some(form) = form.as_mut() {
                    ui.separator();
                    form_row(ui, t(lang, L::Name), |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut form.name)
                                .hint_text(t(lang, L::PasswordNameHint))
                                .desired_width(240.0),
                        );
                    });
                    form_row(ui, t(lang, L::User), |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut form.user)
                                .hint_text(t(lang, L::PasswordUserHint))
                                .desired_width(240.0),
                        );
                    });
                    form_row(ui, t(lang, L::Password), |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut form.password)
                                .password(true)
                                .hint_text(t(lang, L::PasswordHint))
                                .desired_width(240.0),
                        );
                    });
                    if let Some(error) = &form.error {
                        ui.colored_label(Color32::LIGHT_RED, error);
                    }
                    ui.horizontal(|ui| {
                        form_save = ui.button(t(lang, L::Save)).clicked();
                        form_cancel = ui.button(t(lang, L::Cancel)).clicked();
                    });
                    form_cancel |= ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
                }
            });

        if let Some(name) = remove {
            // Sessions pointing at the removed entry fall back to their own password.
            self.passwords.retain(|entry| entry.name != name);
            if let Err(error) = self.save_passwords() {
                self.show_status(&error);
            }
        }
        if let Some(form) = edit {
            self.password_form = Some(form);
        } else if form_save {
            // `form` local = field state of this frame; keep it open when saving fails.
            if let Some(mut form) = form {
                match self.store_password(&mut form) {
                    Ok(()) => self.reload_passwords(),
                    Err(error) => {
                        form.error = Some(error);
                        self.password_form = Some(form);
                    }
                }
            }
        } else if !form_cancel {
            // Put this frame's form back; `self.password_form` was emptied at the top.
            self.password_form = form;
        }
        self.passwords_open = open;
    }

    /// Validate + persist one password manager entry; the name is the key.
    fn store_password(&mut self, form: &mut PasswordForm) -> Result<(), String> {
        let name = form.name.trim().to_owned();
        // The name is also the blob file name, so it must not escape the profile directory.
        if !crate::session::store::valid_name(&name) {
            return Err(self.tr(L::NameInvalid).to_owned());
        }
        let entry = StoredPassword {
            name: name.clone(),
            user: form.user.trim().to_owned(),
            password: form.password.clone(),
        };
        match self.passwords.iter_mut().find(|other| other.name == name) {
            Some(existing) => *existing = entry,
            None => self.passwords.push(entry),
        }
        self.save_passwords()
    }

    /// Tools -> Profiles: list, switch, create and delete profiles.
    fn profiles_dialog(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let mut open = self.profiles_open;
        if !open {
            return;
        }
        let mut create = false;
        let mut escape = false;
        let mut switch: Option<String> = None;
        let mut ask_delete: Option<String> = None;
        let (mut do_delete, mut cancel_delete) = (false, false);
        // The row actions run after the window closes, so they can borrow `self` mutably.
        let profiles = self.profiles.clone();
        let active = self.profile.name.clone();
        let confirm = self.confirm_delete.clone();
        egui::Window::new(t(lang, L::Profiles))
            .collapsible(false)
            .resizable(false)
            .default_width(380.0)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(format!("{}: {active}", t(lang, L::ProfileActive)));
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(180.0)
                    .show(ui, |ui| {
                        for name in &profiles {
                            let current = *name == active;
                            let label = if current {
                                format!("{name} — {}", t(lang, L::ProfileActive))
                            } else {
                                name.clone()
                            };
                            ui.horizontal(|ui| {
                                ui.label(label);
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if icon_small_button_enabled(
                                            ui,
                                            Icon::Trash,
                                            !current,
                                            12.0,
                                        )
                                        .on_hover_text(t(lang, L::DeleteProfile))
                                        .clicked()
                                        {
                                            ask_delete = Some(name.clone());
                                        }
                                        if ui
                                            .add_enabled(
                                                !current,
                                                egui::Button::new(t(lang, L::Switch)),
                                            )
                                            .clicked()
                                        {
                                            switch = Some(name.clone());
                                        }
                                    },
                                );
                            });
                        }
                    });
                if let Some(name) = &confirm {
                    ui.separator();
                    ui.colored_label(
                        Color32::LIGHT_RED,
                        format!("{name}: {}", t(lang, L::ConfirmDelete)),
                    );
                    ui.horizontal(|ui| {
                        do_delete = ui.button(t(lang, L::DeleteProfile)).clicked();
                        cancel_delete = ui.button(t(lang, L::Cancel)).clicked();
                    });
                }
                ui.separator();
                ui.strong(t(lang, L::NewProfile));
                form_row(ui, t(lang, L::ProfileName), |ui| {
                    let name = ui.add(
                        egui::TextEdit::singleline(&mut self.new_profile.name)
                            .hint_text(t(lang, L::ProfileNameHint))
                            .desired_width(200.0),
                    );
                    // Editing the name clears the "already exists" error.
                    if name.changed() {
                        self.new_profile.error = None;
                    }
                });
                form_row(ui, t(lang, L::ProfileMasterPassword), |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_profile.master)
                            .password(true)
                            .hint_text(t(lang, L::ProfileMasterHint))
                            .desired_width(200.0),
                    );
                });
                if let Some(error) = &self.new_profile.error {
                    ui.colored_label(Color32::LIGHT_RED, error);
                }
                create = ui.button(t(lang, L::NewProfile)).clicked();
                escape = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
            });
        self.profiles_open = open && !escape;
        if let Some(name) = ask_delete {
            self.confirm_delete = Some(name);
        }
        if cancel_delete {
            self.confirm_delete = None;
        }
        if do_delete && let Some(name) = self.confirm_delete.take() {
            self.delete_profile(&name);
        }
        if let Some(name) = switch {
            self.switch_profile(ctx, &name, "");
        }
        if create {
            let master = self.new_profile.master.clone();
            match self.create_profile() {
                Ok(name) => self.switch_profile(ctx, &name, &master),
                Err(error) => self.new_profile.error = Some(error),
            }
        }
    }

    /// Point the app at another profile; `master` is the password typed at creation (empty = ask).
    fn switch_profile(&mut self, ctx: &egui::Context, name: &str, master: &str) {
        if name == self.profile.name {
            return;
        }
        self.profile = Profile::open(name.to_owned());
        // The next start opens the same profile (`NEOTERM_PROFILE` still wins when set).
        let _ = crate::session::store::set_active_name(name);
        self.settings = Settings::read(&self.profile);
        self.lang = self.settings.lang;
        self.sidebar_open = self.settings.sidebar;
        // A profile with a master password must be unlocked again, right now.
        self.lock = self
            .profile
            .has_master_password()
            .then(|| LockState::new(self.profile.clone(), master));
        self.unlocked_loaded = false;
        self.passwords_loaded = false;
        self.passwords.clear();
        self.password_form = None;
        self.session_form = None;
        self.pending_password = None;
        self.reload_sessions();
        self.settings_changed(ctx, true);
        self.show_status(&format!("{}: {name}", t(self.lang, L::ProfileActive)));
    }

    /// Delete a profile directory after the confirmation; the active profile is kept.
    fn delete_profile(&mut self, name: &str) {
        if name == self.profile.name {
            return;
        }
        let error = Profile::open(name.to_owned()).delete().err();
        self.profiles = Profile::names();
        match error {
            None => self.show_status(&t(self.lang, L::ProfileDeleted).replace("{}", name)),
            Some(error) => self.show_status(&error.to_string()),
        }
    }

    /// Create the profile from `new_profile`; returns its name for the switch.
    fn create_profile(&mut self) -> Result<String, String> {
        let lang = self.lang;
        let name = self.new_profile.name.trim().to_owned();
        if !crate::session::store::valid_name(&name) {
            return Err(t(lang, L::NameInvalid).to_owned());
        }
        if Profile::names().iter().any(|other| other == &name) {
            return Err(t(lang, L::ProfileNameTaken).to_owned());
        }
        let profile = Profile::open(name.clone());
        profile
            .create()
            .map_err(|error| format!("{}{error}", t(lang, L::ProfileCreateFailed)))?;
        // An empty master password leaves the profile unlocked, so nothing needs sealing yet.
        if !self.new_profile.master.is_empty() {
            profile
                .set_master_password(&self.new_profile.master)
                .map_err(|error| format!("{}{error}", t(lang, L::ProfileCreateFailed)))?;
        }
        self.profiles = Profile::names();
        self.new_profile = ProfileForm::default();
        Ok(name)
    }

    /// GUI Settings (`Window.OpenSettings`): every option this app actually honours.
    fn settings_dialog(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let lang_before = self.settings.lang;
        let mut open = true;
        let mut changed = false;
        let mut save = false;
        let mut cancel = false;
        let mut capture = self.capture.take();
        let family_before = self.settings.font_family.clone();
        // Copy the language out: widgets borrow `&mut` fields while `t(self.lang)` would borrow `self`.
        let lang = self.lang;
        // While capturing, Esc cancels and any modified key becomes the new shortcut.
        if capture.is_some() {
            let pressed = ctx.input(|i| {
                i.events.iter().find_map(|event| match event {
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } => Some((*key, *modifiers)),
                    _ => None,
                })
            });
            if let Some((key, modifiers)) = pressed {
                if key == Key::Escape {
                    capture = None;
                } else if modifiers.any() {
                    let label = Binding::new(key, modifiers).label();
                    if let Some((toggle, _)) = capture.take()
                        && !label.is_empty()
                    {
                        self.settings.bindings.insert(toggle, label);
                        changed = true;
                    }
                }
            }
        }
        egui::Window::new(t(lang, L::Settings))
            .collapsible(false)
            .resizable(false)
            .default_width(560.0)
            // Keep the title and the Save/Cancel row on screen even on a short window.
            .max_height(ctx.content_rect().height() * 0.9)
            .vscroll(true)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .open(&mut open)
            .show(ctx, |ui| {
                egui::Grid::new("settings-values")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        settings_row(ui, t(lang, L::FontSize), false, |ui| {
                            changed |= ui
                                .add(egui::Slider::new(
                                    &mut self.settings.font_size,
                                    FONT_MIN..=FONT_MAX,
                                ))
                                .changed();
                        });
                        settings_row(ui, t(lang, L::FontFamily), false, |ui| {
                            changed |= ui
                                .add(
                                    egui::TextEdit::singleline(&mut self.settings.font_family)
                                        .hint_text(t(lang, L::FontFamilyHint))
                                        .desired_width(240.0),
                                )
                                .changed();
                        });
                        settings_row(ui, t(lang, L::Scrollback), false, |ui| {
                            changed |= ui
                                .add(
                                    egui::DragValue::new(&mut self.settings.scrollback)
                                        .range(100..=SCROLLBACK_MAX)
                                        .speed(500.0),
                                )
                                .changed();
                        });
                        settings_row(ui, t(lang, L::WheelLines), false, |ui| {
                            changed |= ui
                                .add(egui::Slider::new(
                                    &mut self.settings.wheel_lines,
                                    1.0..=20.0,
                                ))
                                .changed();
                        });
                        settings_row(ui, t(lang, L::Relock), false, |ui| {
                            changed |= ui
                                .add(
                                    egui::DragValue::new(&mut self.settings.relock_idle)
                                        .range(0.0..=7200.0)
                                        .speed(10.0),
                                )
                                .on_hover_text(t(lang, L::RelockHint))
                                .changed();
                        });
                        settings_row(ui, t(lang, L::ShellProgram), false, |ui| {
                            changed |= ui
                                .add(
                                    egui::TextEdit::singleline(&mut self.settings.shell_program)
                                        .hint_text("$SHELL")
                                        .desired_width(240.0),
                                )
                                .on_hover_text(t(lang, L::ShellProgramHint))
                                .changed();
                        });
                        settings_row(ui, t(lang, L::WorkingDirectory), false, |ui| {
                            changed |= ui
                                .add(
                                    egui::TextEdit::singleline(
                                        &mut self.settings.working_directory,
                                    )
                                    .hint_text("~")
                                    .desired_width(240.0),
                                )
                                .changed();
                        });
                        settings_row(ui, t(lang, L::Language), false, |ui| {
                            let mut chosen = self.settings.lang;
                            egui::ComboBox::from_id_salt("settings-language")
                                .selected_text(chosen.label())
                                .show_ui(ui, |ui| {
                                    for lang in Lang::all() {
                                        ui.selectable_value(&mut chosen, lang, lang.label());
                                    }
                                });
                            if chosen != self.settings.lang {
                                self.settings.set_lang(chosen);
                                changed = true;
                            }
                        });
                        settings_row(ui, t(lang, L::Appearance), false, |ui| {
                            ui.horizontal(|ui| {
                                let mut chosen = self.settings.appearance;
                                egui::ComboBox::from_id_salt("settings-appearance")
                                    .selected_text(t(lang, chosen.label_key()))
                                    .show_ui(ui, |ui| {
                                        for option in Appearance::all() {
                                            ui.selectable_value(
                                                &mut chosen,
                                                option,
                                                t(lang, option.label_key()),
                                            );
                                        }
                                    });
                                if chosen != self.settings.appearance {
                                    self.settings.appearance = chosen;
                                    changed = true;
                                }
                                ui.label(
                                    egui::RichText::new(t(lang, L::AppearanceHint))
                                        .weak()
                                        .small(),
                                );
                            });
                        });
                    });
                ui.separator();
                let lang = self.lang;
                ui.label(egui::RichText::new(t(lang, L::Behaviour)).strong());
                egui::Grid::new("settings-toggles")
                    .num_columns(3)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        for toggle in Toggle::all() {
                            let mut on = self.settings.get(toggle);
                            if ui.checkbox(&mut on, t(lang, toggle.label_key())).changed() {
                                self.settings.set(toggle, on);
                                changed = true;
                            }
                            let waiting = capture.as_ref().is_some_and(|(t, _)| *t == toggle);
                            let bound = self
                                .settings
                                .bindings
                                .get(&toggle)
                                .cloned()
                                .unwrap_or_default();
                            let shown = if waiting {
                                t(lang, L::CaptureKey).to_owned()
                            } else if bound.is_empty() {
                                "—".to_owned()
                            } else {
                                bound.clone()
                            };
                            ui.label(egui::RichText::new(shown).monospace());
                            ui.horizontal(|ui| {
                                if ui.button("Set").clicked() {
                                    capture = Some((toggle, String::new()));
                                }
                                if !bound.is_empty() && ui.button("Clear").clicked() {
                                    self.settings.bindings.remove(&toggle);
                                    changed = true;
                                }
                            });
                            ui.end_row();
                        }
                    });
                ui.label(
                    egui::RichText::new(format!(
                        "{} {}\n{}",
                        self.profile.name,
                        "— user.config",
                        t(lang, L::ShortcutHint)
                    ))
                    .weak(),
                );
                ui.separator();
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        save = ui.button(t(lang, L::Save)).clicked();
                        cancel = ui.button(t(lang, L::Cancel)).clicked();
                    });
                });
                cancel |= ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
            });
        self.capture = capture;
        if changed {
            // Font/scrollback/sidebar apply at once; the rest take effect where they are read.
            let family_changed = family_before != self.settings.font_family;
            if lang_before != self.settings.lang {
                self.lang = self.settings.lang;
            }
            self.settings_changed(ctx, family_changed);
        }
        if save {
            match self.settings.write(&self.profile) {
                Ok(()) => self.show_status(self.tr(L::SaveSettings)),
                Err(error) => {
                    let message = format!("{}{error}", self.tr(L::SaveSettingsFailed));
                    self.show_status(&message);
                }
            }
        }
        if cancel {
            // Back out: re-read the profile so live-applied changes are undone.
            self.settings = Settings::read(&self.profile);
            self.lang = self.settings.lang;
            self.settings_changed(ctx, family_before != self.settings.font_family);
        }
        self.settings_open = open && !save && !cancel;
    }

    /// Paste into the session; a multi-line paste into the alt screen asks first when enabled.
    fn paste_text(&mut self, text: &str, mode: TermMode) {
        if text.is_empty() {
            return;
        }
        if self.settings.paste_dialog && mode.contains(TermMode::ALT_SCREEN) && text.contains('\n')
        {
            self.pending_paste = Some(text.to_owned());
            return;
        }
        let _ = self.session().write(&paste_bytes(text, mode));
    }

    /// Auto-copy-on-select: mirror the selection into both X11 selections.
    fn copy_selection(&self) {
        if !self.settings.copy_on_select {
            return;
        }
        if let Some(text) = self.screen().selection_text() {
            clipboard_write(&text, true);
            clipboard_write(&text, false);
        }
    }

    /// Hand every pane's reader thread the repaint hook; a new pane gets it on its first frame.
    fn arm_wake(&mut self, ctx: &egui::Context) {
        if self.wake.is_none() {
            let ctx = ctx.clone();
            self.wake = Some(Arc::new(move || ctx.request_repaint()));
        }
        let Some(wake) = self.wake.as_ref() else {
            return;
        };
        for tab in &mut self.tabs {
            for view in &mut tab.views {
                let mut screen = view.screen.lock().unwrap();
                if !screen.has_wake(wake) {
                    screen.set_wake(Arc::clone(wake));
                }
            }
        }
    }

    /// Keyboard half of hint mode: a label activates its hint, Esc leaves, anything else types.
    fn hint_keys(&mut self, events: Vec<egui::Event>) -> Vec<egui::Event> {
        let mut rest = Vec::new();
        for event in events {
            if matches!(&event, egui::Event::Key { key: Key::Escape, pressed: true, .. }) {
                self.hint_mode = false;
                continue;
            }
            let label = match &event {
                egui::Event::Key { key, pressed: true, modifiers, .. }
                    if !modifiers.ctrl && !modifiers.alt && !modifiers.shift =>
                {
                    key_char(*key)
                }
                _ => None,
            };
            let hit = label.and_then(|ch| {
                (0..self.hint_spans.len()).find(|index| hint_label(*index) == Some(ch))
            });
            if let Some(index) = hit {
                self.activate(index);
                self.hint_mode = false;
                // The `Text` twin of this press belongs to the hint, not to the shell.
                return Vec::new();
            }
            if matches!(&event, egui::Event::Key { pressed: true, .. }) {
                self.hint_mode = false;
            }
            rest.push(event);
        }
        rest
    }

    /// Run the hint behind a label: the text comes from the grid cells it marked.
    fn activate(&mut self, index: usize) {
        let Some(&(rule, row, start, end)) = self.hint_spans.get(index) else {
            return;
        };
        let text = self.screen().span_text(row, start, end);
        if !text.is_empty() {
            self.activate_hint(rule, &text);
        }
    }

    /// A hint's action: `open` goes through `xdg-open` (URL/path), anything else is copied.
    fn activate_hint(&mut self, rule: usize, text: &str) {
        match self.hints.rule(rule).map(|rule| rule.action) {
            Some(crate::hints::Action::Open) => open_link(text),
            _ => {
                clipboard_write(text, false);
                let message = format!("{} {text}", self.tr(L::HintCopied));
                self.show_status(&message);
            }
        }
    }

    /// Shift+arrow selection (xterm-style): extend one cell/line from the anchor.
    fn keyboard_select(&mut self, key: Key) {
        let view = self.tabs[self.active].active_mut();
        let (columns, top, bottom) = {
            let screen = view.screen.lock().unwrap();
            let (top, bottom) = screen.viewport_lines();
            (screen.columns(), top, bottom)
        };
        let (anchor, caret) = match view.keyboard_sel {
            Some(pair) => pair,
            None => {
                let point = view.screen.lock().unwrap().cursor_point();
                (point, point)
            }
        };
        let moved = match key {
            Key::ArrowLeft if caret.column.0 == 0 => Point::new(caret.line - 1, Column(columns - 1)),
            Key::ArrowLeft => Point::new(caret.line, Column(caret.column.0 - 1)),
            Key::ArrowRight if caret.column.0 + 1 >= columns => Point::new(caret.line + 1, Column(0)),
            Key::ArrowRight => Point::new(caret.line, Column(caret.column.0 + 1)),
            Key::ArrowUp => Point::new(caret.line - 1, caret.column),
            Key::ArrowDown => Point::new(caret.line + 1, caret.column),
            _ => caret,
        };
        let caret = Point::new(Line(moved.line.0.clamp(top.0, bottom.0)), moved.column);
        view.keyboard_sel = Some((anchor, caret));
        view.screen.lock().unwrap().select_points(anchor, caret);
    }

    /// Confirm dialog for an alt-screen paste; Enter = paste, Esc = cancel.
    fn paste_dialog(&mut self, ctx: &egui::Context) {
        let Some(text) = self.pending_paste.clone() else {
            return;
        };
        let mode = self.screen().mode();
        let lang = self.lang;
        let mut decision = None;
        egui::Window::new(t(lang, L::Paste))
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(
                    t(lang, L::PasteAltScreen).replace("{}", &text.lines().count().to_string()),
                );
                ui.add(
                    egui::TextEdit::multiline(&mut text.as_str())
                        .desired_rows(4)
                        .desired_width(400.0)
                        .interactive(false),
                );
                ui.separator();
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(t(lang, L::Paste)).clicked() {
                            decision = Some(true);
                        }
                        if ui.button(t(lang, L::Cancel)).clicked() {
                            decision = Some(false);
                        }
                    });
                });
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                    decision = Some(true);
                }
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                    decision = Some(false);
                }
            });
        if decision == Some(true) {
            let _ = self.session().write(&paste_bytes(&text, mode));
        }
        if decision.is_some() {
            self.pending_paste = None;
        }
    }

    /// Tab bar: pick a tab, close per tab, open a new one (Ctrl+Shift+T).
    fn tab_bar(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let chrome = self.palette.chrome();
        // Resolve every tab's branch up front: the closure below only gets `&self.tabs`.
        let branches: Vec<Option<String>> = (0..self.tabs.len())
            .map(|index| {
                let tab = &mut self.tabs[index];
                let pane = tab.active_pane;
                tab.cwd_and_branch(pane).1
            })
            .collect();

        egui::TopBottomPanel::top("tabs")
            .frame(egui::Frame::NONE.fill(chrome).inner_margin(PANEL_PAD))
            .show(ctx, |ui| {
                drag_strip(ui, 32.0); // pertama
                ui.set_height(32.0);
                ui.horizontal(|ui| {
                    // MobaXterm-style toolbar toggle for the sidebar.
                    if icon_button(ui, Icon::Sidebar, self.sidebar_open, 14.0)
                        .on_hover_text(t(lang, L::TabBarTooltip))
                        .clicked()
                    {
                        self.sidebar_open = !self.sidebar_open;
                    }

                    let (mut select, mut close) = (None, None);
                    let mut action: Option<TabAction> = None;
                    let mut drop_at: Option<(usize, usize)> = None;
                    for (index, tab) in self.tabs.iter().enumerate() {
                        let mut label = if tab.title.is_empty() {
                            format!("{}: shell", index + 1)
                        } else {
                            tab.title.clone()
                        };
                        if let Some(branch) = branches.get(index).and_then(Option::as_deref) {
                            label.push_str(&format!(" ({branch})"));
                        }
                        let response = ui.add(
                            egui::Button::selectable(index == self.active, label)
                                .sense(egui::Sense::click_and_drag()),
                        );
                        // Draft reorder: a line marks where the dragged tab would land.
                        if response
                            .dnd_hover_payload::<usize>()
                            .is_some_and(|from| *from != index)
                        {
                            ui.painter().vline(
                                response.rect.left(),
                                response.rect.y_range(),
                                Stroke::new(2.0, ui.visuals().selection.bg_fill),
                            );
                        }
                        if let Some(from) = response.dnd_release_payload::<usize>() {
                            drop_at = Some((*from, index));
                        }
                        response.dnd_set_drag_payload(index);
                        if response.clicked() {
                            select = Some(index);
                        }
                        response.context_menu(|ui| {
                            if ui.button(t(lang, L::Duplicate)).clicked() {
                                action = Some(TabAction::Duplicate(index));
                                ui.close();
                            }
                            if ui.button(t(lang, L::RenameTab)).clicked() {
                                action = Some(TabAction::Rename(index));
                                ui.close();
                            }
                            ui.separator();
                            if ui
                                .add_enabled(index > 0, egui::Button::new(t(lang, L::MoveLeft)))
                                .clicked()
                            {
                                action = Some(TabAction::Move(index, -1));
                                ui.close();
                            }
                            if ui
                                .add_enabled(
                                    index + 1 < self.tabs.len(),
                                    egui::Button::new(t(lang, L::MoveRight)),
                                )
                                .clicked()
                            {
                                action = Some(TabAction::Move(index, 1));
                                ui.close();
                            }
                            ui.separator();
                            if ui.button(t(lang, L::CloseTab)).clicked() {
                                action = Some(TabAction::Close(index));
                                ui.close();
                            }
                        });
                        if self.tabs.len() > 1 {
                            let (rect, response) =
                                ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::click());
                            if response.hovered() {
                                ui.painter().circle_filled(
                                    rect.center(),
                                    9.0,
                                    Color32::from_rgba_unmultiplied(255, 255, 255, 30),
                                );
                            }
                            let color = if response.hovered() {
                                Color32::WHITE
                            } else {
                                ui.visuals().text_color().gamma_multiply(0.6)
                            };
                            Icon::Close.paint(ui.painter(), rect, color, 8.0);
                            if response.clicked() {
                                close = Some(index);
                            }
                        }
                    }

                    if self.session_spawn.is_some()
                        && icon_button(ui, Icon::Plus, false, 13.0)
                            .on_hover_text(if self.spawn.is_some() {
                                t(lang, L::NewTabTooltip)
                            } else {
                                t(lang, L::NewSessionTooltip)
                            })
                            .clicked()
                    {
                        // Shell windows open a shell straight away; SSH/telnet windows open the dialog.
                        if self.spawn.is_some() {
                            self.new_tab(ctx);
                        } else {
                            self.open_new_session_form();
                        }
                    }

                    if icon_button(ui, Icon::SplitVertical, false, 13.0)
                        .on_hover_text(t(lang, L::SplitRight))
                        .clicked()
                    {
                        self.split_pane(crate::panes::Split::Right, ctx);
                    }

                    if let Some(index) = select {
                        self.active = index;
                    }
                    if let Some(index) = close {
                        self.close_tab(index, ctx);
                    }
                    if let Some((from, to)) = drop_at {
                        self.reorder_tab(from, to);
                    }
                    match action {
                        Some(TabAction::Duplicate(index)) => self.duplicate_tab(index),
                        Some(TabAction::Rename(index)) => {
                            self.tab_rename = Some((index, self.tabs[index].title.clone()));
                            self.tab_error = None;
                        }
                        Some(TabAction::Move(index, step)) => self.move_tab(index, step),
                        Some(TabAction::Close(index)) => self.close_tab(index, ctx),
                        None => {}
                    }
                });
            });
    }

    /// Script status line + the CPU/MEM sparkline; the bottom panel must be added before `CentralPanel`.
    fn status_bar(&self, ctx: &egui::Context) {
        if self.status_line.is_empty() {
            return;
        }
        let chrome = self.palette.chrome();
        egui::TopBottomPanel::bottom("statusbar")
            .frame(egui::Frame::NONE.fill(chrome).inner_margin(PANEL_PAD))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(&self.status_line).color(self.palette.fg));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Right-to-left: the first block added lands on the far right.
                        let (cpu, mem, host) = match &self.remote_sysmon {
                            Some(remote) => (
                                remote.data.cpu(),
                                remote.data.mem(),
                                Some(remote.host.as_str()),
                            ),
                            None => (self.sysmon.cpu(), self.sysmon.mem(), None),
                        };
                        let labelled = |name: &str| match host {
                            Some(host) => format!("{host} {name}"),
                            None => name.to_owned(),
                        };
                        self.stat_block(ui, &labelled("MEM"), mem, self.palette.ansi[13]);
                        ui.add_space(10.0);
                        self.stat_block(ui, &labelled("CPU"), cpu, self.palette.ansi[14]);
                    });
                });
            });
    }

    /// Label + sparkline of one stat; newest sample on the right edge.
    fn stat_block(&self, ui: &mut egui::Ui, name: &str, values: &VecDeque<f32>, color: Color32) {
        let text = match values.back().copied() {
            Some(value) => format!("{name} {value:.0}%"),
            None => format!("{name} --"),
        };
        ui.label(egui::RichText::new(text).size(11.0).color(color));
        let (rect, _) = ui.allocate_exact_size(egui::vec2(SPARK_W, SPARK_H), egui::Sense::hover());
        // Keep the box a shade off the bar, so the label stays the strongest mark.
        let background = blend(self.palette.chrome(), self.palette.fg, 0.08);
        ui.painter().rect_filled(rect, 2.0, background);
        let count = values.len();
        if count == 0 {
            return;
        }
        let step = rect.width() / HISTORY as f32;
        for (index, value) in values.iter().enumerate() {
            let height = rect.height() * (value / 100.0).clamp(0.0, 1.0);
            let x = rect.right() - (count - index) as f32 * step;
            let bar = Rect::from_min_size(
                egui::pos2(x, rect.bottom() - height),
                egui::vec2(step.max(1.0), height),
            );
            ui.painter().rect_filled(bar, 0.0, color);
        }
    }

    /// Left sidebar (MobaXterm style): a vertical icon rail + the active pane.
    fn side_bar(&mut self, ctx: &egui::Context) {
        if !self.sidebar_open {
            return;
        }
        let lang = self.lang;
        let response = egui::SidePanel::left("sidebar")
            .resizable(true)
            .width_range(SIDEBAR_MIN..=SIDEBAR_MAX)
            .default_width(self.sidebar_width)
            .frame(
                egui::Frame::NONE
                    .fill(self.palette.chrome())
                    .inner_margin(egui::Margin::symmetric(6, PANEL_PAD as i8)),
            )
            .show(ctx, |ui| {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        self.rail_button(
                            ui,
                            SidebarMode::Sessions,
                            Icon::Sessions,
                            t(lang, L::SidebarModeSessions),
                        );
                        self.rail_button(
                            ui,
                            SidebarMode::Explorer,
                            Icon::Explorer,
                            t(lang, L::SidebarModeExplorer),
                        );
                        let remote_tip = if self.has_remote() {
                            t(lang, L::RemoteFilesTip)
                        } else {
                            t(lang, L::RemoteFilesDisabledTip)
                        };
                        self.rail_button(ui, SidebarMode::Remote, Icon::Remote, remote_tip);
                        self.rail_button(
                            ui,
                            SidebarMode::History,
                            Icon::History,
                            t(lang, L::SidebarModeHistory),
                        );
                        self.rail_button(
                            ui,
                            SidebarMode::Passwords,
                            Icon::Passwords,
                            t(lang, L::PasswordManager),
                        );
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        ui.set_min_width(140.0);
                        match self.sidebar_mode {
                            SidebarMode::Sessions => self.ui_sessions(ui),
                            SidebarMode::Explorer => self.ui_explorer(ui),
                            SidebarMode::Passwords => self.ui_passwords(ui),
                            SidebarMode::Remote => self.ui_remote(ui),
                            SidebarMode::History => self.ui_history(ui),
                        }
                    });
                });
            });
        // Persist a width the user dragged (skips the value read at startup).
        let width = response.response.rect.width();
        if (width - self.sidebar_width).abs() > 0.5 {
            self.sidebar_width = width;
            self.sidebar_dirty = true;
        }
        if self.sidebar_dirty && !ctx.input(|i| i.pointer.any_down()) {
            self.sidebar_dirty = false;
            let _ = self
                .profile
                .set_config_value("ui.sidebarWidth", serde_json::json!(width));
        }
    }

    /// One rail icon; the active pane is highlighted.
    fn rail_button(&mut self, ui: &mut egui::Ui, mode: SidebarMode, icon: Icon, tip: &str) {
        let active = self.sidebar_mode == mode;
        let response = icon_button(ui, icon, active, 18.0);
        if response.on_hover_text(tip).clicked() {
            self.sidebar_mode = mode;
        }
    }

    fn ui_sessions(&mut self, ui: &mut egui::Ui) {
        let mut connect = None;
        let mut edit = None;
        let mut remove = None;
        let lang = self.lang;

        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(t(lang, L::Sessions)).strong());
            if ui.small_button(t(lang, L::NewSession)).clicked() {
                self.open_new_session_form();
            }
        });
        if self.session_spawn.is_none() {
            ui.weak(t(lang, L::SessionsUnavailable));
        }
        ui.separator();

        egui::ScrollArea::vertical().show(ui, |ui| {
            for session in &self.sessions {
                let kind = SessionKind::from_id(&session.protocol);
                let tip = if session.target.is_empty() {
                    t(lang, L::LocalShellTag).replace("{}", &session.label)
                } else {
                    format!(
                        "{} — {}:{} [{}]",
                        session.label, session.target, session.port, session.protocol
                    )
                };
                ui.horizontal(|ui| {
                    let badge = if session.sftp { " +SFTP" } else { "" };
                    let icon = match kind {
                        SessionKind::Shell => Icon::Terminal,
                        SessionKind::Ssh => Icon::Passwords,
                        SessionKind::Telnet => Icon::Remote,
                    };
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), egui::Sense::hover());
                    let color = ui.visuals().text_color();
                    icon.paint(ui.painter(), rect, color, 14.0);
                    let label = format!("{}{badge}", session.label);
                    if ui.button(label).on_hover_text(tip).clicked() {
                        connect = Some(session.clone());
                    }
                    if icon_small_button(ui, Icon::Edit, 12.0)
                        .on_hover_text(t(lang, L::Edit))
                        .clicked()
                    {
                        edit = Some(session.clone());
                    }
                    if icon_small_button(ui, Icon::Trash, 12.0)
                        .on_hover_text(t(lang, L::Delete))
                        .clicked()
                    {
                        remove = Some(session.uuid.clone());
                    }
                });
            }
            if self.sessions.is_empty() {
                ui.weak(t(lang, L::SessionsEmpty));
            }
        });

        if let Some(session) = connect {
            self.open_session(&session);
        }
        if let Some(session) = edit {
            self.session_form = Some(SessionForm::from_stored(&session));
        }
        if let Some(uuid) = remove {
            self.sessions.retain(|s| s.uuid != uuid);
            let _ = self.profile.save_sessions(&self.sessions);
        }
    }

    fn ui_explorer(&mut self, ui: &mut egui::Ui) {
        let cwd = self.screen().events().cwd();
        if !cwd.is_empty() && cwd != self.explorer_path {
            self.explorer_path = cwd;
            self.refresh_explorer();
        } else if !self.explorer_loaded {
            // First draw: list the starting directory (HOME or the tab's cwd).
            self.refresh_explorer();
        }

        let mut navigate: Option<Option<String>> = None;
        let lang = self.lang;
        ui.horizontal(|ui| {
            if icon_small_button(ui, Icon::Up, 12.0)
                .on_hover_text(t(lang, L::ExplorerParentTip))
                .clicked()
            {
                navigate = Some(
                    std::path::Path::new(&self.explorer_path)
                        .parent()
                        .map(|p| p.to_string_lossy().into_owned()),
                );
            }
            ui.label(egui::RichText::new(short_path(&self.explorer_path)).strong())
                .on_hover_text(&self.explorer_path);
            if icon_small_button(ui, Icon::Refresh, 12.0).clicked() {
                self.refresh_explorer();
            }
            if icon_small_button(ui, Icon::Plus, 12.0)
                .on_hover_text(t(lang, L::NewFolder))
                .clicked()
            {
                self.new_folder_form = Some(NewFolderForm {
                    parent: self.explorer_path.clone(),
                    name: String::new(),
                    error: None,
                    focus: true,
                    local: true,
                    file: false,
                });
            }
            if icon_small_button(ui, Icon::File, 12.0)
                .on_hover_text(t(lang, L::NewFile))
                .clicked()
            {
                self.new_folder_form = Some(NewFolderForm {
                    parent: self.explorer_path.clone(),
                    name: String::new(),
                    error: None,
                    focus: true,
                    local: true,
                    file: true,
                });
            }
        });

        if let Some(err) = &self.explorer_error {
            ui.colored_label(Color32::LIGHT_RED, err);
        }

        // Row click navigates/inserts; context menu renames/deletes.
        let mut clicked = None;
        let mut menu_pick: Option<(String, bool, LocalAction)> = None;
        let mut menu_row = None;
        let menu_open = self.explorer_menu.clone();
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (name, is_dir) in &self.explorer_entries {
                let icon = if *is_dir { Icon::Explorer } else { Icon::File };
                let open = menu_open.as_deref() == Some(name.as_str());
                let response = icon_selectable(ui, icon, name, open, name);
                let mut picked = None;
                response.context_menu(|ui| {
                    if ui.button(t(lang, L::Rename)).clicked() {
                        picked = Some(LocalAction::Rename);
                        ui.close();
                    }
                    if ui.button(t(lang, L::Delete)).clicked() {
                        picked = Some(LocalAction::Delete);
                        ui.close();
                    }
                });
                match picked {
                    Some(picked) => {
                        menu_row = Some(name.clone());
                        menu_pick = Some((name.clone(), *is_dir, picked));
                    }
                    None if response.secondary_clicked() => menu_row = Some(name.clone()),
                    None if response.clicked() => clicked = Some((name.clone(), *is_dir)),
                    None => {}
                }
            }
        });

        if let Some(name) = menu_row {
            self.explorer_menu = Some(name);
        }
        if let Some((name, is_dir, picked)) = menu_pick {
            self.explorer_menu = None;
            let path = std::path::Path::new(&self.explorer_path)
                .join(&name)
                .to_string_lossy()
                .into_owned();
            match picked {
                LocalAction::Rename => {
                    self.rename_form = Some(RenameForm {
                        path,
                        name,
                        error: None,
                        focus: true,
                        local: true,
                    });
                }
                LocalAction::Delete => {
                    self.delete_form = Some(DeleteForm {
                        path,
                        dir: is_dir,
                        local: true,
                    });
                }
            }
        } else if let Some((name, is_dir)) = clicked {
            let path = std::path::Path::new(&self.explorer_path)
                .join(&name)
                .to_string_lossy()
                .into_owned();
            if is_dir {
                navigate = Some(Some(path));
            } else if ui.input(|i| i.modifiers.shift) {
                let _ = self.session().write(format!("'{path}'\n").as_bytes());
            }
        }

        if let Some(target) = navigate {
            if let Some(target) = target {
                // `cd` the shell too, so the Explorer and the grid stay in sync.
                let _ = self.session().write(format!("cd '{target}'\n").as_bytes());
                self.explorer_path = target;
            }
            self.refresh_explorer();
        }
    }

    /// Whether the active tab carries an SFTP pane (drives the sidebar `Remote` icon).
    fn has_remote(&self) -> bool {
        self.tabs
            .get(self.active)
            .is_some_and(|tab| tab.remote.is_some())
    }

    /// Opens the New Session dialog; shared by the sidebar, the toolbar and the menu.
    fn open_new_session_form(&mut self) {
        self.session_form = Some(SessionForm::new_ssh());
    }

    /// Open a saved session off the UI thread; a frozen `update` reads as "Not Responding".
    fn open_session(&mut self, session: &crate::session::store::StoredSession) {
        let Some(session_spawn) = self.session_spawn.clone() else {
            self.show_status(self.tr(L::SessionsUnavailable));
            return;
        };
        // A saved password (`oneKey`) is unsealed here: only the UI knows the master password.
        let mut session = session.clone();
        if !session.one_key.is_empty() {
            let master = self.master().to_owned();
            match self
                .profile
                .password_for(&session, &self.passwords, &master)
            {
                Some(password) if !password.is_empty() => session.password = password,
                _ => {
                    let name = session.one_key.clone();
                    self.show_status(&format!(
                        "{} \"{name}\" ({})",
                        t(self.lang, L::PasswordEntryMissing),
                        session.label
                    ));
                    return;
                }
            }
        }
        // A local Shell starts in the active tab's directory, same as Ctrl+Shift+T.
        let cwd = if session.protocol == SessionKind::Shell.id() {
            self.active_cwd()
        } else {
            None
        };
        let label = session.label.clone();
        let status = crate::lang::fill(self.lang, L::ConnectingTo, &[&label]);
        self.opening_origin = Some(session.clone());
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send((label, session_spawn(&session, cwd)));
        });
        self.session_opening = Some(receiver);
        self.show_status(&status);
    }

    /// Finish a worker-thread handshake; called every frame while one is in flight.
    fn poll_session(&mut self, ctx: &egui::Context) {
        let Some(receiver) = self.session_opening.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok((label, Ok(opened))) => {
                self.session_opening = None;
                let origin = self.opening_origin.take();
                self.tabs
                    .push(Tab::new(opened.session, opened.sftp, label, origin));
                self.active = self.tabs.len() - 1;
            }
            Ok((label, Err(error))) => {
                self.session_opening = None;
                self.opening_origin = None;
                self.show_status(&format!("{label}: {error}"));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.session_opening = None;
                self.opening_origin = None;
            }
            Err(mpsc::TryRecvError::Empty) => ctx.request_repaint(),
        }
    }

    /// Area the panes of the active tab occupy; filled by `terminal_body` each frame so
    /// split/select/swap use the same geometry the user sees.
    fn pane_area(&self) -> Rect {
        self.pane_area
    }

    /// Split the active pane, opening a second session of the same kind as the tab's first.
    ///
    /// Only local shell tabs can do this: an SSH/telnet tab has no credentials to replay.
    fn split_pane(&mut self, side: crate::panes::Split, ctx: &egui::Context) {
        let Some(spawn) = &self.spawn else {
            self.show_status(self.tr(L::SplitNeedsShell));
            return;
        };
        let area = self.pane_area();
        let tab = &mut self.tabs[self.active];
        let at = tab.active_pane;
        let Some(id) = tab.panes.split(at, side, area) else {
            self.show_status(self.tr(L::SplitTooSmall));
            return;
        };
        // The new shell starts where the split pane's shell is, so `ls` matches.
        let cwd = tab
            .view(at)
            .map(|view| view.screen.lock().unwrap().events().cwd())
            .filter(|cwd| !cwd.is_empty());
        match spawn(cwd) {
            Ok(session) => {
                tab.views.push(View::new(id, session));
                tab.active_pane = id;
            }
            Err(error) => {
                // No session: drop the pane again, or the tab would draw a blank grid.
                tab.panes.remove(id);
                self.show_status(&error);
            }
        }
        ctx.request_repaint();
    }

    /// Move the keyboard to the neighbouring pane (`Mux.SelectPane*`).
    fn select_pane(&mut self, side: crate::panes::Side) {
        let area = self.pane_area();
        let tab = &mut self.tabs[self.active];
        let at = tab.active_pane;
        if let Some(next) = tab.panes.neighbor(area, at, side) {
            tab.active_pane = next;
        }
    }

    /// Exchange the active pane with its neighbour, so the two viewers trade places.
    fn swap_pane(&mut self, side: crate::panes::Side) {
        let area = self.pane_area();
        let tab = &mut self.tabs[self.active];
        let at = tab.active_pane;
        let Some(other) = tab.panes.neighbor(area, at, side) else {
            return;
        };
        tab.panes.swap(at, other);
    }

    /// Close the active pane; the last pane closes the whole tab.
    fn close_pane(&mut self, ctx: &egui::Context) {
        let tab = &mut self.tabs[self.active];
        let at = tab.active_pane;
        if !tab.panes.remove(at) {
            self.close_tab(self.active, ctx);
            return;
        }
        tab.views.retain(|view| view.id != at);
        let fallback = tab.panes.panes()[0].id;
        tab.active_pane = fallback;
    }
    fn set_zoom(&mut self, ctx: &egui::Context, factor: f32) {
        self.zoom = clamp_zoom(factor);
        ctx.set_zoom_factor(self.zoom);
        // One decimal only, so the JSON stays readable (f32 -> f64 would print 1.399999976158142).
        let stored: f64 = format!("{:.1}", self.zoom).parse().unwrap_or(1.0);
        let _ = self
            .profile
            .set_config_value("text.zoomFactor", serde_json::json!(stored));
    }

    /// Put a message on the status line; an error lingers (see `ERROR_LINGER`).
    fn show_status(&mut self, message: &str) {
        let now = Instant::now();
        self.status_line = message.to_owned();
        self.status_at = now;
        self.notice_at = Some(now + ERROR_LINGER);
    }

    /// Add/edit dialog: protocol tabs + a bordered form, WindTerm-style.
    fn session_editor(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.session_form.take() else {
            return;
        };
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        let lang = self.lang;
        let title = if form.uuid.is_empty() {
            L::NewSessionTitle
        } else {
            L::EditSessionTitle
        };
        egui::Window::new(t(lang, title))
            .collapsible(false)
            .resizable(false)
            .default_width(440.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    for kind in SessionKind::all() {
                        if ui
                            .selectable_label(form.kind() == kind, kind.name())
                            .clicked()
                        {
                            form.set_kind(kind);
                        }
                    }
                });
                ui.separator();
                egui::Frame::group(ui.style())
                    .inner_margin(10.0)
                    .show(ui, |ui| {
                        ui.set_min_width(400.0);
                        let kind = form.kind();
                        if kind == SessionKind::Shell {
                            ui.label(t(lang, L::LocalShellNote));
                            ui.weak(t(lang, L::LocalShellCwdNote));
                        }
                        if kind != SessionKind::Shell {
                            form_row(ui, t(lang, L::Host), |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut form.host)
                                        .hint_text("hostname / IP")
                                        .desired_width(240.0),
                                );
                            });
                            form_row(ui, t(lang, L::Port), |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut form.port).desired_width(80.0),
                                );
                            });
                        }
                        if kind == SessionKind::Ssh {
                            form_row(ui, t(lang, L::User), |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut form.user)
                                        .hint_text("user")
                                        .desired_width(240.0),
                                );
                            });
                            form_row(ui, t(lang, L::UseSavedPassword), |ui| {
                                let names: Vec<String> = self
                                    .passwords
                                    .iter()
                                    .map(|entry| entry.name.clone())
                                    .collect();
                                let selected = if form.one_key.is_empty() {
                                    t(lang, L::NoSavedPassword).to_owned()
                                } else {
                                    form.one_key.clone()
                                };
                                egui::ComboBox::from_id_salt("session-saved-password")
                                    .selected_text(selected)
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut form.one_key,
                                            String::new(),
                                            t(lang, L::NoSavedPassword),
                                        );
                                        for name in names {
                                            ui.selectable_value(
                                                &mut form.one_key,
                                                name.clone(),
                                                name,
                                            );
                                        }
                                    });
                            });
                            if form.one_key.is_empty() {
                                form_row(ui, t(lang, L::Password), |ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut form.password)
                                            .password(true)
                                            .hint_text(t(lang, L::PasswordHint))
                                            .desired_width(240.0),
                                    );
                                });
                            } else {
                                form_row(ui, t(lang, L::Password), |ui| {
                                    ui.weak(t(lang, L::ManagerUnlocked));
                                });
                            }
                            form_row(ui, t(lang, L::KeyFile), |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut form.key)
                                        .hint_text(t(lang, L::KeyFileHint))
                                        .desired_width(240.0),
                                );
                            });
                            form_row(ui, t(lang, L::KeyPassphrase), |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut form.key_passphrase)
                                        .password(true)
                                        .hint_text(t(lang, L::KeyPassphraseHint))
                                        .desired_width(240.0),
                                );
                            });
                            form_row(ui, t(lang, L::ProxyCommand), |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut form.proxy_command)
                                        .hint_text(t(lang, L::ProxyCommandHint))
                                        .desired_width(240.0),
                                );
                            });
                            form_row(ui, t(lang, L::AgentForward), |ui| {
                                ui.checkbox(&mut form.agent_forward, t(lang, L::AgentForwardNote));
                            });
                        }
                        form_row(ui, t(lang, L::Label), |ui| {
                            let hint = if form.host.trim().is_empty() {
                                t(lang, L::SessionNameHint).to_owned()
                            } else {
                                form.host.clone()
                            };
                            ui.add(
                                egui::TextEdit::singleline(&mut form.label)
                                    .hint_text(hint)
                                    .desired_width(240.0),
                            );
                        });
                        if kind == SessionKind::Ssh {
                            ui.separator();
                            ui.checkbox(&mut form.sftp, t(lang, L::SftpBrowse));
                            ui.weak(t(lang, L::SftpBrowseNote));
                        }
                    });
                if let Some(error) = &form.error {
                    ui.colored_label(Color32::LIGHT_RED, error);
                }
                // Password not sealed (no master password yet).
                if let Some(pending) = &self.pending_password
                    && pending.uuid == form.uuid
                {
                    ui.weak(t(lang, L::PasswordSessionOnly));
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        save = ui.button(t(lang, L::Save)).clicked();
                        cancel = ui.button(t(lang, L::Cancel)).clicked();
                    });
                });
                cancel |= ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
            });

        if save {
            if let Err(error) = self.store_session(&mut form) {
                form.error = Some(error);
                self.session_form = Some(form);
            } else {
                self.reload_sessions();
                if self
                    .pending_password
                    .as_ref()
                    .is_some_and(|p| p.uuid == form.uuid)
                {
                    self.show_status(
                        "password sesi ini hanya untuk sesi sekarang; set master password \
                         (neoterm --profile --master-password P) agar disimpan terenkripsi",
                    );
                }
            }
            return;
        }
        if !open || cancel {
            return;
        }
        self.session_form = Some(form);
    }

    /// Validate + persist one form (`Ok` even when the password is not sealed).
    fn store_session(&mut self, form: &mut SessionForm) -> Result<(), String> {
        let kind = form.kind();
        if kind != SessionKind::Shell && form.host.trim().is_empty() {
            return Err(self.tr(L::HostRequired).to_owned());
        }
        // Bad key path or a `.pub` file: fail here, with a readable message.
        if kind == SessionKind::Ssh && !form.key.trim().is_empty() {
            let passphrase =
                (!form.key_passphrase.is_empty()).then_some(form.key_passphrase.as_str());
            crate::ssh::validate_identity(form.key.trim(), passphrase)?;
        }
        if form.uuid.is_empty() {
            form.uuid = crate::session::store::uuid();
        }
        let label = if form.label.trim().is_empty() {
            if form.host.trim().is_empty() {
                kind.name().to_owned()
            } else {
                form.host.trim().to_owned()
            }
        } else {
            form.label.trim().to_owned()
        };
        let mut session = crate::session::store::StoredSession {
            uuid: form.uuid.clone(),
            label,
            protocol: kind.id().to_owned(),
            system: "linux".to_owned(),
            target: form.host.trim().to_owned(),
            port: if kind == SessionKind::Shell {
                0
            } else {
                form.port
                    .trim()
                    .parse()
                    .unwrap_or_else(|_| kind.default_port())
            },
            user: form.user.trim().to_owned(),
            term: "xterm-256color".to_owned(),
            key: form.key.trim().to_owned(),
            key_passphrase: String::new(),
            proxy_command: if kind == SessionKind::Ssh {
                form.proxy_command.trim().to_owned()
            } else {
                String::new()
            },
            agent_forward: form.agent_forward && kind == SessionKind::Ssh,
            sftp: form.sftp && kind == SessionKind::Ssh,
            password: String::new(),
            // Only SSH carries credentials; the name points at `terminal/onekeys.config`.
            one_key: if kind == SessionKind::Ssh {
                form.one_key.trim().to_owned()
            } else {
                String::new()
            },
            ..Default::default()
        };
        // A saved password replaces the manual field; a manual one is sealed right away.
        if session.one_key.is_empty() && !form.password.is_empty() {
            let path = session.secret_path();
            match self.seal(&path, &form.password) {
                Ok(stored) => session.password = stored,
                Err(_) => {
                    // No master password yet: keep it for this run, never write it to JSON.
                    let mut pending = session.clone();
                    pending.password = form.password.clone();
                    self.pending_password = Some(pending);
                }
            }
        }

        // An encrypted key: seal the passphrase like a password, never into JSON.
        if kind == SessionKind::Ssh && !form.key_passphrase.is_empty() {
            let path = format!("terminal/session.{}.keypassphrase", session.uuid);
            if let Ok(stored) = self.seal(&path, &form.key_passphrase) {
                session.key_passphrase = stored;
            }
        }

        match self.sessions.iter_mut().find(|s| s.uuid == session.uuid) {
            Some(existing) => {
                // Blank password on Edit keeps the stored secret.
                if session.password.is_empty() {
                    if existing.password.starts_with("{cipher}") {
                        session.password = existing.password.clone();
                    } else if let Some(pending) = &self.pending_password
                        && pending.uuid == session.uuid
                    {
                        session.password = pending.password.clone();
                    }
                }
                if session.key_passphrase.is_empty()
                    && existing.key_passphrase.starts_with("{cipher}")
                {
                    session.key_passphrase = existing.key_passphrase.clone();
                }
                *existing = session;
            }
            None => self.sessions.push(session),
        }
        self.profile
            .save_sessions(&self.sessions)
            .map_err(|error| error.to_string())
    }

    /// Password manager pane inside the sidebar (same actions as the dialog, minus the form).
    fn ui_passwords(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        if !self.passwords_loaded {
            self.passwords_loaded = true;
            self.reload_passwords();
        }
        let locked = self.master().is_empty();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(t(lang, L::SavedPasswords)).strong());
            if icon_button_enabled(ui, Icon::Plus, !locked, 13.0).clicked() {
                self.passwords_open = true;
            }
        });
        if locked {
            ui.weak(t(lang, L::ManagerNeedsMaster));
        }
        ui.separator();
        if self.passwords.is_empty() {
            ui.weak(t(lang, L::PasswordsEmpty));
        }
        let mut remove = None;
        // Cloned so the loop can set `password_form` (borrowing `self.passwords` would not allow it).
        let entries = self.passwords.clone();
        for entry in &entries {
            ui.horizontal(|ui| {
                let name = if entry.user.is_empty() {
                    entry.name.clone()
                } else {
                    format!("{} ({})", entry.name, entry.user)
                };
                if ui
                    .add_enabled(!locked, egui::Button::new(name))
                    .on_hover_text(t(lang, L::EditPassword))
                    .clicked()
                {
                    self.password_form = Some(PasswordForm {
                        name: entry.name.clone(),
                        user: entry.user.clone(),
                        password: entry.password.clone(),
                        error: None,
                    });
                    self.passwords_open = true;
                }
                if icon_small_button_enabled(ui, Icon::Trash, !locked, 12.0)
                    .on_hover_text(t(lang, L::DeletePassword))
                    .clicked()
                {
                    remove = Some(entry.name.clone());
                }
            });
        }
        if let Some(name) = remove {
            self.passwords.retain(|entry| entry.name != name);
            if let Err(error) = self.save_passwords() {
                self.show_status(&error);
            }
        }
    }

    /// Queue one transfer in the active tab; `None` when the tab has no SFTP client.
    fn enqueue(
        &mut self,
        name: String,
        op: crate::sftp::Op,
        local: std::path::PathBuf,
        remote: String,
        dir: bool,
    ) {
        let Some(queue) = self.tabs[self.active].queue.clone() else {
            return;
        };
        let kind = match (op, dir) {
            (crate::sftp::Op::Upload, false) => crate::sftp::JobKind::Upload(local.clone()),
            (crate::sftp::Op::Upload, true) => crate::sftp::JobKind::UploadTree(local.clone()),
            (crate::sftp::Op::Download, false) => crate::sftp::JobKind::Download(local.clone()),
            (crate::sftp::Op::Download, true) => crate::sftp::JobKind::DownloadTree(local.clone()),
        };
        queue.push(crate::sftp::Job {
            name,
            op,
            local,
            remote,
            kind,
            state: Arc::new(crate::sftp::JobState::default()),
            started: false,
            outcome: None,
        });
    }

    /// Transfer list inside the Remote pane: progress, pause/resume, cancel, clear.
    fn ui_transfers(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let Some(queue) = self.tabs[self.active].queue.clone() else {
            return;
        };
        let jobs = queue.snapshot();
        let running = queue.active();
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(format!("{} ({running})", t(lang, L::Transfers))).strong(),
            );
            if icon_small_button(ui, Icon::Trash, 12.0)
                .on_hover_text(t(lang, L::ClearFinished))
                .clicked()
            {
                queue.clear_finished();
            }
            if running > 0
                && ui
                    .small_button(t(lang, L::CancelTransfer))
                    .on_hover_text(t(lang, L::CancelTransferTip))
                    .clicked()
            {
                queue.cancel_all();
            }
        });
        if jobs.is_empty() {
            return;
        }
        egui::ScrollArea::vertical()
            .max_height(140.0)
            .show(ui, |ui| {
                for job in &jobs {
                    let state = &job.state;
                    let done = state.bytes();
                    let total = state.total();
                    let (text, color) = match job.phase() {
                        crate::sftp::JobPhase::Queued => (t(lang, L::PhaseQueued), Color32::GRAY),
                        crate::sftp::JobPhase::Running => {
                            (t(lang, L::PhaseRunning), Color32::LIGHT_BLUE)
                        }
                        crate::sftp::JobPhase::Paused => (t(lang, L::PhasePaused), Color32::YELLOW),
                        crate::sftp::JobPhase::Done => {
                            (t(lang, L::PhaseDone), Color32::LIGHT_GREEN)
                        }
                        crate::sftp::JobPhase::Cancelled => {
                            (t(lang, L::PhaseCancelled), Color32::GRAY)
                        }
                        crate::sftp::JobPhase::Failed => {
                            (t(lang, L::PhaseFailed), Color32::LIGHT_RED)
                        }
                    };
                    let arrow = if job.op == crate::sftp::Op::Upload {
                        "↑"
                    } else {
                        "↓"
                    };
                    let label = if total > 0 {
                        format!(
                            "{arrow} {} — {} / {} — {text}",
                            job.name,
                            human_size(done),
                            human_size(total)
                        )
                    } else {
                        format!("{arrow} {} — {} — {text}", job.name, human_size(done))
                    };
                    ui.horizontal(|ui| {
                        if total > 0 && !matches!(job.phase(), crate::sftp::JobPhase::Done) {
                            let fraction = done as f32 / total as f32;
                            ui.add(
                                egui::ProgressBar::new(fraction)
                                    .desired_width(120.0)
                                    .text(short_path(&job.remote)),
                            );
                        }
                        ui.colored_label(color, label);
                        if state.cancelled() {
                            return;
                        }
                        let paused = state.paused();
                        let tip = if paused {
                            t(lang, L::ResumeTransfer)
                        } else {
                            t(lang, L::PauseTransfer)
                        };
                        if icon_small_button(
                            ui,
                            if paused { Icon::Play } else { Icon::Pause },
                            12.0,
                        )
                        .on_hover_text(tip)
                        .clicked()
                        {
                            state.set_paused(!paused);
                        }
                        if icon_small_button(ui, Icon::Trash, 12.0).clicked() {
                            state.cancel();
                        }
                    });
                }
            });
    }

    fn refresh_remote(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        tab.remote_loaded = true;
        let Some(client) = tab.remote.clone() else {
            return;
        };
        match client.list(&tab.remote_path) {
            Ok(entries) => {
                tab.remote_entries = entries;
                tab.remote_error = None;
            }
            Err(error) => tab.remote_error = Some(error.to_string()),
        }
    }

    /// Remote pane: parent button, listing, context menu, and download on click.
    fn ui_remote(&mut self, ui: &mut egui::Ui) {
        if !self.has_remote() {
            ui.weak(self.tr(L::RemotePaneMissing));
            ui.weak(self.tr(L::RemotePaneHowTo));
            return;
        }
        if !self.tabs[self.active].remote_loaded {
            self.refresh_remote();
        }

        let lang = self.lang;
        let mut navigate: Option<String> = None;
        ui.horizontal(|ui| {
            if icon_small_button(ui, Icon::Up, 12.0)
                .on_hover_text(self.tr(L::ExplorerParentTip))
                .clicked()
            {
                let path = self.tabs[self.active].remote_path.clone();
                navigate = crate::sftp::parent_of(&path);
            }
            let path = self.tabs[self.active].remote_path.clone();
            // Truncated + pinned to its own side: a deep path must not push the buttons away.
            egui::Sides::new().show(
                ui,
                |ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(short_path(&path)).strong())
                            .truncate(),
                    )
                    .on_hover_text(&path);
                },
                |ui| {
                    if icon_small_button(ui, Icon::Refresh, 12.0)
                        .on_hover_text(t(lang, L::Refresh))
                        .clicked()
                    {
                        self.refresh_remote();
                    }
                    if icon_small_button(ui, Icon::Plus, 12.0)
                        .on_hover_text(t(lang, L::NewFolder))
                        .clicked()
                    {
                        let parent = self.tabs[self.active].remote_path.clone();
                        self.new_folder_form = Some(NewFolderForm {
                            parent,
                            name: String::new(),
                            error: None,
                            focus: true,
                            local: false,
                            file: false,
                        });
                    }
                    if icon_label_button(ui, Icon::Up, t(lang, L::Upload))
                        .on_hover_text(t(lang, L::UploadTip))
                        .clicked()
                    {
                        self.open_upload_form();
                    }
                },
            );
        });
        if let Some(error) = &self.tabs[self.active].remote_error {
            ui.colored_label(Color32::LIGHT_RED, error);
        }

        let mut action = None;
        // A context-menu pick (or a plain click) on one row: `(entry, action)`.
        let mut menu_row = None;
        let entries = self.tabs[self.active].remote_entries.clone();
        let root = self.tabs[self.active].remote_path.clone();
        let menu_open = self.remote_menu.clone();
        // No height cap: the listing fills the pane, and long names truncate instead of wrapping.
        egui::ScrollArea::vertical().show(ui, |ui| {
            for entry in &entries {
                let (name, is_dir, size) = (&entry.name, entry.dir, entry.size);
                let icon = if is_dir { Icon::Explorer } else { Icon::File };
                let text = if is_dir {
                    name.clone()
                } else {
                    format!(
                        "{name}  {}  {}",
                        human_size(size),
                        crate::sftp::mode_string(entry.mode)
                    )
                };
                let open = menu_open.as_deref() == Some(name.as_str());
                let response = icon_selectable(ui, icon, &text, open, name);
                let mut picked = None;
                // Right-click menu: the CRUD the remote pane needs (download included).
                response.context_menu(|ui| {
                    if ui.button(t(lang, L::Download)).clicked() {
                        picked = Some(RemoteAction::Download);
                        ui.close();
                    }
                    if ui.button(t(lang, L::Permissions)).clicked() {
                        picked = Some(RemoteAction::Chmod);
                        ui.close();
                    }
                    if ui.button(t(lang, L::Rename)).clicked() {
                        picked = Some(RemoteAction::Rename);
                        ui.close();
                    }
                    if ui.button(t(lang, L::Delete)).clicked() {
                        picked = Some(RemoteAction::Delete);
                        ui.close();
                    }
                });
                if picked.is_none() && response.secondary_clicked() {
                    menu_row = Some(name.clone());
                }
                if picked.is_none() && response.clicked() {
                    picked = Some(RemoteAction::Open);
                }
                if let Some(picked) = picked {
                    action = Some((entry.clone(), picked));
                }
            }
            if entries.is_empty() {
                ui.weak(t(lang, L::RemoteListingEmpty));
            }
        });

        if let Some(name) = menu_row {
            self.remote_menu = Some(name);
        }
        if let Some((entry, picked)) = action {
            self.remote_menu = None;
            let path = crate::sftp::join(&root, &entry.name);
            match picked {
                RemoteAction::Open if entry.dir => navigate = Some(path),
                RemoteAction::Open => self.open_download_form(&path),
                RemoteAction::Download => {
                    // The whole folder goes recursively into the default download dir.
                    self.download_entry(&path, &entry)
                }
                RemoteAction::Chmod => {
                    self.chmod_form = Some(ChmodForm {
                        path,
                        mode: crate::sftp::mode_string(entry.mode),
                        error: None,
                    });
                }
                RemoteAction::Rename => {
                    self.rename_form = Some(RenameForm {
                        path,
                        name: entry.name,
                        error: None,
                        focus: true,
                        local: false,
                    });
                }
                RemoteAction::Delete => {
                    self.delete_form = Some(DeleteForm {
                        path,
                        dir: entry.dir,
                        local: false,
                    });
                }
            }
        }
        if let Some(target) = navigate {
            self.tabs[self.active].remote_path = target;
            self.refresh_remote();
        }
        ui.separator();
        self.ui_transfers(ui);
    }

    /// Queue a download of one entry; a folder is fetched recursively into `~/Downloads/neoterm`.
    fn download_entry(&mut self, remote: &str, entry: &crate::sftp::Entry) {
        let Some(folder) = Self::default_download_dir() else {
            self.show_status(self.tr(L::DownloadFailedNoHome));
            return;
        };
        let local = folder.join(&entry.name);
        let name = entry.name.clone();
        self.enqueue(
            name,
            crate::sftp::Op::Download,
            local,
            remote.to_owned(),
            entry.dir,
        );
        let shown = short_path(&folder.to_string_lossy());
        let message = crate::lang::fill(self.lang, L::QueuedDownload, &[remote, &shown]);
        self.show_status(&message);
    }

    /// Open the download dialog for one remote file, prefilled with its name.
    fn open_download_form(&mut self, remote: &str) {
        self.download_form = Some(DownloadForm {
            remote: remote.to_owned(),
            local: String::new(),
            error: None,
        });
    }

    /// Native file/folder dialog on a worker thread: `rfd` blocks its calling thread.
    fn open_picker(&mut self, ctx: &egui::Context, kind: PickerKind, start: &str) {
        if self.picker.is_some() {
            return;
        }
        let (sender, receiver) = std::sync::mpsc::channel();
        let start = start.to_owned();
        std::thread::spawn(move || {
            let dialog = rfd::FileDialog::new();
            let dialog = if start.is_empty() {
                dialog
            } else {
                dialog.set_directory(&start)
            };
            let path = match kind {
                PickerKind::UploadFile => dialog.pick_file(),
                PickerKind::DownloadFolder => dialog.pick_folder(),
            };
            let _ = sender.send(PickerResult { kind, path });
        });
        self.picker = Some(receiver);
        ctx.request_repaint();
    }

    /// Poll the worker dialog; called every frame while one is open.
    fn poll_picker(&mut self, ctx: &egui::Context) {
        let Some(receiver) = self.picker.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(PickerResult { kind, path }) => {
                self.picker = None;
                if let Some(picked) = path {
                    let text = picked.to_string_lossy().into_owned();
                    let upload_file = kind == PickerKind::UploadFile;
                    if let Some(form) = self.upload_form.as_mut()
                        && upload_file
                    {
                        form.local = text.clone();
                        form.error = None;
                    }
                    if let Some(form) = self.download_form.as_mut()
                        && !upload_file
                    {
                        // The dialog expects a local file: the folder dialog picks the folder.
                        let name = form
                            .remote
                            .rsplit('/')
                            .next()
                            .unwrap_or("download")
                            .to_owned();
                        form.local = crate::sftp::join(&text, &name);
                        form.error = None;
                    }
                    if let Some(parent) = picked.parent() {
                        self.last_local_dir = parent.to_string_lossy().into_owned();
                    }
                }
                ctx.request_repaint();
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.picker = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint(),
        }
    }

    /// Open the upload dialog, prefilled with the folder the pane is showing.
    fn open_upload_form(&mut self) {
        let remote = self.tabs[self.active].remote_path.clone();
        self.upload_form = Some(UploadForm {
            local: String::new(),
            remote,
            error: None,
        });
    }

    /// Upload `local` into the tab's `remote_folder` (SFTP `put`); a folder goes recursively.
    fn upload_file(&mut self, local: &std::path::Path) {
        let folder = self.tabs[self.active].remote_folder.clone();
        let remote = crate::sftp::upload_target(&folder, local);
        let name = remote.rsplit('/').next().unwrap_or("upload").to_owned();
        let dir = local.is_dir();
        self.enqueue(
            name.clone(),
            crate::sftp::Op::Upload,
            local.to_path_buf(),
            remote,
            dir,
        );
        let shown = short_path(&folder);
        let message = crate::lang::fill(self.lang, L::QueuedUpload, &[&name, &shown]);
        self.show_status(&message);
    }

    /// Upload dialog: type a local path or paste one, then write it into the remote folder.
    fn upload_dialog(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let Some(mut form) = self.upload_form.clone() else {
            return;
        };
        let mut submit = false;
        egui::Window::new(t(lang, L::UploadFile))
            .collapsible(false)
            .resizable(false)
            .default_width(520.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(t(lang, L::UploadTo).replace("{}", &short_path(&form.remote)))
                        .on_hover_text(&form.remote);
                    ui.add(
                        egui::TextEdit::singleline(&mut form.remote)
                            .hint_text(t(lang, L::UploadRemoteFolder))
                            .desired_width(240.0),
                    )
                    .on_hover_text(t(lang, L::UploadPathTip));
                });
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut form.local)
                            .hint_text(t(lang, L::LocalPathHint))
                            .desired_width(360.0),
                    );
                    // Native GTK dialog; the plain text field stays for scripts/Paste.
                    if ui.small_button(t(lang, L::ChooseFile)).clicked() {
                        let start = self.last_local_dir.clone();
                        self.open_picker(ctx, PickerKind::UploadFile, &start);
                    }
                    if ui.small_button(t(lang, L::Paste)).clicked() {
                        form.local = clipboard_read(false).trim().to_owned();
                    }
                });
                ui.small(t(lang, L::UploadTip));
                if let Some(error) = &form.error {
                    ui.colored_label(Color32::LIGHT_RED, error);
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(t(lang, L::Save)).clicked() {
                            submit = true;
                        }
                        if ui.button(t(lang, L::Cancel)).clicked() {
                            form.error = None;
                            form.local.clear();
                            self.upload_form = None;
                        }
                    });
                });
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                    submit = true;
                }
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                    self.upload_form = None;
                    return;
                }
                if submit {
                    let local = form.local.trim().to_owned();
                    let path = crate::ssh::expand_home_path(&local);
                    if local.is_empty() {
                        form.error = Some(t(lang, L::LocalPathEmpty).to_owned());
                    } else if !path.is_file() {
                        form.error = Some(t(lang, L::LocalPathMissing).replace("{}", &local));
                    } else if !form.remote.trim().starts_with('/') && form.remote.trim() != "." {
                        form.error = Some(t(lang, L::UploadPathAbsolute).to_owned());
                    } else {
                        self.tabs[self.active].remote_folder = form.remote.trim().to_owned();
                        self.upload_form = None;
                        self.upload_file(&path);
                        return;
                    }
                }
                // Write the typing back; `is_some` keeps Cancel from reopening the dialog.
                if self.upload_form.is_some() {
                    self.upload_form = Some(form);
                }
            });
    }

    /// Where a download goes when the dialog's folder field is left empty.
    fn default_download_dir() -> Option<std::path::PathBuf> {
        std::env::var("HOME")
            .ok()
            .map(|home| std::path::PathBuf::from(home).join("Downloads/neoterm"))
    }

    /// Download `remote` to a local path (SFTP `get`); rows land in the Transfers list.
    fn download_file(&mut self, remote: &str, local: &std::path::Path) {
        let name = remote.rsplit('/').next().unwrap_or("download").to_owned();
        self.enqueue(
            name.clone(),
            crate::sftp::Op::Download,
            local.to_path_buf(),
            remote.to_owned(),
            false,
        );
        let shown = short_path(&local.to_string_lossy());
        let message = crate::lang::fill(self.lang, L::QueuedDownload, &[remote, &shown]);
        self.show_status(&message);
    }

    /// Download dialog: pick a local folder (or an exact file name), then `get`.
    fn download_dialog(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let Some(mut form) = self.download_form.clone() else {
            return;
        };
        let name = form
            .remote
            .rsplit('/')
            .next()
            .unwrap_or("download")
            .to_owned();
        let mut submit = false;
        egui::Window::new(t(lang, L::Download))
            .collapsible(false)
            .resizable(false)
            .default_width(540.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(t(lang, L::DownloadTo).replace("{}", &short_path(&form.remote)))
                    .on_hover_text(&form.remote);
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut form.local)
                            .hint_text(t(lang, L::LocalFolderHint))
                            .desired_width(320.0),
                    );
                    // Native GTK folder dialog; the text field stays usable without a pointer.
                    if ui.small_button(t(lang, L::ChooseFolder)).clicked() {
                        let start = if form.local.trim().is_empty() {
                            self.last_local_dir.clone()
                        } else {
                            form.local.trim().to_owned()
                        };
                        self.open_picker(ctx, PickerKind::DownloadFolder, &start);
                    }
                    if ui.small_button(t(lang, L::Paste)).clicked() {
                        form.local = clipboard_read(false).trim().to_owned();
                    }
                });
                ui.small(t(lang, L::DownloadTip));
                if let Some(error) = &form.error {
                    ui.colored_label(Color32::LIGHT_RED, error);
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(t(lang, L::Download)).clicked() {
                            submit = true;
                        }
                        if ui.button(t(lang, L::Cancel)).clicked() {
                            self.download_form = None;
                        }
                    });
                });
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                    submit = true;
                }
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                    self.download_form = None;
                    return;
                }
                if submit {
                    let picked = if form.local.trim().is_empty() {
                        Self::default_download_dir()
                    } else {
                        Some(crate::ssh::expand_home_path(form.local.trim()))
                    };
                    let Some(picked) = picked else {
                        form.error = Some(t(lang, L::DownloadFailedNoHome).to_owned());
                        self.download_form = Some(form);
                        return;
                    };
                    // A folder gets the remote name appended; a path with a name is used as is.
                    let target = if picked.is_dir() {
                        picked.join(&name)
                    } else {
                        picked
                    };
                    self.download_form = None;
                    self.download_file(&form.remote, &target);
                    return;
                }
                // Same clone write-back as the upload dialog: keep the typing, never reopen on Cancel.
                if self.download_form.is_some() {
                    self.download_form = Some(form);
                }
            });
    }

    /// Rename dialog: one new name inside the same remote folder.
    fn rename_dialog(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let Some(mut form) = self.rename_form.clone() else {
            return;
        };
        let parent = if form.local {
            local_parent(&form.path)
        } else {
            crate::sftp::parent_of(&form.path).unwrap_or_else(|| ".".to_owned())
        };
        let mut submit = false;
        egui::Window::new(t(lang, L::Rename))
            .collapsible(false)
            .resizable(false)
            .default_width(360.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut form.name).hint_text(t(lang, L::RenameTo)),
                );
                // Grab the keyboard once (the row click left focus on the list, not the field).
                if form.focus {
                    field.request_focus();
                    form.focus = false;
                }
                if let Some(error) = &form.error {
                    ui.colored_label(Color32::LIGHT_RED, error);
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(t(lang, L::Save)).clicked() {
                            submit = true;
                        }
                        if ui.button(t(lang, L::Cancel)).clicked() {
                            self.rename_form = None;
                        }
                    });
                });
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                    submit = true;
                }
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                    self.rename_form = None;
                    return;
                }
                if submit {
                    let name = form.name.trim().to_owned();
                    if name.is_empty() || name.contains('/') {
                        form.error = Some(t(lang, L::RemoteNameInvalid).to_owned());
                    } else {
                        let to = if form.local {
                            std::path::Path::new(&parent)
                                .join(&name)
                                .to_string_lossy()
                                .into_owned()
                        } else {
                            crate::sftp::join(&parent, &name)
                        };
                        let result: Result<(), Box<dyn std::error::Error>> = if form.local {
                            std::fs::rename(&form.path, &to).map_err(Into::into)
                        } else {
                            match self.tabs[self.active].remote.as_ref() {
                                Some(client) => client.rename(&form.path, &to),
                                None => return,
                            }
                        };
                        let message = match result {
                            Ok(()) => {
                                let from = short_path(&form.path);
                                crate::lang::fill(self.lang, L::Renamed, &[&from, &name])
                            }
                            Err(error) => {
                                crate::lang::fill(self.lang, L::RenameFailed, &[&error.to_string()])
                            }
                        };
                        self.show_status(&message);
                        self.rename_form = None;
                        if form.local {
                            self.refresh_explorer();
                        } else {
                            self.refresh_remote();
                        }
                        return;
                    }
                }
                // Write the typing back; `is_some` keeps Cancel from reopening the dialog.
                if self.rename_form.is_some() {
                    self.rename_form = Some(form);
                }
            });
    }

    /// Delete dialog: confirm, then `remove` on the remote path.
    fn delete_dialog(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let Some(form) = self.delete_form.clone() else {
            return;
        };
        let mut submit = false;
        egui::Window::new(t(lang, L::DeleteRemoteFile))
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.colored_label(
                    Color32::LIGHT_RED,
                    format!(
                        "{}: {}",
                        short_path(&form.path),
                        t(lang, L::ConfirmDeleteRemote)
                    ),
                );
                ui.horizontal(|ui| {
                    if ui.button(t(lang, L::Delete)).clicked() {
                        submit = true;
                    }
                    if ui.button(t(lang, L::Cancel)).clicked() {
                        self.delete_form = None;
                    }
                });
            });
        if submit {
            let path = form.path.clone();
            let dir = form.dir;
            let result: Result<(), Box<dyn std::error::Error>> = if form.local {
                if dir {
                    std::fs::remove_dir(&path).map_err(Into::into)
                } else {
                    std::fs::remove_file(&path).map_err(Into::into)
                }
            } else {
                match self.tabs[self.active].remote.as_ref() {
                    // Non-empty folders are refused (`rmdir` semantics).
                    Some(client) if dir => client.remove_dir(&path),
                    Some(client) => client.remove(&path),
                    None => return,
                }
            };
            let shown = short_path(&form.path);
            let message = match result {
                Ok(()) => crate::lang::fill(self.lang, L::Deleted, &[&shown]),
                Err(error) => crate::lang::fill(self.lang, L::DeleteFailed, &[&error.to_string()]),
            };
            self.show_status(&message);
            self.delete_form = None;
            if form.local {
                self.refresh_explorer();
            } else {
                self.refresh_remote();
            }
        }
    }

    /// `Mux.RenamePane`: one line for the active pane's header.
    fn pane_rename_dialog(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let Some(mut name) = self.pane_rename.clone() else {
            return;
        };
        let mut submit = false;
        let mut error = self.pane_error.clone();
        egui::Window::new(t(lang, L::RenamePane))
            .collapsible(false)
            .resizable(false)
            .default_width(320.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                let field = ui.add(egui::TextEdit::singleline(&mut name).desired_width(240.0));
                // The only other widgets are buttons, so always grabbing focus is fine.
                field.request_focus();
                if let Some(error) = &error {
                    ui.colored_label(Color32::LIGHT_RED, error);
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(t(lang, L::Save)).clicked() {
                            submit = true;
                        }
                        if ui.button(t(lang, L::Cancel)).clicked() {
                            self.pane_rename = None;
                        }
                    });
                });
                let escape = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
                if escape {
                    self.pane_rename = None;
                } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                    submit = true;
                }
            });
        if !submit {
            if self.pane_rename.is_some() {
                self.pane_rename = Some(name);
                self.pane_error = error;
            }
            return;
        }
        let trimmed = name.trim();
        if trimmed.is_empty() {
            error = Some(t(lang, L::NameInvalid).to_owned());
            self.pane_rename = Some(name);
            self.pane_error = error;
            return;
        }
        let tab = &mut self.tabs[self.active];
        let id = tab.active_pane;
        tab.panes.set_title(id, trimmed.to_owned());
        self.pane_rename = None;
        self.pane_error = None;
    }

    /// Rename a tab from its context menu; the new name sticks (OSC title is ignored).
    fn tab_rename_dialog(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let Some((index, mut name)) = self.tab_rename.clone() else {
            return;
        };
        let mut submit = false;
        let error = self.tab_error.clone();
        egui::Window::new(t(lang, L::RenameTab))
            .collapsible(false)
            .resizable(false)
            .default_width(320.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                let field = ui.add(egui::TextEdit::singleline(&mut name).desired_width(240.0));
                field.request_focus();
                if let Some(error) = &error {
                    ui.colored_label(Color32::LIGHT_RED, error);
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(t(lang, L::Save)).clicked() {
                            submit = true;
                        }
                        if ui.button(t(lang, L::Cancel)).clicked() {
                            self.tab_rename = None;
                        }
                    });
                });
                let escape = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
                if escape {
                    self.tab_rename = None;
                } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                    submit = true;
                }
            });
        if !submit {
            if self.tab_rename.is_some() {
                self.tab_rename = Some((index, name));
                self.tab_error = error;
            }
            return;
        }
        let trimmed = name.trim();
        if trimmed.is_empty() {
            self.tab_rename = Some((index, name));
            self.tab_error = Some(t(lang, L::NameInvalid).to_owned());
            return;
        }
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.title = trimmed.to_owned();
            tab.title_locked = true;
        }
        self.tab_rename = None;
        self.tab_error = None;
    }

    /// New-folder / new-file dialog: one name inside the folder the pane shows.
    fn new_folder_dialog(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let Some(mut form) = self.new_folder_form.clone() else {
            return;
        };
        let title = if form.file { L::NewFile } else { L::NewFolder };
        let hint = if form.file {
            L::NewFileHint
        } else {
            L::NewFolderHint
        };
        let mut submit = false;
        egui::Window::new(t(lang, title))
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(t(lang, L::UploadTo).replace("{}", &short_path(&form.parent)))
                    .on_hover_text(&form.parent);
                let field = ui.add(
                    egui::TextEdit::singleline(&mut form.name)
                        .hint_text(t(lang, hint))
                        .desired_width(260.0),
                );
                // Focus the field once: `＋` was clicked, so the keyboard would stay on the button.
                if form.focus {
                    field.request_focus();
                    form.focus = false;
                }
                if let Some(error) = &form.error {
                    ui.colored_label(Color32::LIGHT_RED, error);
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(t(lang, L::Save)).clicked() {
                            submit = true;
                        }
                        if ui.button(t(lang, L::Cancel)).clicked() {
                            self.new_folder_form = None;
                        }
                    });
                });
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                    submit = true;
                }
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                    self.new_folder_form = None;
                    return;
                }
                if submit {
                    let name = form.name.trim().to_owned();
                    if form.parent.trim().is_empty() {
                        form.error = Some(t(lang, L::RemotePathRequired).to_owned());
                    } else if name.is_empty() || name.contains('/') {
                        form.error = Some(t(lang, L::RemoteNameInvalid).to_owned());
                    } else {
                        let path = if form.local {
                            std::path::Path::new(form.parent.trim())
                                .join(&name)
                                .to_string_lossy()
                                .into_owned()
                        } else {
                            crate::sftp::join(form.parent.trim(), &name)
                        };
                        let result: Result<(), Box<dyn std::error::Error>> = if form.file {
                            // Local only; SFTP makes files via upload, not an empty one.
                            std::fs::File::create(&path).map(|_| ()).map_err(Into::into)
                        } else if form.local {
                            std::fs::create_dir(&path).map_err(Into::into)
                        } else {
                            match self.tabs[self.active].remote.as_ref() {
                                Some(client) => client.create_dir(&path),
                                None => return,
                            }
                        };
                        let message = match result {
                            Ok(()) => {
                                let parent = short_path(&form.parent);
                                let key = if form.file {
                                    L::FileCreatedIn
                                } else {
                                    L::FolderCreatedIn
                                };
                                crate::lang::fill(self.lang, key, &[&name, &parent])
                            }
                            Err(error) => {
                                let key = if form.file {
                                    L::CreateFileFailed
                                } else {
                                    L::CreateFolderFailed
                                };
                                crate::lang::fill(self.lang, key, &[&error.to_string()])
                            }
                        };
                        self.show_status(&message);
                        self.new_folder_form = None;
                        if form.local {
                            self.refresh_explorer();
                        } else {
                            self.refresh_remote();
                        }
                        return;
                    }
                }
                // Write the typing back; `is_some` keeps Cancel from reopening the dialog.
                if self.new_folder_form.is_some() {
                    self.new_folder_form = Some(form);
                }
            });
    }

    /// Permissions dialog: type a `chmod` string, apply it with `set_metadata`.
    fn chmod_dialog(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let Some(mut form) = self.chmod_form.clone() else {
            return;
        };
        let mut submit = false;
        egui::Window::new(t(lang, L::Permissions))
            .collapsible(false)
            .resizable(false)
            .default_width(360.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(short_path(&form.path)).on_hover_text(&form.path);
                ui.add(
                    egui::TextEdit::singleline(&mut form.mode)
                        .hint_text("755")
                        .desired_width(120.0),
                );
                ui.small(t(lang, L::PermissionsHint));
                if let Some(error) = &form.error {
                    ui.colored_label(Color32::LIGHT_RED, error);
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(t(lang, L::Save)).clicked() {
                            submit = true;
                        }
                        if ui.button(t(lang, L::Cancel)).clicked() {
                            self.chmod_form = None;
                        }
                    });
                });
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                    submit = true;
                }
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                    self.chmod_form = None;
                    return;
                }
                if submit {
                    let Some(mode) = crate::sftp::parse_mode(&form.mode) else {
                        form.error = Some(t(lang, L::PermissionsInvalid).to_owned());
                        self.chmod_form = Some(form);
                        return;
                    };
                    let result = match self.tabs[self.active].remote.as_ref() {
                        Some(client) => client.set_mode(&form.path, mode),
                        None => return,
                    };
                    let shown = short_path(&form.path);
                    let text = format!("0{mode:o}");
                    let message = match result {
                        Ok(()) => crate::lang::fill(self.lang, L::PermissionsSet, &[&text, &shown]),
                        Err(error) => crate::lang::fill(
                            self.lang,
                            L::PermissionsFailed,
                            &[&error.to_string()],
                        ),
                    };
                    self.show_status(&message);
                    self.chmod_form = None;
                    self.refresh_remote();
                    return;
                }
                if self.chmod_form.is_some() {
                    self.chmod_form = Some(form);
                }
            });
    }

    fn ui_history(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        ui.add(
            egui::TextEdit::singleline(&mut self.history_query)
                .hint_text(t(lang, L::FilterHistory)),
        );
        let query = self.history_query.to_lowercase();
        let mut to_send = None;

        egui::ScrollArea::vertical().show(ui, |ui| {
            for line in self.history.iter().rev() {
                if (query.is_empty() || line.to_lowercase().contains(&query))
                    && ui.selectable_label(false, line).clicked()
                {
                    to_send = Some(format!("{line}\n"));
                }
            }
        });

        if let Some(cmd) = to_send {
            let _ = self.session().write(cmd.as_bytes());
        }
    }

    fn reload_sessions(&mut self) {
        let master = self.master().to_owned();
        if let Ok(mut sessions) = self.profile.load_sessions() {
            // Unseal password markers when the master password is available.
            if !master.is_empty() {
                self.profile.unseal_secrets(&mut sessions, &master);
            }
            // Reinject the password the form could not seal (this run only).
            if let Some(pending) = &self.pending_password
                && let Some(session) = sessions.iter_mut().find(|s| s.uuid == pending.uuid)
                && session.password.is_empty()
            {
                session.password = pending.password.clone();
            }
            self.sessions = sessions;
        }
    }

    /// Read the profile's password manager; entries stay sealed until the master is known.
    fn reload_passwords(&mut self) {
        let master = self.master().to_owned();
        let Ok(mut passwords) = self.profile.load_passwords() else {
            return;
        };
        if !master.is_empty() {
            self.profile.unseal_passwords(&mut passwords, &master);
        }
        self.passwords = passwords;
    }

    /// Persist the password manager: seal everything that is still plaintext.
    fn save_passwords(&mut self) -> Result<(), String> {
        let mut entries = std::mem::take(&mut self.passwords);
        if let Err(error) = self.profile.seal_passwords(&mut entries, self.master()) {
            self.passwords = entries;
            return Err(error.to_string());
        }
        let result = self
            .profile
            .save_passwords(&entries)
            .map_err(|error| error.to_string());
        self.passwords = entries;
        result
    }

    fn load_history(&mut self) {
        // Stamp the read so a missing/failed read does not retry every frame.
        self.history_at = Instant::now();
        // Last commands from the login shell's history; newest last (shown reversed).
        let Some(home) = std::env::var_os("HOME") else {
            return;
        };
        let home = std::path::Path::new(&home);
        let file = match std::env::var("SHELL") {
            Ok(shell) if shell.ends_with("zsh") => home.join(".zsh_history"),
            _ => home.join(".bash_history"),
        };
        let Ok(text) = std::fs::read_to_string(file) else {
            return;
        };
        // zsh writes `: <ts>:<dur>;cmd`; strip that prefix and the `#<ts>` lines bash adds.
        self.history = text
            .lines()
            .filter_map(|line| {
                let line = match line.strip_prefix(": ") {
                    Some(rest) if rest.contains(";") => &rest[rest.find(';')? + 1..],
                    _ => line,
                };
                (!line.is_empty() && !line.starts_with('#')).then(|| line.to_owned())
            })
            .collect();
    }

    fn refresh_explorer(&mut self) {
        self.explorer_loaded = true;
        let path = std::path::Path::new(&self.explorer_path);
        match std::fs::read_dir(path) {
            Ok(entries) => {
                self.explorer_entries = entries
                    .filter_map(|e| e.ok())
                    .map(|e| {
                        (
                            e.file_name().to_string_lossy().into_owned(),
                            e.file_type().map(|t| t.is_dir()).unwrap_or(false),
                        )
                    })
                    .collect();
                self.explorer_entries
                    .sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
                self.explorer_error = None;
            }
            Err(err) => self.explorer_error = Some(err.to_string()),
        }
    }
}

/// Shift `active` by `step`, wrapping over `count` tabs (Ctrl+Tab / Ctrl+Shift+Tab).
fn wrap_tab(active: usize, step: isize, count: usize) -> usize {
    (active as isize + step).rem_euclid(count as isize) as usize
}

/// One labelled row in the session dialog: the label column stays aligned.
fn form_row(ui: &mut egui::Ui, label: &str, field: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.add_sized([70.0, 20.0], egui::Label::new(label));
        field(ui);
    });
}

/// Explorer breadcrumb: keep the last two path components, prefix with `…`.
fn short_path(path: &str) -> String {
    let mut parts: Vec<&str> = path
        .trim_end_matches('/')
        .rsplit('/')
        .filter(|p| !p.is_empty())
        .collect();
    parts.truncate(2);
    let tail: Vec<&str> = parts.into_iter().rev().collect();
    if tail.is_empty() {
        return "/".to_owned();
    }
    if path.starts_with('/') {
        format!("…/{}", tail.join("/"))
    } else {
        tail.join("/")
    }
}

/// Parent folder of a local path; `"."` when there is none.
fn local_parent(path: &str) -> String {
    std::path::Path::new(path)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| ".".to_owned())
}

/// Read the host clipboard; `selection` = X11 primary. `arboard` adds reads egui lacks.
fn clipboard_read(selection: bool) -> String {
    let Ok(mut clipboard) = arboard::Clipboard::new() else {
        return String::new();
    };
    #[cfg(target_os = "linux")]
    if selection {
        use arboard::GetExtLinux;
        return clipboard
            .get()
            .clipboard(arboard::LinuxClipboardKind::Primary)
            .text()
            .unwrap_or_default();
    }
    let _ = selection;
    clipboard.get_text().unwrap_or_default()
}

/// Write the host clipboard; on failure do nothing (clipboard is not fatal).
fn clipboard_write(text: &str, selection: bool) {
    let Ok(mut clipboard) = arboard::Clipboard::new() else {
        return;
    };
    #[cfg(target_os = "linux")]
    if selection {
        use arboard::SetExtLinux;
        let _ = clipboard
            .set()
            .clipboard(arboard::LinuxClipboardKind::Primary)
            .text(text.to_owned());
        return;
    }
    let _ = selection;
    let _ = clipboard.set_text(text.to_owned());
}

/// `Write` -> `Session::write` adapter so `service_engine` serves both GUI and PTY.
struct SessionWriter<'a>(&'a mut Box<dyn Session>);

impl std::io::Write for SessionWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Answer engine requests (OSC 52 read, colors, size) and apply OSC 52 writes.
fn service_engine<W: std::io::Write>(screen: &Mutex<Screen>, writer: &mut W) {
    let requests = screen.lock().unwrap().events().take_requests();
    if !requests.is_empty() {
        let replies: String = {
            let screen = screen.lock().unwrap();
            requests
                .into_iter()
                .map(|request| {
                    let text = match &request {
                        Request::Clipboard { selection, .. } => clipboard_read(*selection),
                        _ => String::new(),
                    };
                    screen.answer(request, &text)
                })
                .collect()
        };
        let _ = writer.write_all(replies.as_bytes());
    }
    for (selection, text) in screen.lock().unwrap().events().take_clipboard_stores() {
        clipboard_write(&text, selection);
    }
}

/// Env knobs: `NEOTERM_SNAPSHOT` grabs a frame then exits; `NEOTERM_LOCK_IDLE_SECS=N` relocks after idle.
struct Snapshot {
    path: String,
    frames: u32,
    requested: bool,
    at: u32,
}

#[derive(Clone, Copy, PartialEq)]
struct Style {
    fg: Color32,
    bg: Color32,
    underline: bool,
    strike: bool,
}

/// Launch settings for the local shell: `$SHELL`, extra args and a starting directory.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ShellCommand {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
}

impl ShellCommand {
    /// The login shell from `$SHELL` (or `sh`); used when nothing is configured.
    pub fn default_program() -> String {
        std::env::var("SHELL").unwrap_or_else(|_| "sh".to_owned())
    }
}

/// Dialog plumbed from the CLI: session, protocol, columns/rows and the resolved settings.
pub struct ShellSpawn {
    /// Settings loaded once at startup (GUI edits write the profile, they do not re-read it).
    pub settings: Settings,
    pub columns: u16,
    pub rows: u16,
    /// Open the Settings dialog at startup (`--settings`).
    pub open_settings: bool,
}
/// Cache of every option the GUI can change; keys mirror `user.config` (WindTerm names).
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    font_size: f32,
    font_family: String,
    scrollback: usize,
    wheel_lines: f32,
    caret_blink: bool,
    copy_on_select: bool,
    middle_paste: bool,
    ctrl_click_link: bool,
    paste_dialog: bool,
    ctrl_enter_newline: bool,
    sidebar: bool,
    relock_idle: f32,
    shell_program: String,
    working_directory: String,
    /// UI language, stored as `application.language` (`en` / `id`).
    lang: Lang,
    /// Chrome light/dark; `application.appearance` (`system` / `light` / `dark`).
    appearance: Appearance,
    /// Theme name; `application.theme`, restored at startup.
    theme: String,
    /// Shortcut per toggle, stored as text under `keymaps.<option key>`.
    bindings: BTreeMap<Toggle, String>,
}

/// A boolean option with an optional shortcut; `key()` is the `user.config` name.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Toggle {
    CaretBlink,
    CopyOnSelect,
    MiddlePaste,
    CtrlClickLink,
    PasteDialog,
    CtrlEnterNewline,
    Sidebar,
}

/// Sidebar toggle shortcut; falls back to this when the user binds nothing else.
const DEFAULT_SIDEBAR_BINDING: &str = "Ctrl+Shift+B";

/// Shortcuts for the six toggles; `user.config` `keymaps.*` entries override these.
const DEFAULT_BINDINGS: &[(Toggle, &str)] = &[
    (Toggle::CaretBlink, "Ctrl+Shift+U"),
    (Toggle::CopyOnSelect, "Ctrl+Shift+Y"),
    (Toggle::MiddlePaste, "Ctrl+Shift+J"),
    (Toggle::CtrlClickLink, "Ctrl+Shift+K"),
    (Toggle::PasteDialog, "Ctrl+Shift+L"),
    (Toggle::CtrlEnterNewline, "Ctrl+Shift+N"),
    (Toggle::Sidebar, DEFAULT_SIDEBAR_BINDING),
];

const FONT_MIN: f32 = 6.0;
const FONT_MAX: f32 = 48.0;
const DEFAULT_FONT_SIZE: f32 = 14.0;
const DEFAULT_SCROLLBACK: usize = 10_000;
const SCROLLBACK_MAX: usize = 1_000_000;
const DEFAULT_WHEEL_LINES: f32 = 3.0;

/// `Ctrl`/`Shift`/`Alt` + one key; the label round-trips through `user.config` as text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Binding {
    key: Key,
    ctrl: bool,
    shift: bool,
    alt: bool,
}

/// Placeholder key meaning "no shortcut bound".
const DEFAULT_BINDING_KEY: Key = Key::Escape;

impl Binding {
    fn new(key: Key, modifiers: Modifiers) -> Self {
        Self {
            key,
            ctrl: modifiers.ctrl,
            shift: modifiers.shift,
            alt: modifiers.alt,
        }
    }

    /// `Ctrl+Shift+B`; empty for an unmodified placeholder so it is not shown.
    fn label(&self) -> String {
        if self.key == DEFAULT_BINDING_KEY && !self.ctrl && !self.shift && !self.alt {
            return String::new();
        }
        let mut parts = Vec::new();
        for (on, name) in [
            (self.ctrl, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
        ] {
            if on {
                parts.push(name.to_owned());
            }
        }
        parts.push(format!("{:?}", self.key));
        parts.join("+")
    }
}

impl Toggle {
    fn all() -> [Toggle; 7] {
        [
            Toggle::CaretBlink,
            Toggle::CopyOnSelect,
            Toggle::MiddlePaste,
            Toggle::CtrlClickLink,
            Toggle::PasteDialog,
            Toggle::CtrlEnterNewline,
            Toggle::Sidebar,
        ]
    }

    /// `text.caretBlink` and friends: the `user.config` key this toggle writes.
    fn key(self) -> &'static str {
        match self {
            Toggle::CaretBlink => "text.caretBlink",
            Toggle::CopyOnSelect => "text.autoCopySelection",
            Toggle::MiddlePaste => "terminal.mouseTracking.middleClick",
            Toggle::CtrlClickLink => "terminal.hotSpot",
            Toggle::PasteDialog => "terminal.altScreen.pasteDialog",
            Toggle::CtrlEnterNewline => "terminal.ctrlEnterNewline",
            Toggle::Sidebar => "application.showSidebar",
        }
    }

    /// The `L` row for the label shown in the dialog (`Toggle` has no text of its own).
    fn label_key(self) -> L {
        match self {
            Toggle::CaretBlink => L::ToggleCaretBlink,
            Toggle::CopyOnSelect => L::ToggleCopyOnSelect,
            Toggle::MiddlePaste => L::ToggleMiddlePaste,
            Toggle::CtrlClickLink => L::ToggleCtrlClickLink,
            Toggle::PasteDialog => L::TogglePasteDialog,
            Toggle::CtrlEnterNewline => L::ToggleCtrlEnterNewline,
            Toggle::Sidebar => L::ToggleSidebar,
        }
    }

    /// Where the shortcut text lives: `keymaps.<key>`.
    fn binding_key(self) -> String {
        format!("keymaps.{}", self.key())
    }
}

/// One labelled row in the Settings dialog; `long` widens the label column for shortcuts.
fn settings_row(ui: &mut egui::Ui, label: &str, long: bool, field: impl FnOnce(&mut egui::Ui)) {
    let width = if long { 220.0 } else { 170.0 };
    ui.add_sized([width, 20.0], egui::Label::new(label));
    field(ui);
    ui.end_row();
}

impl Settings {
    /// Defaults with `user.config` layered on top; unreadable values keep the default.
    pub fn read(profile: &Profile) -> Self {
        let config = profile.config_map();
        let number = |key: &str| config.get(key).and_then(serde_json::Value::as_f64);
        let text = |key: &str| {
            config
                .get(key)
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let flag = |key: &str, default: bool| {
            config
                .get(key)
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(default)
        };
        let bindings = Toggle::all()
            .into_iter()
            .filter_map(|toggle| {
                let key = toggle.binding_key();
                let stored = text(&key);
                if config.contains_key(&key) {
                    // An empty string is an explicit "cleared"; a value means a custom shortcut.
                    return (!stored.is_empty()).then_some((toggle, stored));
                }
                DEFAULT_BINDINGS
                    .iter()
                    .find(|(other, _)| *other == toggle)
                    .map(|(_, label)| (toggle, (*label).to_owned()))
            })
            .collect();
        Self {
            font_size: number("text.fontSize")
                .map(|value| value as f32)
                .unwrap_or(DEFAULT_FONT_SIZE)
                .clamp(FONT_MIN, FONT_MAX),
            font_family: {
                let configured = text("text.fontFamily1");
                if configured.trim().is_empty() {
                    system_mono_family()
                } else {
                    configured
                }
            },
            scrollback: number("window.scrollbackLimit")
                .map(|value| value as usize)
                .unwrap_or(DEFAULT_SCROLLBACK)
                .min(SCROLLBACK_MAX),
            wheel_lines: number("window.mouseWheelScrollLines")
                .map(|value| value as f32)
                .unwrap_or(DEFAULT_WHEEL_LINES)
                .clamp(1.0, 20.0),
            caret_blink: flag("text.caretBlink", true),
            copy_on_select: flag("text.autoCopySelection", true),
            middle_paste: flag("terminal.mouseTracking.middleClick", true),
            ctrl_click_link: flag("terminal.hotSpot", true),
            paste_dialog: flag("terminal.altScreen.pasteDialog", true),
            ctrl_enter_newline: flag("terminal.ctrlEnterNewline", true),
            sidebar: flag("application.showSidebar", true),
            relock_idle: number("application.lockScreenTimeout")
                .map(|value| value as f32)
                .unwrap_or(0.0)
                .clamp(0.0, 7200.0),
            shell_program: text("shell.target"),
            working_directory: text("process.workingDirectory"),
            // `application.language` wins; without it the locale (and `NEOTERM_LANG`) decides.
            lang: match config
                .get("application.language")
                .and_then(serde_json::Value::as_str)
            {
                Some(code) if !code.is_empty() => Lang::from_id(code),
                _ => std::env::var("NEOTERM_LANG")
                    .ok()
                    .filter(|code| !code.is_empty())
                    .map_or_else(Lang::from_env, |code| Lang::from_id(&code)),
            },
            bindings,
            appearance: Appearance::from_id(&text("application.appearance")),
            theme: {
                let name = text("application.theme");
                if name.trim().is_empty() {
                    crate::theme::DEFAULT.to_owned()
                } else {
                    name
                }
            },
        }
    }

    /// Force the language for this run (`--lang`) or from the Settings dialog.
    pub fn set_lang(&mut self, lang: Lang) {
        self.lang = lang;
    }

    fn get(&self, toggle: Toggle) -> bool {
        match toggle {
            Toggle::CaretBlink => self.caret_blink,
            Toggle::CopyOnSelect => self.copy_on_select,
            Toggle::MiddlePaste => self.middle_paste,
            Toggle::CtrlClickLink => self.ctrl_click_link,
            Toggle::PasteDialog => self.paste_dialog,
            Toggle::CtrlEnterNewline => self.ctrl_enter_newline,
            Toggle::Sidebar => self.sidebar,
        }
    }

    fn set(&mut self, toggle: Toggle, on: bool) {
        match toggle {
            Toggle::CaretBlink => self.caret_blink = on,
            Toggle::CopyOnSelect => self.copy_on_select = on,
            Toggle::MiddlePaste => self.middle_paste = on,
            Toggle::CtrlClickLink => self.ctrl_click_link = on,
            Toggle::PasteDialog => self.paste_dialog = on,
            Toggle::CtrlEnterNewline => self.ctrl_enter_newline = on,
            Toggle::Sidebar => self.sidebar = on,
        }
    }

    /// Persist every key; `config_map` is merged first so unrelated keys survive.
    pub fn write(&self, profile: &Profile) -> Result<(), String> {
        let mut config = profile.config_map();
        // f32 -> f64 prints 1.399999976158142; keep the JSON readable.
        let tidy =
            |value: f32| -> f64 { format!("{value:.1}").parse().unwrap_or(f64::from(value)) };
        for (key, value) in [
            ("text.fontSize", serde_json::json!(tidy(self.font_size))),
            ("text.fontFamily1", serde_json::json!(self.font_family)),
            ("window.scrollbackLimit", serde_json::json!(self.scrollback)),
            (
                "window.mouseWheelScrollLines",
                serde_json::json!(tidy(self.wheel_lines)),
            ),
            (
                "application.lockScreenTimeout",
                serde_json::json!(tidy(self.relock_idle)),
            ),
            ("shell.target", serde_json::json!(self.shell_program)),
            (
                "process.workingDirectory",
                serde_json::json!(self.working_directory),
            ),
            ("application.language", serde_json::json!(self.lang.id())),
            (
                "application.appearance",
                serde_json::json!(self.appearance.id()),
            ),
            ("application.theme", serde_json::json!(self.theme)),
        ] {
            config.insert(key.to_owned(), value);
        }
        for toggle in Toggle::all() {
            config.insert(toggle.key().to_owned(), serde_json::json!(self.get(toggle)));
            // A cleared shortcut is written as an empty string so a reload keeps it cleared.
            let label = self.bindings.get(&toggle).cloned().unwrap_or_default();
            config.insert(toggle.binding_key(), serde_json::json!(label));
        }
        profile
            .set_config_map(&config)
            .map_err(|error| error.to_string())
    }

    /// The shell a new tab runs; empty = the login shell (`$SHELL`).
    pub fn program(&self) -> String {
        let program = self.shell_program.trim();
        if program.is_empty() {
            ShellCommand::default_program()
        } else {
            program.to_owned()
        }
    }

    /// Configured cwd (`process.workingDirectory`) with `~/` expanded; empty = active tab's dir.
    pub fn directory(&self) -> Option<String> {
        let path = self.working_directory.trim();
        if path.is_empty() {
            return None;
        }
        if path != "~" && !path.starts_with("~/") {
            return Some(path.to_owned());
        }
        let home = std::env::var("HOME").unwrap_or_default();
        let tail = path.trim_start_matches('~').trim_start_matches('/');
        Some(if tail.is_empty() {
            home
        } else {
            format!("{}/{tail}", home.trim_end_matches('/'))
        })
    }
}

impl TermApp {
    /// True while a dialog owns the keyboard; the terminal then sends nothing to the PTY.
    fn dialog_open(&self) -> bool {
        self.find_open
            || self.palette_open
            || self.session_form.is_some()
            || self.about_open
            || self.settings_open
            || self.passwords_open
            || self.password_form.is_some()
            || self.profiles_open
            || self.upload_form.is_some()
            || self.download_form.is_some()
            || self.rename_form.is_some()
            || self.pane_rename.is_some()
            || self.tab_rename.is_some()
            || self.delete_form.is_some()
            || self.new_folder_form.is_some()
            || self.picker.is_some()
            || self.pending_paste.is_some()
    }

    /// See `run`: the spawn/CLI options are passed straight through from the CLI.
    #[allow(clippy::too_many_arguments)]
    fn new(
        session: Box<dyn Session>,
        lock: Option<LockState>,
        protocol: String,
        spawn: Option<Spawn>,
        session_spawn: Option<SessionSpawn>,
        shell: Option<ShellSpawn>,
        lang: Option<Lang>,
        cc: &eframe::CreationContext<'_>,
    ) -> Self {
        let profile = Profile::open(crate::session::store::active_name());
        // Re-read the settings; `NEOTERM_SETTINGS=1` also opens the dialog at startup (snapshots).
        let open_settings = std::env::var("NEOTERM_SETTINGS").is_ok()
            || shell.as_ref().is_some_and(|shell| shell.open_settings);
        let mut settings = shell.map_or_else(|| Settings::read(&profile), |shell| shell.settings);
        // Theme: `NEOTERM_THEME` wins for one run, else the saved `application.theme`.
        let name = std::env::var("NEOTERM_THEME").unwrap_or_else(|_| settings.theme.clone());
        let theme = Theme::load(&name).unwrap_or_else(|error| {
            eprintln!("neoterm: {error}; pakai tema terbundel");
            Theme::bundled().unwrap_or_else(|error| panic!("tema terbundel rusak: {error}"))
        });
        // `--lang` overrides the profile for this run only (never written back).
        if let Some(lang) = lang {
            settings.set_lang(lang);
        }
        if let Ok(value) = std::env::var("NEOTERM_SIDEBAR") {
            settings.sidebar = value != "0";
        }
        let tabs = vec![Tab::new(session, None, String::new(), None)];
        // Engine + menubar are built once; a broken config is skipped, the GUI keeps running.
        let (statusbar, menubar) = match Registry::bundled() {
            Ok(registry) => {
                let host = crate::script::Host {
                    protocol: protocol.clone(),
                    lang: settings.lang,
                    ..Default::default()
                };
                match Statusbar::bundled(registry, &host) {
                    Ok(statusbar) => {
                        let menubar = menubar_of(statusbar.engine());
                        (Some(statusbar), menubar)
                    }
                    Err(error) => {
                        eprintln!("neoterm: statusbar dilewati: {error}");
                        (None, None)
                    }
                }
            }
            Err(error) => {
                eprintln!("neoterm: statusbar dilewati: {error}");
                (None, None)
            }
        };
        let font = FontId::monospace(settings.font_size);
        // `NEOTERM_LOCK_IDLE_SECS=N` (snapshots) wins over `application.lockScreenTimeout`.
        let idle = std::env::var("NEOTERM_LOCK_IDLE_SECS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(settings.relock_idle);
        let mut app = Self {
            tabs,
            active: 0,
            spawn,
            statusbar,
            status_line: String::new(),
            status_at: Instant::now(),
            notice_at: None,
            sysmon: Sysmon::default(),
            remote_peer: None,
            remote_sysmon: None,
            remote_retry_at: Instant::now(),
            last_activity: Instant::now(),
            idle: Duration::from_secs_f32(idle),
            protocol,
            font,
            palette: Palette::from_theme(&theme, settings.appearance),
            theme,
            menubar,
            fullscreen: false,
            palette_open: false,
            palette_query: String::new(),
            about_open: std::env::var("NEOTERM_ABOUT").is_ok(),
            snapshot: std::env::var("NEOTERM_SNAPSHOT").ok().map(|path| Snapshot {
                path,
                frames: 0,
                requested: false,
                at: std::env::var("NEOTERM_SNAPSHOT_FRAME")
                    .ok()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(3),
            }),
            find_open: false,
            find_focus: false,
            query: String::new(),
            find_error: None,
            find_range: None,
            hints: crate::hints::Hints::load(),
            // `NEOTERM_HINTS=1`: start with the hint labels on (used for snapshots).
            hint_mode: std::env::var("NEOTERM_HINTS").is_ok(),
            hint_spans: Vec::new(),
            renderer: None,
            wake: None,
            lock,
            sidebar_open: settings.sidebar,
            lang: settings.lang,
            sidebar_width: profile
                .config_value("ui.sidebarWidth")
                .and_then(|value| value.as_f64())
                .map(|value| value as f32)
                .unwrap_or(260.0)
                .clamp(SIDEBAR_MIN, SIDEBAR_MAX),
            sidebar_dirty: false,
            sidebar_mode: match std::env::var("NEOTERM_SIDEBAR_MODE")
                .unwrap_or_default()
                .as_str()
            {
                "explorer" => SidebarMode::Explorer,
                "remote" => SidebarMode::Remote,
                "history" => SidebarMode::History,
                "passwords" => SidebarMode::Passwords,
                _ => SidebarMode::Sessions,
            },
            profile,
            sessions: Vec::new(),
            explorer_path: settings
                .directory()
                .filter(|path| std::path::Path::new(path).is_dir())
                .or_else(|| std::env::var("HOME").ok())
                .unwrap_or_else(|| "/".to_owned()),
            explorer_entries: Vec::new(),
            explorer_error: None,
            explorer_loaded: false,
            history: Vec::new(),
            history_query: String::new(),
            history_at: Instant::now(),
            session_spawn,
            session_opening: None,
            opening_origin: None,
            session_form: None,
            pending_password: None,
            pending_paste: None,
            suggestions: None,
            typed: String::new(),
            typed_known: true,
            typed_at: (0, 0),
            submitted_history: Vec::new(),
            ghost: None,
            // `text.zoomFactor` from the profile (or `NEOTERM_ZOOM`), applied after `app` exists.
            zoom: 1.0,
            pane_area: Rect::NOTHING,
            settings,
            settings_open: open_settings,
            capture: None,
            passwords_open: std::env::var("NEOTERM_PASSWORDS_DIALOG").is_ok(),
            // `NEOTERM_PASSWORD_FORM=1`: open the entry form too (snapshots).
            password_form: std::env::var("NEOTERM_PASSWORD_FORM")
                .is_ok()
                .then(PasswordForm::default),
            passwords: Vec::new(),
            upload_form: None,
            picker: None,
            last_local_dir: std::env::var("HOME").unwrap_or_default(),
            download_form: None,
            rename_form: None,
            pane_rename: None,
            pane_error: None,
            tab_rename: None,
            tab_error: None,
            delete_form: None,
            new_folder_form: None,
            chmod_form: None,
            remote_menu: None,
            explorer_menu: None,
            profiles_open: false,
            profiles: Vec::new(),
            confirm_delete: None,
            new_profile: ProfileForm::default(),
            unlocked_loaded: false,
            passwords_loaded: false,
        };
        app.refresh_status();
        app.reload_sessions();
        app.load_history();
        apply_visuals(&cc.egui_ctx, &app.theme, &app.palette);
        app.settings_changed(&cc.egui_ctx, true);
        // Window zoom from the profile (`text.zoomFactor`), `NEOTERM_ZOOM` winning for one run.
        let stored = app
            .profile
            .config_value("text.zoomFactor")
            .and_then(|value| value.as_f64())
            .map(|value| value as f32)
            .unwrap_or(1.0);
        let initial = std::env::var("NEOTERM_ZOOM")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(stored);
        app.set_zoom(&cc.egui_ctx, initial);
        // `NEOTERM_SPLIT=right|down|left|up`: split at startup (pane-layout snapshots).
        if let Some(side) = std::env::var("NEOTERM_SPLIT")
            .ok()
            .as_deref()
            .and_then(split_of)
        {
            app.pane_area = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
            app.split_pane(side, &cc.egui_ctx);
        }
        // `NEOTERM_SESSION_FORM=1`: open the New Session dialog at startup (used for snapshots).
        if std::env::var("NEOTERM_SESSION_FORM").is_ok() {
            app.open_new_session_form();
        }
        // `NEOTERM_PROFILES_DIALOG=1`: open Tools -> Profiles at startup (used for snapshots).
        if std::env::var("NEOTERM_PROFILES_DIALOG").is_ok() {
            app.apply_command(MenuCommand::Profiles, &cc.egui_ctx);
        }
        app
    }

    /// Apply the cached settings to the running app: font, scrollback, cursor blink, shortcuts.
    fn settings_changed(&mut self, ctx: &egui::Context, family_changed: bool) {
        if family_changed {
            install_fonts(ctx, &self.settings.font_family);
        }
        // Appearance is a palette input (dark/light), so rebuild chrome whenever settings change.
        self.palette = Palette::from_theme(&self.theme, self.settings.appearance);
        apply_visuals(ctx, &self.theme, &self.palette);
        self.font = FontId::monospace(self.settings.font_size);
        self.idle = Duration::from_secs_f32(self.settings.relock_idle);
        self.sidebar_open = self.settings.sidebar;
        let scrollback = self.settings.scrollback;
        for tab in &self.tabs {
            for view in &tab.views {
                view.screen.lock().unwrap().set_history(scrollback);
            }
        }
        // egui's own text cursor blink; the terminal cursor blinks from `settings.caret_blink`.
        ctx.style_mut(|style| style.visuals.text_cursor.blink = self.settings.caret_blink);
    }

    /// Ctrl+`binding` toggles the option bound to it (`keymaps.<option key>` in the profile).
    fn toggle_shortcuts(&mut self, ctx: &egui::Context) {
        // A dialog owns the keyboard; the settings dialog captures keys itself.
        if self.settings_open
            || self.palette_open
            || self.find_open
            || self.session_form.is_some()
            || self.about_open
            || self.passwords_open
            || self.profiles_open
        {
            return;
        }
        for toggle in Toggle::all() {
            let Some(label) = self.settings.bindings.get(&toggle).cloned() else {
                continue;
            };
            let Some(binding) = parse_binding(&label) else {
                continue;
            };
            let pressed = ctx.input_mut(|i| {
                i.consume_key(
                    Modifiers {
                        ctrl: binding.ctrl,
                        shift: binding.shift,
                        alt: binding.alt,
                        ..Modifiers::NONE
                    },
                    binding.key,
                )
            });
            if !pressed {
                continue;
            }
            self.flip(ctx, toggle);
        }
    }

    /// Flip one option, apply it and persist it; used by the shortcut, the menu and the ☰ button.
    fn flip(&mut self, ctx: &egui::Context, toggle: Toggle) {
        let on = !self.settings.get(toggle);
        self.settings.set(toggle, on);
        // Sidebar/scrollback/font apply at once; the rest are read where they are used.
        self.settings_changed(ctx, false);
        let _ = self.settings.write(&self.profile);
        self.show_status(&format!(
            "{}: {}",
            self.tr(toggle.label_key()),
            self.tr(if on { L::ToggleOn } else { L::ToggleOff })
        ));
    }

    /// Width and height of one cell, from the monospace font metrics.
    fn cell_size(ctx: &egui::Context, font: &FontId) -> (f32, f32) {
        ctx.fonts_mut(|f| (f.glyph_width(font, 'M').max(1.0), f.row_height(font)))
    }

    /// Request one screenshot after a few frames, write the PPM, then close.
    fn snapshot(&mut self, ctx: &egui::Context) {
        if let Some(snapshot) = self.snapshot.as_mut() {
            snapshot.frames += 1;
        }
        let image = ctx.input(|i| {
            i.events.iter().find_map(|event| match event {
                egui::Event::Screenshot { image, .. } => Some(Arc::clone(image)),
                _ => None,
            })
        });
        if let Some(image) = image {
            if let Some(snapshot) = self.snapshot.take() {
                if let Err(err) = write_ppm(&snapshot.path, &image) {
                    eprintln!("neoterm: gagal menulis {}: {err}", snapshot.path);
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        } else if self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.frames >= s.at && !s.requested)
        {
            if let Some(snapshot) = self.snapshot.as_mut() {
                snapshot.requested = true;
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
    }

    /// Lock screen: covers the window until the master password is right (back content stays unpainted).
    fn lock_screen(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let Some(lock) = self.lock.as_mut() else {
            return;
        };
        if lock.unlocked {
            return;
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(self.palette.bg))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(120.0);
                    ui.heading(format!("neoterm — {}", lock.profile.name));
                    ui.label(t(lang, L::Locked));
                    let checking = lock.checking.is_some();
                    ui.add_enabled_ui(!checking, |ui| {
                        let field = ui.add(
                            egui::TextEdit::singleline(&mut lock.input)
                                .password(true)
                                .desired_width(240.0),
                        );
                        field.request_focus();
                    });
                    ui.add_space(8.0);
                    if checking {
                        ui.spinner();
                    } else {
                        let submitted = ui.button(t(lang, L::Unlock)).clicked()
                            || ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
                        if submitted {
                            lock.begin();
                        }
                    }
                    if let Some(error) = &lock.error {
                        ui.label(egui::RichText::new(error).color(Color32::LIGHT_RED));
                    }
                });
            });
    }
}

impl eframe::App for TermApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        // The last tab closed (`close_tab` sent `ViewportCommand::Close`): nothing to draw
        // while that lands, and the grid accessors below would index an empty tab list.
        if self.tabs.is_empty() {
            return;
        }
        // Frames come from input plus the reader threads (`arm_wake`), not a fixed 60 fps poll.
        self.arm_wake(ctx);
        if self.renderer.is_none()
            && let Some(gl) = frame.gl()
        {
            // SAFETY: eframe runs `update` with this GL context current on this thread.
            self.renderer = Some(unsafe {
                format!(
                    "OpenGL {} · {}",
                    gl.get_parameter_string(eframe::glow::VERSION),
                    gl.get_parameter_string(eframe::glow::RENDERER),
                )
            });
        }
        // A shell that exited closes its own tab; the window only goes with the last one.
        if self.session().poll_exit() {
            self.close_tab(self.active, ctx);
            // `close_tab` already asked the viewport to close; keep this frame off the grid.
            return;
        }

        self.snapshot(ctx);
        if self.picker.is_some() {
            self.poll_picker(ctx);
        }
        if self.session_opening.is_some() {
            self.poll_session(ctx);
        }
        // Our zoom is authoritative: egui's own Ctrl +/- handling would fight the saved value.
        ctx.set_zoom_factor(self.zoom);

        // Idle auto-lock: relock (terminal hidden) after N seconds without activity.
        if self.idle > Duration::ZERO
            && self.lock.as_ref().is_some_and(|lock| lock.unlocked)
            && self.last_activity.elapsed() >= self.idle
            && let Some(lock) = self.lock.as_mut()
        {
            lock.relock();
            // The next unlock re-reads the secrets with the new master password.
            self.unlocked_loaded = false;
            self.passwords_loaded = false;
            self.passwords.clear();
        }
        if ctx.input(|i| !i.events.is_empty()) {
            self.last_activity = Instant::now();
        }

        // Locked: hide the terminal and only capture the password.
        if self.lock.as_ref().is_some_and(|lock| !lock.unlocked) {
            // The PBKDF2 check runs off-thread; keep repainting (faster) while it is in flight.
            let checking = self
                .lock
                .as_ref()
                .is_some_and(|lock| lock.checking.is_some());
            if self.lock.as_mut().is_some_and(LockState::poll) {
                ctx.request_repaint();
            }
            self.lock_screen(ctx);
            let every = if checking { 16 } else { 50 };
            ctx.request_repaint_after(Duration::from_millis(every));
            return;
        }
        // First frame after an unlock: unseal sessions + saved passwords with the master password.
        if !self.unlocked_loaded {
            self.unlocked_loaded = true;
            self.passwords_loaded = true;
            self.reload_sessions();
            self.reload_passwords();
        }

        // Ctrl +/-/0: whole-window zoom, the same actions as View -> Zoom.
        let zoom_keys = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::CTRL, Key::Plus),
                i.consume_key(Modifiers::CTRL, Key::Equals),
                i.consume_key(Modifiers::CTRL, Key::Minus),
                i.consume_key(Modifiers::CTRL, Key::Num0),
            )
        });
        if zoom_keys.0 || zoom_keys.1 {
            self.set_zoom(ctx, self.zoom + ZOOM_STEP);
        } else if zoom_keys.2 {
            self.set_zoom(ctx, self.zoom - ZOOM_STEP);
        } else if zoom_keys.3 {
            self.set_zoom(ctx, 1.0);
        }
        // Ctrl+Shift+T/W: new/close tab; Ctrl+Tab next, Ctrl+Shift+Tab previous (egui-winit does not translate these).
        let tab_keys = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::T),
                i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::W),
                i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab),
                i.consume_key(Modifiers::CTRL, Key::Tab),
            )
        });
        if tab_keys.0 {
            self.new_tab(ctx);
        }
        if tab_keys.1 {
            self.close_tab(self.active, ctx);
        }
        if tab_keys.2 {
            self.cycle_tab(-1);
        }
        if tab_keys.3 {
            self.cycle_tab(1);
        }
        // Ctrl+Shift+B toggles the sidebar when its shortcut still holds the default.
        if self
            .settings
            .bindings
            .get(&Toggle::Sidebar)
            .map(String::as_str)
            == Some(DEFAULT_SIDEBAR_BINDING)
            && ctx.input_mut(|i| i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::B))
        {
            self.flip(ctx, Toggle::Sidebar);
        }
        if self.tabs.is_empty() {
            return;
        }
        // A followed line belongs to the pane that typed it; another pane starts empty.
        let line_at = (self.active, self.tabs[self.active].active_pane);
        if self.typed_at != line_at {
            self.typed_at = line_at;
            self.typed.clear();
            self.typed_known = true;
            self.ghost = None;
        }

        // Ctrl+Shift+E/O/X: split the active pane right/down, close it (dialogs keep their keys).
        if !self.dialog_open() {
            let pane_keys = ctx.input_mut(|i| {
                (
                    i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::E),
                    i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::O),
                    i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::X),
                )
            });
            if pane_keys.0 {
                self.split_pane(crate::panes::Split::Right, ctx);
            }
            if pane_keys.1 {
                self.split_pane(crate::panes::Split::Down, ctx);
            }
            if pane_keys.2 {
                self.close_pane(ctx);
            }
        }

        self.menu_bar(ctx);
        self.tab_bar(ctx);
        // The tab bar can close the last tab (its ✕ or the context menu); lay nothing out then.
        if self.tabs.is_empty() {
            return;
        }
        self.side_bar(ctx);
        self.suggestions(ctx);
        // The dialog is drawn here, not inside `side_bar`: the toolbar `+` must work with the sidebar hidden.
        self.session_editor(ctx);

        let (cell_w, cell_h) = Self::cell_size(ctx, &self.font);
        let (mode, title) = {
            let screen = self.screen();
            (screen.mode(), screen.events().title())
        };
        if !self.tabs[self.active].title_locked
            && title != self.tabs[self.active].title
            && !title.is_empty()
        {
            self.tabs[self.active].title = title.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }

        // Ctrl+Shift+P: command palette (the 526 registry actions).
        if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::P)) {
            self.palette_open = !self.palette_open;
            self.palette_query.clear();
        }

        // Ctrl+Shift+F: toggle the find bar (egui-winit does not translate this combo).
        if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::F)) {
            self.find_open = !self.find_open;
            self.find_focus = self.find_open;
            if !self.find_open {
                self.close_find();
            }
        }

        // Ctrl+Shift+H: label the regex hints (`terminal.hotSpot`-style) for keyboard or click.
        if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::H)) {
            self.hint_mode = !self.hint_mode;
            self.hint_spans.clear();
            if self.hint_mode {
                self.show_status(self.tr(L::HintMode));
            }
        }

        // Settings clipboard/dialog shortcuts: `keymaps.*` from the profile (GUI-editable).
        self.toggle_shortcuts(ctx);

        let modifiers = ctx.input(|i| i.modifiers);
        let events = ctx.input(|i| i.events.clone());
        // Hint mode owns its label keys; a dialog keeps the keyboard even in hint mode.
        let events = if self.hint_mode && !self.dialog_open() {
            self.hint_keys(events)
        } else {
            events
        };
        // Ghost text from history (fish-style): `End`/`Right` on the line takes it. This frame
        // accepts with the text computed last frame, i.e. before any key below was applied.
        if self.dialog_open() {
            self.ghost = None;
        }
        let mut events = events;
        let accepted = self.ghost.is_some() && takes_the_ghost(&events);
        if accepted {
            events.retain(|event| !is_accept_key(event));
        }
        // The completion list is a fleeting hint: any key other than a plain Tab hides it.
        if self.suggestions.is_some() && plain_key_other_than_tab(&events) {
            self.suggestions = None;
        }
        // An open dialog owns the keyboard, not the PTY behind it.
        let dialog_open = self.dialog_open();
        // Shift+arrows extend a text selection (xterm-style) and never reach the PTY.
        let events: Vec<egui::Event> = if dialog_open {
            events
        } else {
            for key in events.iter().filter_map(shift_arrow) {
                self.keyboard_select(key);
            }
            events.into_iter().filter(|e| shift_arrow(e).is_none()).collect()
        };
        // `terminal.altScreen.pasteDialog`: a multi-line paste into a TUI asks before running.
        let ask = self.settings.paste_dialog && mode.contains(TermMode::ALT_SCREEN);
        let (input, copy, confirm) = if dialog_open {
            (Vec::new(), false, None)
        } else if let Some(bytes) = self.complete_tab(&events, mode) {
            (bytes, false, None)
        } else {
            encode_all(
                &events,
                mode,
                modifiers,
                ask,
                self.settings.ctrl_enter_newline,
            )
        };
        let mut input = input;
        if accepted && let Some(tail) = self.ghost.take() {
            input.extend_from_slice(tail.as_bytes());
        }
        if let Some(text) = confirm {
            self.pending_paste = Some(text);
        }

        if copy
            && let Some(text) = self.screen().selection_text()
            && !text.is_empty()
        {
            ctx.copy_text(text);
        }

        if !input.is_empty() {
            // Typing is aimed at the prompt: leave the scrollback so the echo lands on screen.
            self.screen().set_display_offset(0);
            // Follow the line before the bytes leave, so the echo check sees the grid the shell left.
            self.track_line(&input, mode);
            let _ = self.session().write(&input);
        }
        // Recomputed after this frame's keys, so the ghost painted below is never a keystroke old.
        self.ghost = if dialog_open {
            None
        } else {
            self.autosuggest(mode)
        };

        // Answer engine requests (OSC 52/size/color) + apply OSC 52 writes.
        {
            let screen = Arc::clone(&self.tabs[self.active].active().screen);
            let mut writer = SessionWriter(self.session());
            service_engine(&screen, &mut writer);
        }

        if self.find_open {
            self.find_bar(ctx);
        }
        if self.palette_open {
            self.palette(ctx);
        }
        if self.about_open {
            self.about(ctx);
        }
        self.passwords_dialog(ctx);
        self.profiles_dialog(ctx);
        self.settings_dialog(ctx);
        self.paste_dialog(ctx);
        self.upload_dialog(ctx);
        self.download_dialog(ctx);
        self.rename_dialog(ctx);
        self.delete_dialog(ctx);
        self.new_folder_dialog(ctx);
        self.chmod_dialog(ctx);
        self.pane_rename_dialog(ctx);
        self.tab_rename_dialog(ctx);

        self.sync_sysmon();
        // The JS statusbar recomputes every 500 ms (costly); the title follows the active tab.
        if self.status_at.elapsed() >= Duration::from_millis(500) {
            self.refresh_status();
        }
        // The shell appends to its history file as commands run; reload while it is read.
        let history_open = self.sidebar_open && self.sidebar_mode == SidebarMode::History;
        let typing = !self.typed.is_empty();
        if (history_open && self.history_at.elapsed() >= Duration::from_secs(1))
            || (typing && self.history_at.elapsed() >= Duration::from_secs(2))
        {
            self.load_history();
        }
        self.status_bar(ctx);

        self.terminal_body(ctx, cell_w, cell_h, mode);
        self.window_resize_zones(ctx);

        // Output wakes the UI at once (`session::feed`); the tick below only serves the cursor
        // blink and the 500 ms statusbar, so an idle window stops burning frames. A drag or a
        // running SFTP transfer needs frames too (autoscroll and progress move without input).
        let busy = ctx.input(|i| i.pointer.any_down())
            || self
                .tabs
                .iter()
                .any(|tab| tab.queue.as_ref().is_some_and(|queue| queue.active() > 0));
        let tick = if busy {
            16
        } else if self.settings.caret_blink {
            250
        } else {
            500
        };
        ctx.request_repaint_after(Duration::from_millis(tick));
    }
}

/// Width of the invisible border that starts a native resize; stays under the 6px panel margin.
const RESIZE_BORDER: f32 = 5.0;

/// Area kosong di toolbar = "title bar"; pakai `drag_started`, lalu bersihkan state drag karena release di-ambil OS.
fn window_move(ui: &mut egui::Ui, rect: Rect) {
    let response = ui.interact(
        rect,
        ui.id().with("neoterm_window_move"),
        egui::Sense::click_and_drag(),
    );
    let ctx = ui.ctx().clone();
    if response.double_clicked() {
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        return;
    }
    if response.drag_started_by(egui::PointerButton::Primary) {
        ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        ctx.stop_dragging();
    }
}

/// Daftarkan baris bar sebagai pegangan drag; panggil pertama di panel supaya widget sesudahnya di atas.
fn drag_strip(ui: &mut egui::Ui, row_height: f32) {
    let max = ui.max_rect();
    let band = Rect::from_min_size(
        max.min - Vec2::splat(PANEL_PAD),
        Vec2::new(max.width() + PANEL_PAD * 2.0, row_height + PANEL_PAD * 2.0),
    );
    // Tepi jendela dikecualikan agar zona resize tetap berfungsi.
    let band = band.intersect(ui.ctx().content_rect().shrink(RESIZE_BORDER));
    if band.is_positive() {
        window_move(ui, band);
    }
}

impl TermApp {
    /// Frameless windows lose the OS resize border; re-add one within `RESIZE_BORDER` of an edge.
    fn window_resize_zones(&mut self, ctx: &egui::Context) {
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        if maximized || self.fullscreen {
            return;
        }
        let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
            return;
        };
        // An in-progress widget drag (the edge scrollbar) keeps the pointer; bare chrome resizes.
        if ctx.interaction_snapshot(|s| s.dragged.is_some()) {
            return;
        }
        let rect = ctx.content_rect();
        let (left, right) = (
            pos.x - rect.left() <= RESIZE_BORDER,
            rect.right() - pos.x <= RESIZE_BORDER,
        );
        let (top, bottom) = (
            pos.y - rect.top() <= RESIZE_BORDER,
            rect.bottom() - pos.y <= RESIZE_BORDER,
        );
        use egui::ResizeDirection as Dir;
        let (direction, cursor) = match (top, bottom, left, right) {
            (true, _, true, _) => (Dir::NorthWest, egui::CursorIcon::ResizeNwSe),
            (true, _, _, true) => (Dir::NorthEast, egui::CursorIcon::ResizeNeSw),
            (_, true, true, _) => (Dir::SouthWest, egui::CursorIcon::ResizeNeSw),
            (_, true, _, true) => (Dir::SouthEast, egui::CursorIcon::ResizeNwSe),
            (true, _, _, _) => (Dir::North, egui::CursorIcon::ResizeVertical),
            (_, true, _, _) => (Dir::South, egui::CursorIcon::ResizeVertical),
            (_, _, true, _) => (Dir::West, egui::CursorIcon::ResizeHorizontal),
            (_, _, _, true) => (Dir::East, egui::CursorIcon::ResizeHorizontal),
            _ => return,
        };
        ctx.set_cursor_icon(cursor);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
        }
    }
}

impl TermApp {
    /// Terminal body: resize every pane, paint the grids + headers, then route input.
    fn terminal_body(&mut self, ctx: &egui::Context, cell_w: f32, cell_h: f32, mode: TermMode) {
        // `CentralPanel` shows into exactly this rect, and `Mux.*` needs it before its own frame.
        let area = ctx.available_rect();
        self.pane_area = area;
        let rects = self.tabs[self.active].panes.rects(area);

        // Shells first: a pane that shrank must tell its PTY before the next paint.
        for (id, rect) in &rects {
            let grid = pane_grid(*rect);
            let columns = ((grid.width() / cell_w).floor() as usize).max(2) as u16;
            let rows = ((grid.height() / cell_h).floor() as usize).max(1) as u16;
            let Some(view) = self.tabs[self.active].view_mut(*id) else {
                continue;
            };
            let stale = {
                let screen = view.screen.lock().unwrap();
                screen.columns() != columns as usize || screen.screen_lines() != rows as usize
            };
            if stale {
                let _ = view.session.resize(columns, rows);
            }
        }

        let mut split: Option<crate::panes::Split> = None;
        let mut close: Option<usize> = None;
        let mut ratios: Vec<(usize, f32)> = Vec::new();
        let palette_bg = self.palette.bg;

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(palette_bg))
            .show(ctx, |ui| {
                let focused = self.tabs[self.active].active_pane;
                // Arc clones keep the borrow of `tab` short: `pointer` needs `&mut self`.
                let screens: Vec<(usize, Rect, Arc<Mutex<Screen>>)> = rects
                    .iter()
                    .filter_map(|(id, rect)| {
                        let view = self.tabs[self.active].view(*id)?;
                        Some((*id, *rect, Arc::clone(&view.screen)))
                    })
                    .collect();
                // Any pane takes the keyboard on click, not just the focused one.
                for (id, rect) in &rects {
                    let hit = ui.interact(
                        pane_grid(*rect),
                        ui.id().with(("pane", *id)),
                        egui::Sense::click(),
                    );
                    if hit.clicked() {
                        self.tabs[self.active].active_pane = *id;
                    }
                }
                for (id, rect, screen) in &screens {
                    let grid = pane_grid(*rect);
                    let mut guard = screen.lock().unwrap();
                    let spans = if self.hint_mode {
                        guard.hint_spans(&self.hints.patterns())
                    } else {
                        Vec::new()
                    };
                    if *id == focused {
                        self.hint_spans = spans.clone();
                    }
                    let ghost = self.ghost.clone();
                    self.paint(ui, *rect, grid, cell_w, cell_h, &guard, *id == focused, &spans, ghost);
                    drop(guard);
                    let (cwd, git) = self.tabs[self.active].cwd_and_branch(*id);
                    Self::pane_header(
                        ui,
                        *rect,
                        &self.tabs[self.active],
                        *id,
                        focused,
                        self.lang,
                        &cwd,
                        git.as_deref(),
                        &mut split,
                        &mut close,
                    );
                }
                ratios = self.tabs[self.active]
                    .panes
                    .dividers(area)
                    .iter()
                    .filter_map(|divider| divider_drag(ui, divider))
                    .collect();
                // Input goes to the focused pane only; the other panes stay live but silent.
                if !self.dialog_open()
                    && let Some((_, rect)) = rects.iter().find(|(id, _)| *id == focused)
                {
                    let grid = pane_grid(*rect);
                    self.pointer(ui, focused, *rect, grid, cell_w, cell_h, mode);
                }
            });

        for (index, ratio) in ratios {
            self.tabs[self.active].panes.set_ratio(index, ratio);
        }
        if let Some(id) = close {
            self.tabs[self.active].active_pane = id;
            self.close_pane(ctx);
            return;
        }
        if let Some(side) = split {
            self.split_pane(side, ctx);
        }
    }
}

/// Grid area of a pane: below the header, minus the scrollbar strip on the right.
fn pane_grid(rect: Rect) -> Rect {
    Rect::from_min_max(
        rect.min + Vec2::new(0.0, HEADER_HEIGHT),
        Pos2::new((rect.max.x - SCROLLBAR_WIDTH).max(rect.min.x), rect.max.y),
    )
}

impl TermApp {
    /// One pane header: directory (cwd), branch, focus underline, and the split/close buttons.
    #[allow(clippy::too_many_arguments)]
    fn pane_header(
        ui: &mut egui::Ui,
        rect: Rect,
        tab: &Tab,
        id: usize,
        focused: usize,
        lang: Lang,
        dir: &str,
        git: Option<&str>,
        split: &mut Option<crate::panes::Split>,
        close: &mut Option<usize>,
    ) {
        let bar = Rect::from_min_size(rect.min, Vec2::new(rect.width(), HEADER_HEIGHT));
        let pane = tab.panes.panes().iter().find(|pane| pane.id == id);
        // The shell's cwd reads better than the pane title; fall back before the first OSC 7.
        let title = if dir.is_empty() {
            pane.map(|pane| pane.title.clone()).unwrap_or_default()
        } else {
            dir.to_owned()
        };
        let color = pane.and_then(|pane| pane.color).map_or_else(
            || ui.visuals().weak_text_color(),
            |(r, g, b)| Color32::from_rgb(r, g, b),
        );
        let font = FontId::proportional(11.0);
        let dir = short_path(&title);
        let galley = ui
            .painter()
            .layout_no_wrap(dir.clone(), font.clone(), color);
        let mut head_x = bar.min.x + 4.0;
        head_x += galley.size().x;
        ui.painter()
            .galley(Pos2::new(bar.min.x + 4.0, bar.min.y), galley, color);
        // Git branch after the directory, so the header reads `~/P/neoterm (nightly)`.
        if let Some(branch) = git {
            let galley = ui
                .painter()
                .layout_no_wrap(format!("({branch})"), font, color);
            ui.painter()
                .galley(Pos2::new(head_x + 6.0, bar.min.y), galley, color);
        }
        if id == focused {
            ui.painter().line_segment(
                [bar.left_bottom(), bar.right_bottom()],
                Stroke::new(1.0, ui.visuals().selection.bg_fill),
            );
        }

        let mut x = bar.max.x;
        let mut slot = |ui: &mut egui::Ui, icon: Icon| {
            x -= HEADER_HEIGHT;
            let hit = Rect::from_min_size(Pos2::new(x, bar.min.y), Vec2::splat(HEADER_HEIGHT));
            let response =
                ui.interact(hit, ui.id().with((id, icon as usize)), egui::Sense::click());
            let tint = if response.hovered() {
                ui.visuals().strong_text_color()
            } else {
                ui.visuals().weak_text_color()
            };
            icon.paint(ui.painter(), hit, tint, 10.0);
            response
        };
        // Drawn right to left, so close sits at the pane's right edge.
        if slot(ui, Icon::Close)
            .on_hover_text(t(lang, L::ClosePane))
            .clicked()
        {
            *close = Some(id);
        }
        if slot(ui, Icon::SplitHorizontal)
            .on_hover_text(t(lang, L::SplitDown))
            .clicked()
        {
            *split = Some(crate::panes::Split::Down);
        }
        if slot(ui, Icon::SplitVertical)
            .on_hover_text(t(lang, L::SplitRight))
            .clicked()
        {
            *split = Some(crate::panes::Split::Right);
        }
    }
}

/// Draggable divider: the new ratio for its branch while the drag is live.
fn divider_drag(ui: &mut egui::Ui, divider: &crate::panes::Divider) -> Option<(usize, f32)> {
    let gap = crate::panes::GAP;
    let rect = if divider.side_by_side {
        Rect::from_min_max(
            Pos2::new(divider.pos - gap, divider.start),
            Pos2::new(divider.pos + gap, divider.end),
        )
    } else {
        Rect::from_min_max(
            Pos2::new(divider.start, divider.pos - gap),
            Pos2::new(divider.end, divider.pos + gap),
        )
    };
    let response = ui.interact(
        rect,
        ui.id().with(("divider", divider.index)),
        egui::Sense::click_and_drag(),
    );
    if response.hovered() || response.dragged() {
        let cursor = if divider.side_by_side {
            egui::CursorIcon::ResizeHorizontal
        } else {
            egui::CursorIcon::ResizeVertical
        };
        ui.ctx().set_cursor_icon(cursor);
    }
    if !response.dragged() {
        return None;
    }
    let pointer = response.interact_pointer_pos()?;
    let span = (divider.end - divider.start).max(1.0);
    let along = if divider.side_by_side {
        pointer.x
    } else {
        pointer.y
    };
    Some((
        divider.index,
        ((along - divider.start) / span).clamp(0.05, 0.95),
    ))
}

impl TermApp {
    /// Keep the terminal grid focused so `Tab`/arrows go to the PTY, not to widget focus.
    fn claim_terminal_focus(&self, ui: &egui::Ui, grid: egui::Id) {
        if self.dialog_open() {
            return;
        }
        ui.memory_mut(|memory| {
            // `request_focus` resets the filter, so it must run before the lock below.
            memory.request_focus(grid);
            memory.set_focus_lock_filter(
                grid,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
        });
    }

    /// Follow the bytes going to the shell, so the ghost text knows what is already typed.
    fn track_line(&mut self, input: &[u8], mode: TermMode) {
        if mode.contains(TermMode::ALT_SCREEN) {
            self.typed.clear();
            self.typed_known = false;
            return;
        }
        let Some(line) = follow_line(&mut self.typed, &mut self.typed_known, input) else {
            return;
        };
        if line.trim().is_empty() || !self.echoed(&line) {
            return;
        }
        self.submitted_history.push(line);
        if self.submitted_history.len() > SUBMITTED_KEEP {
            self.submitted_history.remove(0);
        }
    }

    /// Did the shell echo the line? A password prompt turns echo off, and those lines are not kept.
    fn echoed(&self, line: &str) -> bool {
        let screen = self.screen();
        let (row, _) = screen.cursor();
        row >= 0 && screen.row_text(row as usize).contains(line)
    }

    /// Fish-style ghost text: the newest known command that extends the line typed so far.
    fn autosuggest(&self, mode: TermMode) -> Option<String> {
        if self.protocol != "Shell" || mode.contains(TermMode::ALT_SCREEN) || !self.typed_known {
            return None;
        }
        // ponytail: newest 2000 history lines only; a longer file needs an index, not a scan.
        let lines = self
            .submitted_history
            .iter()
            .rev()
            .chain(self.history.iter().rev().take(2000))
            .map(String::as_str);
        ghost_text(lines, &self.typed)
    }

    /// App-side completion for a plain `Tab` on a local shell: send the folders that match the
    /// token at the caret (a unique one gets a trailing `/`) and list the names when several
    /// match. `None` = let the shell do it (remote/alt-screen, no match), so bash's own Tab works.
    fn complete_tab(&mut self, events: &[egui::Event], mode: TermMode) -> Option<Vec<u8>> {
        if self.protocol != "Shell" || mode.contains(TermMode::ALT_SCREEN) || !plain_tab(events) {
            return None;
        }
        let cwd = self.screen().events().cwd();
        if cwd.is_empty() {
            return None;
        }
        let line = {
            let screen = self.screen();
            let (row, _) = screen.cursor();
            (row >= 0)
                .then(|| screen.row_text(row as usize))
                .unwrap_or_default()
        };
        let col = line.chars().count();
        let (_, token) = word_before_cursor(&line, col);
        let (bytes, names) = completion(&token, &cwd);
        let names = names.map(|names| names.into_iter().take(8).collect::<Vec<_>>());
        match (bytes, names) {
            // Unique match (or a shared prefix) ready to send; list the names when several match.
            (Some(bytes), names) => {
                self.suggestions = names;
                Some(bytes)
            }
            // Several matches but nothing new to type: eat the Tab and just open the list.
            (None, Some(names)) => {
                self.suggestions = Some(names);
                Some(Vec::new())
            }
            // Nothing matches: hand the key back to the shell.
            (None, None) => None,
        }
    }

    /// Popup under the caret listing the folders an ambiguous `Tab` matched (like readline).
    fn suggestions(&mut self, ctx: &egui::Context) {
        let Some(names) = &self.suggestions else {
            return;
        };
        let (cell_w, cell_h) = Self::cell_size(ctx, &self.font);
        let (row, col) = self.screen().cursor();
        let grid = pane_grid(self.pane_area);
        // Keep the popup on screen; `min` before `max` so a narrow pane cannot invert the clamp.
        let x = (grid.min.x + col as f32 * cell_w)
            .min(grid.max.x - 160.0)
            .max(grid.min.x);
        let pos = Pos2::new(x, grid.min.y + (row.max(0) + 1) as f32 * cell_h);
        let fill = self.palette.chrome();
        let frame = egui::Frame::NONE
            .fill(fill)
            .stroke(Stroke::new(1.0, self.palette.chrome_strong()))
            .corner_radius(4)
            .inner_margin(egui::Margin::symmetric(8, 4));
        egui::Area::new(egui::Id::new("neoterm_completion"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .constrain_to(self.pane_area)
            .show(ctx, |ui| {
                frame.show(ui, |ui| {
                    for name in names {
                        ui.label(egui::RichText::new(name).font(self.font.clone()));
                    }
                });
            });
    }

    /// Draw one pane's grid; `focused` = the pane owning the keyboard (cursor + find mark).
    #[allow(clippy::too_many_arguments)]
    fn paint(
        &self,
        ui: &egui::Ui,
        area: Rect,
        grid: Rect,
        cell_w: f32,
        cell_h: f32,
        screen: &Screen,
        focused: bool,
        spans: &[(usize, usize, usize, usize)],
        ghost: Option<String>,
    ) {
        let rect = grid;
        let painter = ui.painter();
        let columns = screen.columns();

        for row in 0..screen.screen_lines() {
            let y = rect.min.y + row as f32 * cell_h;
            let mut col = 0;
            while col < columns {
                let cell = screen.cell(row, col);
                if cell
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    col += 1;
                    continue;
                }
                let style = self.style(&cell);
                let start = col;
                let mut text = String::new();
                while col < columns {
                    let cell = screen.cell(row, col);
                    if cell
                        .flags
                        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                    {
                        break;
                    }
                    if self.style(&cell) != style {
                        break;
                    }
                    text.push(cell.c);
                    col += 1;
                }

                let x = rect.min.x + start as f32 * cell_w;
                let width = (col - start) as f32 * cell_w;
                let pos = Pos2::new(x, y);
                if style.bg != self.palette.bg {
                    painter.rect_filled(
                        Rect::from_min_size(pos, Vec2::new(width, cell_h)),
                        0.0,
                        style.bg,
                    );
                }
                if !text.trim().is_empty() {
                    painter.text(pos, Align2::LEFT_TOP, &text, self.font.clone(), style.fg);
                }
                if style.underline || style.strike {
                    let line_y = if style.strike {
                        y + cell_h * 0.5
                    } else {
                        y + cell_h - 1.0
                    };
                    painter.line_segment(
                        [Pos2::new(x, line_y), Pos2::new(x + width, line_y)],
                        Stroke::new(1.0, style.fg),
                    );
                }
            }
        }

        // Selection and find matches are drawn over the text, not by changing cell colors.
        let lines = screen.screen_lines();
        if let Some(range) = screen.selection_rows() {
            Self::highlight(
                painter,
                grid,
                cell_w,
                cell_h,
                columns,
                lines,
                range,
                selection_color(),
            );
        }
        if focused && let Some(range) = self.find_range {
            Self::highlight(
                painter,
                grid,
                cell_w,
                cell_h,
                columns,
                lines,
                range,
                find_color(),
            );
        }

        // Regex hints: a box per match plus the label that activates it from the keyboard.
        let accent = accent_color();
        for (index, &(_, row, start, end)) in spans.iter().enumerate() {
            let min = Pos2::new(
                grid.min.x + start as f32 * cell_w,
                grid.min.y + row as f32 * cell_h,
            );
            let rect = Rect::from_min_size(
                min,
                Vec2::new((end + 1 - start) as f32 * cell_w, cell_h),
            );
            painter.rect_stroke(rect, 2.0, Stroke::new(1.0, accent), egui::StrokeKind::Inside);
            // Labels only in the pane that owns the keyboard: its spans are the ones the keys run.
            if focused && let Some(label) = hint_label(index) {
                // The tag takes the cell before the match (usually a space), so no character of
                // the match is hidden; a match at column 0 overlaps its own first cell instead.
                let at = if start > 0 { start - 1 } else { start };
                let tag = Rect::from_min_size(
                    Pos2::new(grid.min.x + at as f32 * cell_w, min.y),
                    Vec2::new(cell_w.max(9.0), cell_h),
                );
                painter.rect_filled(tag, 2.0, accent);
                painter.text(
                    tag.center(),
                    Align2::CENTER_CENTER,
                    label,
                    FontId::monospace(cell_h * 0.6),
                    self.palette.bg,
                );
            }
        }

        // Scrollbar: only when there is scrollback (the alt screen has none).
        if !screen.alt_screen() && screen.history_size() > 0 {
            let track = Rect::from_min_max(
                Pos2::new(area.max.x - SCROLLBAR_WIDTH, area.min.y),
                area.max,
            );
            painter.rect_filled(track, 0.0, self.palette.chrome());
            let history = screen.history_size() as f32;
            let rows = lines as f32;
            let height = (track.height() * rows / (rows + history)).max(24.0);
            let frac = 1.0 - screen.display_offset() as f32 / history;
            let top = track.min.y + (track.height() - height) * frac;
            painter.rect_filled(
                Rect::from_min_size(
                    Pos2::new(track.min.x + 1.0, top),
                    Vec2::new(SCROLLBAR_WIDTH - 2.0, height),
                ),
                2.0,
                self.palette.chrome_strong(),
            );
        }

        let (cursor_row, cursor_col) = screen.cursor();
        // Ghost text: dim, right after the caret, only when it fits on the line (`End` takes it).
        if focused
            && let Some(tail) = ghost
            && cursor_row >= 0
            && (cursor_row as usize) < lines
            && cursor_col + tail.chars().count() < columns
        {
            painter.text(
                Pos2::new(
                    rect.min.x + cursor_col as f32 * cell_w,
                    rect.min.y + cursor_row as f32 * cell_h,
                ),
                Align2::LEFT_TOP,
                tail,
                self.font.clone(),
                blend(self.palette.bg, self.palette.fg, 0.4),
            );
        }
        if cursor_row >= 0
            && (cursor_row as usize) < screen.screen_lines()
            && screen.mode().contains(TermMode::SHOW_CURSOR)
        {
            // Blink from the same clock egui uses for its own text cursor.
            let visible = !self.settings.caret_blink || (ui.input(|i| i.time) * 2.0).fract() < 0.5;
            if visible {
                let pos = Pos2::new(
                    rect.min.x + cursor_col as f32 * cell_w,
                    rect.min.y + cursor_row as f32 * cell_h,
                );
                painter.rect_filled(
                    Rect::from_min_size(pos, Vec2::new(CURSOR_WIDTH, cell_h)),
                    0.0,
                    self.palette.cursor,
                );
            }
        }
    }

    /// Highlight box for a viewport range (start-end row/col), end inclusive.
    #[allow(clippy::too_many_arguments)]
    fn highlight(
        painter: &egui::Painter,
        grid: Rect,
        cell_w: f32,
        cell_h: f32,
        columns: usize,
        screen_lines: usize,
        range: (i32, usize, i32, usize),
        color: Color32,
    ) {
        let (first, start_col, last, end_col) = range;
        let last = last.min(screen_lines as i32 - 1);
        for row in first.max(0)..=last {
            let start = if row == first { start_col } else { 0 };
            let end = if row == last {
                end_col.min(columns - 1)
            } else {
                columns - 1
            };
            let min = Pos2::new(
                grid.min.x + start as f32 * cell_w,
                grid.min.y + row as f32 * cell_h,
            );
            let size = Vec2::new(end.saturating_sub(start) as f32 * cell_w + cell_w, cell_h);
            painter.rect_filled(Rect::from_min_size(min, size), 0.0, color);
        }
    }

    /// Find bar: Enter = next, Shift+Enter = previous, Esc = close (regex).
    fn find_bar(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let chrome = self.palette.chrome();
        egui::TopBottomPanel::top("find")
            .frame(egui::Frame::NONE.fill(chrome).inner_margin(PANEL_PAD))
            .show(ctx, |ui| {
                let (changed, next, previous, escape) = ui
                    .horizontal(|ui| {
                        ui.label(t(lang, L::FindLabel));
                        let text = ui.add(
                            egui::TextEdit::singleline(&mut self.query)
                                .hint_text(t(lang, L::FindHint))
                                .desired_width(240.0),
                        );
                        if self.find_focus {
                            text.request_focus();
                            self.find_focus = false;
                        }
                        let keys = ui.input_mut(|i| {
                            (
                                i.consume_key(Modifiers::NONE, Key::Enter),
                                i.consume_key(Modifiers::SHIFT, Key::Enter),
                                i.consume_key(Modifiers::NONE, Key::Escape),
                            )
                        });
                        (text.changed(), keys.0, keys.1, keys.2)
                    })
                    .inner;

                if escape {
                    self.close_find();
                    self.find_open = false;
                } else if next || previous {
                    self.find(next);
                } else if changed {
                    self.find(true);
                }
                if let Some(error) = &self.find_error {
                    ui.label(egui::RichText::new(error).color(Color32::LIGHT_RED));
                }
            });
    }

    fn find(&mut self, forward: bool) {
        let query = self.query.clone();
        // Drop the guard first: `find_error`/`find_range` are changed below.
        let found = { self.screen().find(&query, forward) };
        match found {
            Ok(range) => {
                self.find_error = None;
                self.find_range = range;
            }
            Err(error) => {
                self.find_error = Some(error);
                self.find_range = None;
            }
        }
    }

    fn close_find(&mut self) {
        self.query.clear();
        self.find_error = None;
        self.find_range = None;
        self.screen().clear_search();
    }

    /// Mouse: scrollbar, reporting to the PTY (when the program asks), or local selection.
    #[allow(clippy::too_many_arguments)]
    fn pointer(
        &mut self,
        ui: &egui::Ui,
        pane: usize,
        area: Rect,
        grid: Rect,
        cell_w: f32,
        cell_h: f32,
        mode: TermMode,
    ) {
        // Scrollbar first: interaction in the right strip must not become a selection.
        if !mode.contains(TermMode::ALT_SCREEN) {
            let history = self.screen().history_size();
            if history > 0 {
                let track = Rect::from_min_max(
                    Pos2::new(area.max.x - SCROLLBAR_WIDTH, area.min.y),
                    area.max,
                );
                let grab = ui.interact(
                    track,
                    ui.id().with(("scrollbar", pane)),
                    egui::Sense::click_and_drag(),
                );
                if (grab.clicked() || grab.dragged())
                    && let Some(pos) = grab.interact_pointer_pos()
                {
                    let offset = offset_from_y(pos.y, track, history);
                    self.screen().set_display_offset(offset);
                }
                if grab.hovered() || grab.dragged() {
                    return;
                }
            }
        }

        let response = ui.interact(
            grid,
            ui.id().with(("grid", pane)),
            egui::Sense::click_and_drag(),
        );
        // A click (or drag start) moves the keyboard to this pane; `select_pane` does it by key.
        if response.clicked() || response.dragged() {
            self.tabs[self.active].active_pane = pane;
            // A mouse selection replaces any keyboard one, so drop the stale anchor.
            self.tabs[self.active].active_mut().keyboard_sel = None;
        }
        // The terminal owns the keyboard.
        self.claim_terminal_focus(ui, response.id);
        let (columns, rows) = {
            let screen = self.screen();
            (screen.columns(), screen.screen_lines())
        };
        let cell = |pos: Pos2| {
            let col = ((pos.x - grid.min.x) / cell_w).floor().max(0.0) as usize;
            let row = ((pos.y - grid.min.y) / cell_h).floor().max(0.0) as usize;
            (row.min(rows - 1), col.min(columns - 1))
        };
        let (mut row, mut col) = (0, 0);
        if let Some(pos) = response
            .hover_pos()
            .or_else(|| response.interact_pointer_pos())
        {
            (row, col) = cell(pos);
        }

        let scroll = ui.input(|i| i.raw_scroll_delta.y);
        // Wheel only counts over this pane: the sidebar's ScrollArea would otherwise drag
        // the terminal's scrollback along with it.
        let over_pane = ui
            .input(|i| i.pointer.hover_pos())
            .is_some_and(|pos| area.contains(pos));
        // Ctrl+wheel zooms; plain wheel still scrolls the grid.
        let ctrl = ui.input(|i| i.modifiers.ctrl);
        if ctrl && scroll != 0.0 {
            if let Some(next) = zoom_from_scroll(scroll, self.zoom) {
                self.set_zoom(ui.ctx(), next);
            }
        } else if scroll != 0.0 && over_pane {
            // `window.mouseWheelScrollLines`: wheel notches per cell (`cell_h` stays the divisor).
            let lines = (scroll / cell_h * self.settings.wheel_lines).round() as i32;
            let lines = if lines == 0 {
                scroll.signum() as i32
            } else {
                lines
            };
            if mode.intersects(TermMode::MOUSE_MODE) {
                let button = if lines > 0 { 64 } else { 65 };
                for _ in 0..lines.unsigned_abs() {
                    let bytes = mouse_bytes(mode, button, col, row, true);
                    let _ = self.session().write(&bytes);
                }
            } else if mode.contains(TermMode::ALT_SCREEN) {
                // Alt screen without mouse reporting: the wheel becomes arrow keys.
                let seq: &[u8] = if lines > 0 { b"\x1b[A" } else { b"\x1b[B" };
                let mut bytes = Vec::new();
                for _ in 0..lines.unsigned_abs() {
                    bytes.extend_from_slice(seq);
                }
                let _ = self.session().write(&bytes);
            } else {
                self.screen().scroll(lines);
            }
        }

        if mode.intersects(TermMode::MOUSE_MODE) {
            let mut bytes = Vec::new();
            let delta = ui.input(|i| i.pointer.delta());
            for (button, code) in [
                (egui::PointerButton::Primary, 0u8),
                (egui::PointerButton::Middle, 1),
                (egui::PointerButton::Secondary, 2),
            ] {
                let (pressed, released, down) = ui.input(|i| {
                    (
                        i.pointer.button_pressed(button),
                        i.pointer.button_released(button),
                        i.pointer.button_down(button),
                    )
                });
                if pressed {
                    bytes.extend(mouse_bytes(mode, code, col, row, true));
                }
                // Drag = motion with the button held (code 32 + button).
                if down
                    && delta != Vec2::ZERO
                    && mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION)
                {
                    bytes.extend(mouse_bytes(mode, 32 + code, col, row, true));
                }
                if released {
                    bytes.extend(mouse_bytes(mode, code, col, row, false));
                }
            }
            if !bytes.is_empty() {
                let _ = self.session().write(&bytes);
            }
            return;
        }

        // OSC 8 hyperlink: Ctrl+click opens the browser (ponytail: no plain-URL sniffing).
        let link = self.screen().cell(row, col).hyperlink();
        let mut opened_link = false;
        if let Some(link) = &link
            && self.settings.ctrl_click_link
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            response.clone().on_hover_text(link.uri());
            if response.clicked() && ui.input(|i| i.modifiers.ctrl) {
                open_link(link.uri());
                opened_link = true;
            }
        }

        // Regex hints (`data/hints.json`): Ctrl+hover shows the match, Ctrl+click opens or copies it.
        let mut activated = opened_link;
        if !activated
            && self.settings.ctrl_click_link
            && !self.hints.is_empty()
            && ui.input(|i| i.modifiers.ctrl)
        {
            let mut screen = self.screen();
            let hit = screen.hint_at(row, col, &self.hints.patterns());
            let text = hit.map(|(rule, start, end)| (rule, screen.span_text(row, start, end)));
            drop(screen);
            if let Some((rule, text)) = text.filter(|(_, text)| !text.is_empty()) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                response.clone().on_hover_text(text.clone());
                if response.clicked() {
                    self.activate_hint(rule, &text);
                    activated = true;
                }
            }
        }

        // Middle click = paste the X11 primary selection (when the program does not use the mouse).
        if !mode.intersects(TermMode::MOUSE_MODE)
            && self.settings.middle_paste
            && response.clicked_by(egui::PointerButton::Middle)
        {
            let primary = clipboard_read(true);
            if !primary.is_empty() {
                let _ = self.session().write(&paste_bytes(&primary, mode));
            }
            return;
        }

        // Right click pastes the clipboard, like other terminals.
        if !mode.intersects(TermMode::MOUSE_MODE) && response.secondary_clicked() {
            let text = clipboard_read(false);
            self.paste_text(&text, mode);
            return;
        }

        // Shift+drag extends the existing selection instead of starting a new one.
        let shift = ui.input(|i| i.modifiers.shift);
        let extending = shift && self.screen().has_selection();
        if response.drag_started() && !extending {
            if let Some(pos) = response.interact_pointer_pos() {
                let (row, col) = cell(pos);
                self.screen()
                    .selection_start(row, col, SelectionType::Simple);
            }
        } else if response.dragged() {
            if let Some(pos) = response.interact_pointer_pos() {
                let (row, col) = cell(pos);
                let mut screen = self.screen();
                // Autoscroll: a pointer outside the grid shifts the viewport one line per frame.
                if pos.y < grid.min.y {
                    screen.scroll(1);
                } else if pos.y > grid.max.y {
                    screen.scroll(-1);
                }
                screen.selection_update(row, col);
            }
        } else if response.drag_stopped() {
            self.copy_selection();
        } else if response.triple_clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let (row, _) = cell(pos);
                self.screen().selection_start(row, 0, SelectionType::Lines);
            }
            self.copy_selection();
        } else if response.double_clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let (row, col) = cell(pos);
                self.screen()
                    .selection_start(row, col, SelectionType::Semantic);
            }
            self.copy_selection();
        } else if response.clicked() && !activated {
            self.screen().selection_clear();
        }
    }

    fn style(&self, cell: &Cell) -> Style {
        let mut fg = self.color(cell.fg);
        let mut bg = self.color(cell.bg);
        if cell.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        if cell.flags.contains(Flags::HIDDEN) {
            fg = bg;
        }
        if cell.flags.contains(Flags::DIM) {
            fg = fg.gamma_multiply(0.6);
        }
        Style {
            fg,
            bg,
            underline: cell.flags.intersects(Flags::ALL_UNDERLINES),
            strike: cell.flags.contains(Flags::STRIKEOUT),
        }
    }

    fn color(&self, color: Color) -> Color32 {
        match color {
            Color::Named(name) => self.named(name),
            Color::Spec(rgb) => Color32::from_rgb(rgb.r, rgb.g, rgb.b),
            Color::Indexed(index) => self.indexed(index),
        }
    }

    fn named(&self, name: NamedColor) -> Color32 {
        use NamedColor::*;
        let index = match name {
            Black | DimBlack => 0,
            Red | DimRed => 1,
            Green | DimGreen => 2,
            Yellow | DimYellow => 3,
            Blue | DimBlue => 4,
            Magenta | DimMagenta => 5,
            Cyan | DimCyan => 6,
            White | DimWhite => 7,
            BrightBlack => 8,
            BrightRed => 9,
            BrightGreen => 10,
            BrightYellow => 11,
            BrightBlue => 12,
            BrightMagenta => 13,
            BrightCyan => 14,
            BrightWhite => 15,
            Cursor => return self.palette.cursor,

            Background => return self.palette.bg,
            _ => return self.palette.fg,
        };
        self.palette.ansi[index]
    }

    /// 16 ANSI, then the 6x6x6 color cube, then 24 grays (xterm).
    fn indexed(&self, index: u8) -> Color32 {
        match index {
            0..=15 => self.palette.ansi[index as usize],
            16..=231 => {
                let i = index - 16;
                let step = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
                Color32::from_rgb(step(i / 36), step((i % 36) / 6), step(i % 6))
            }
            _ => {
                let v = 8 + (index - 232) * 10;
                Color32::from_rgb(v, v, v)
            }
        }
    }
}

/// PTY bytes for one frame of events; `ask` = the paste awaiting an alt-screen confirmation,
/// `newline` = `terminal.ctrlEnterNewline`.
fn encode_all(
    events: &[egui::Event],
    mode: TermMode,
    modifiers: Modifiers,
    ask: bool,
    newline: bool,
) -> (Vec<u8>, bool, Option<String>) {
    let mut bytes = Vec::new();
    let mut copy = false;
    let mut confirm = None;
    for event in events {
        match event {
            // Ctrl+Enter keeps the line open instead of running it; TUIs keep plain Enter.
            egui::Event::Key {
                key: Key::Enter,
                pressed: true,
                modifiers: press,
                ..
            } if newline && press.ctrl && !press.alt && !mode.contains(TermMode::ALT_SCREEN) => {
                bytes.extend_from_slice(&newline_bytes(mode));
            }
            egui::Event::Copy if !modifiers.shift => bytes.extend_from_slice(b"\x03"),
            egui::Event::Cut if !modifiers.shift => bytes.extend_from_slice(b"\x18"),
            egui::Event::Copy | egui::Event::Cut => copy = true,
            // `terminal.altScreen.pasteDialog`: ask before a pasted block runs in a TUI.
            egui::Event::Paste(text) if ask && text.contains('\n') => {
                confirm = Some(text.clone());
            }
            egui::Event::Paste(text) if modifiers.shift => {
                bytes.extend_from_slice(&paste_bytes(text, mode));
            }
            egui::Event::Paste(_) => bytes.push(0x16),
            event => bytes.extend(encode(event, mode)),
        }
    }
    (bytes, copy, confirm)
}

/// One newline a shell keeps in its edit buffer: a bracketed paste is not run by bash/fish/zsh,
/// and without that mode readline/zle quoted-insert (`Ctrl+V`) takes the LF literally.
/// ponytail: shells other than bash/fish/zsh get those two control bytes as-is; a per-shell
/// table is the upgrade if a user hits one.
fn newline_bytes(mode: TermMode) -> Vec<u8> {
    if mode.contains(TermMode::BRACKETED_PASTE) {
        paste_bytes("\n", mode)
    } else {
        b"\x16\n".to_vec()
    }
}

/// Paste bytes; a program with bracketed paste gets the `ESC[200~/201~` wrapper.
fn paste_bytes(text: &str, mode: TermMode) -> Vec<u8> {
    let mut bytes = Vec::new();
    if mode.contains(TermMode::BRACKETED_PASTE) {
        bytes.extend_from_slice(b"\x1b[200~");
        bytes.extend_from_slice(text.as_bytes());
        bytes.extend_from_slice(b"\x1b[201~");
    } else {
        bytes.extend_from_slice(text.as_bytes());
    }
    bytes
}

/// Open a URL through the platform opener (ponytail: Linux `xdg-open` only).
fn open_link(uri: &str) {
    let _ = std::process::Command::new("xdg-open").arg(uri).spawn();
}

/// Hint label for match `index`: home row first, so one hand covers 36 hints.
fn hint_label(index: usize) -> Option<char> {
    const LABELS: &str = "asdfghjklqwertyuiopzxcvbnm1234567890";
    LABELS.chars().nth(index)
}

/// A Shift+arrow key press (no Ctrl/Alt); the selection path consumes it before the PTY.
fn shift_arrow(event: &egui::Event) -> Option<Key> {
    match event {
        egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } if modifiers.shift
            && !modifiers.ctrl
            && !modifiers.alt
            && matches!(
                key,
                Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown
            ) =>
        {
            Some(*key)
        }
        _ => None,
    }
}

/// A plain `Tab` in this frame (no Ctrl/Alt); the completion path below consumes it.
fn plain_tab(events: &[egui::Event]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            egui::Event::Key {
                key: Key::Tab,
                pressed: true,
                modifiers,
                ..
            } if !modifiers.ctrl && !modifiers.alt
        )
    })
}

/// A plain key press that is not Tab; dismisses the completion list (a repeat Tab keeps it open).
fn plain_key_other_than_tab(events: &[egui::Event]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } if *key != Key::Tab && !modifiers.ctrl && !modifiers.alt
        )
    })
}

/// `End`/`Right` pressing alone: the keys that take the ghost text. A key that would change the
/// line first makes last frame's ghost stale, so it is refused instead of typed over.
fn takes_the_ghost(events: &[egui::Event]) -> bool {
    let mut accept = false;
    for event in events {
        match event {
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                if modifiers.ctrl || modifiers.alt || modifiers.shift || modifiers.command {
                    continue;
                }
                match key {
                    Key::End | Key::ArrowRight => accept = true,
                    Key::Tab => {}
                    _ => return false,
                }
            }
            egui::Event::Text(text) if !text.is_empty() => return false,
            _ => {}
        }
    }
    accept
}

fn is_accept_key(event: &egui::Event) -> bool {
    matches!(
        event,
        egui::Event::Key {
            key: Key::End | Key::ArrowRight,
            ..
        }
    )
}

/// Newest line that extends `typed` (the ghost text); `lines` is newest first.
fn ghost_text<'a>(lines: impl Iterator<Item = &'a str>, typed: &str) -> Option<String> {
    if typed.is_empty() {
        return None;
    }
    lines
        .filter_map(|line| line.strip_prefix(typed))
        .find(|tail| !tail.is_empty())
        .map(str::to_owned)
}

/// Follow one batch of input for the shell: visible bytes extend the line and `Enter` hands it
/// back as submitted. Anything that moves the caret (`ESC[…]`, Ctrl+A, a Tab the shell answers)
/// leaves the line unknown, because we cannot tell where the caret went.
fn follow_line(typed: &mut String, known: &mut bool, input: &[u8]) -> Option<String> {
    let mut submitted = None;
    for byte in input {
        if !*known {
            // Blind until Enter: a line we lost track of cannot be named, so its keys are ignored.
            if *byte == b'\r' {
                *known = true;
                submitted = Some(String::new());
            }
            continue;
        }
        match *byte {
            b'\r' => {
                submitted = Some(std::mem::take(typed));
            }
            0x7f | 0x08 => {
                typed.pop();
            }
            0x03 | 0x15 => typed.clear(),
            b if b.is_ascii_graphic() || b == b' ' => typed.push(b as char),
            _ => {
                typed.clear();
                *known = false;
            }
        }
    }
    submitted
}

fn is_word_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b'~' | b'/')
}

/// Command-line token the caret sits in; `start` is its byte offset in `line`.
fn word_before_cursor(line: &str, col: usize) -> (usize, String) {
    let caret = line
        .char_indices()
        .map(|(pos, ch)| (pos, ch.len_utf8()))
        .take_while(|(pos, len)| *pos + *len <= col)
        .map(|(pos, _)| pos + line[pos..].chars().next().unwrap().len_utf8())
        .last()
        .unwrap_or(0);
    let bytes = line.as_bytes();
    let mut start = caret;
    while start > 0 && is_word_char(bytes[start - 1]) {
        start -= 1;
    }
    if !line.is_char_boundary(start) || !line.is_char_boundary(caret) {
        return (caret, String::new());
    }
    (start, line[start..caret].to_owned())
}

/// Folder names under `dir` that start with `prefix`, sorted.
fn dir_matches(dir: &std::path::Path, prefix: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.starts_with(prefix))
        .collect();
    names.sort();
    names
}

/// Tab on the command line: append the completion, and list the names when several match.
/// Returns `(bytes to send, suggestion rows)`. `None` = nothing matches, so the shell's own
/// Tab takes over.
fn completion(token: &str, cwd: &str) -> (Option<Vec<u8>>, Option<Vec<String>>) {
    let (dir, prefix) = match token.rsplit_once('/') {
        Some((dir, prefix)) => match expand_dir(dir, cwd) {
            Some(dir) => (dir, prefix),
            None => return (None, None),
        },
        None => (std::path::PathBuf::from(cwd), token),
    };
    let names = dir_matches(&dir, prefix);
    if names.is_empty() {
        return (None, None);
    }
    if names.len() == 1 {
        // Sole candidate: the whole name, a trailing `/`, and spaces escaped (`my dir` -> `my\ dir`).
        let mut rest = names[0][prefix.len()..].to_owned();
        rest.push('/');
        if rest.contains(|ch: char| ch == ' ' || ch == '\'') {
            rest = rest.replace(' ', "\\ ").replace('\'', "\\'");
        }
        return (Some(rest.into_bytes()), None);
    }
    let common = names.iter().skip(1).fold(names[0].clone(), |acc, name| {
        acc.chars()
            .zip(name.chars())
            .take_while(|(a, b)| a == b)
            .map(|(ch, _)| ch)
            .collect::<String>()
    });
    let rest = common[prefix.len()..].to_owned();
    let bytes = (!rest.is_empty()).then(|| rest.into_bytes());
    (bytes, Some(names))
}

/// The directory a completion token points at, `~` expanded; relative paths join the cwd.
fn expand_dir(dir: &str, cwd: &str) -> Option<std::path::PathBuf> {
    let path = if dir.is_empty() {
        std::path::PathBuf::from(cwd)
    } else if dir.starts_with('~') {
        crate::ssh::expand_home_path(dir)
    } else if dir.starts_with('/') {
        std::path::PathBuf::from(dir)
    } else {
        std::path::Path::new(cwd).join(dir)
    };
    path.is_dir().then_some(path)
}

/// Clamp a zoom factor into `ZOOM_MIN..=ZOOM_MAX`, rounded to the step.
fn clamp_zoom(factor: f32) -> f32 {
    let stepped = (factor / ZOOM_STEP).round() * ZOOM_STEP;
    stepped.clamp(ZOOM_MIN, ZOOM_MAX)
}

/// Ctrl+wheel step; `None` at the `ZOOM_MIN..=ZOOM_MAX` bounds.
fn zoom_from_scroll(wheel_y: f32, zoom: f32) -> Option<f32> {
    let factor = if wheel_y > 0.0 {
        zoom + ZOOM_STEP
    } else {
        zoom - ZOOM_STEP
    };
    let next = clamp_zoom(factor);
    (next != zoom).then_some(next)
}

/// Parse a label like `Ctrl+Shift+B`; unknown keys or no modifier mean "no shortcut".
fn parse_binding(label: &str) -> Option<Binding> {
    let mut binding = Binding {
        key: DEFAULT_BINDING_KEY,
        ctrl: false,
        shift: false,
        alt: false,
    };
    let mut has_key = false;
    for part in label
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => binding.ctrl = true,
            "shift" => binding.shift = true,
            "alt" => binding.alt = true,
            other => {
                binding.key = Key::from_name(other)?;
                has_key = true;
            }
        }
    }
    (has_key && (binding.ctrl || binding.shift || binding.alt)).then_some(binding)
}

/// Scrollback offset from the y position: track top = oldest line, bottom = newest (offset 0).
fn offset_from_y(y: f32, track: Rect, history: usize) -> usize {
    let frac = ((y - track.min.y) / track.height()).clamp(0.0, 1.0);
    ((1.0 - frac) * history as f32).round() as usize
}

/// X10 or SGR mouse sequence (1-based column/row, per the xterm protocol).
fn mouse_bytes(mode: TermMode, button: u8, col: usize, row: usize, press: bool) -> Vec<u8> {
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if press { 'M' } else { 'm' };
        format!("\x1b[<{};{};{}{end}", button, col + 1, row + 1).into_bytes()
    } else {
        // X10 cannot tell press from release and tops out at 223.
        let col = 33 + (col.min(222) as u8);
        let row = 33 + (row.min(222) as u8);
        vec![0x1b, b'[', b'M', 32 + button, col, row]
    }
}

/// Translate one egui event into PTY bytes.
fn encode(event: &egui::Event, mode: TermMode) -> Vec<u8> {
    match event {
        egui::Event::Text(text) => text.as_bytes().to_vec(),
        egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => key_bytes(*key, *modifiers, mode).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Non-text keys + Ctrl/Alt; plain keys return `None` so `Event::Text` sends them.
fn key_bytes(key: Key, modifiers: Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    let application = mode.contains(TermMode::APP_CURSOR);
    let fixed: &[u8] = match key {
        Key::Enter => b"\r",
        Key::Tab if modifiers.shift => b"\x1b[Z",
        Key::Tab => b"\t",
        Key::Backspace => b"\x7f",
        Key::Escape => b"\x1b",
        Key::ArrowUp if application => b"\x1bOA",
        Key::ArrowUp => b"\x1b[A",
        Key::ArrowDown if application => b"\x1bOB",
        Key::ArrowDown => b"\x1b[B",
        Key::ArrowRight if application => b"\x1bOC",
        Key::ArrowRight => b"\x1b[C",
        Key::ArrowLeft if application => b"\x1bOD",
        Key::ArrowLeft => b"\x1b[D",
        Key::Home => b"\x1b[H",
        Key::End => b"\x1b[F",
        Key::Insert => b"\x1b[2~",
        Key::Delete => b"\x1b[3~",
        Key::PageUp => b"\x1b[5~",
        Key::PageDown => b"\x1b[6~",
        Key::F1 => b"\x1bOP",
        Key::F2 => b"\x1bOQ",
        Key::F3 => b"\x1bOR",
        Key::F4 => b"\x1bOS",
        Key::F5 => b"\x1b[15~",
        Key::F6 => b"\x1b[17~",
        Key::F7 => b"\x1b[18~",
        Key::F8 => b"\x1b[19~",
        Key::F9 => b"\x1b[20~",
        Key::F10 => b"\x1b[21~",
        Key::F11 => b"\x1b[23~",
        Key::F12 => b"\x1b[24~",
        _ => {
            if !(modifiers.ctrl || modifiers.alt) {
                return None;
            }
            let ch = key_char(key)?.to_ascii_lowercase();
            return Some(if modifiers.ctrl {
                vec![control_byte(ch)?]
            } else {
                vec![0x1b, ch as u8]
            });
        }
    };
    Some(fixed.to_vec())
}

fn key_char(key: Key) -> Option<char> {
    let name = format!("{key:?}");
    match name.as_str() {
        "Space" => Some(' '),
        _ if name.len() == 1 => name.chars().next(),
        _ if name.starts_with("Num") && name.len() == 4 => name.chars().nth(3),
        _ => None,
    }
}

/// Ctrl+<char> follows the ASCII control table.
fn control_byte(ch: char) -> Option<u8> {
    match ch.to_ascii_lowercase() {
        'a'..='z' => Some(ch.to_ascii_lowercase() as u8 & 0x1f),
        ' ' | '@' => Some(0),
        '[' => Some(0x1b),
        '\\' => Some(0x1c),
        ']' => Some(0x1d),
        '^' => Some(0x1e),
        '_' => Some(0x1f),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key, modifiers: Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn tab_cycling_wraps_in_both_directions() {
        assert_eq!(wrap_tab(0, 1, 3), 1);
        assert_eq!(wrap_tab(2, 1, 3), 0);
        assert_eq!(wrap_tab(0, -1, 3), 2);
        assert_eq!(wrap_tab(0, 1, 1), 0);
    }

    /// The branch cache keeps the frame path off the filesystem but still catches a `git switch`.
    #[test]
    fn branch_cache_expires_and_drops_a_stale_cwd() {
        let now = Instant::now();
        let fresh = ("/repo".to_owned(), Some("nightly".to_owned()), now);
        assert!(branch_cache_valid(Some(&fresh), "/repo"));
        // Another directory invalidates it at once.
        assert!(!branch_cache_valid(Some(&fresh), "/tmp"));
        // Older than the TTL: read `.git/HEAD` again, so the switch shows up by itself.
        let stale_at = now.checked_sub(BRANCH_TTL).unwrap();
        let old = ("/repo".to_owned(), Some("nightly".to_owned()), stale_at);
        assert!(!branch_cache_valid(Some(&old), "/repo"));
        assert!(!branch_cache_valid(None, "/repo"));
    }

    /// Explorer rename dialog needs the file's folder; a bare name stays in `.`.
    #[test]
    fn local_parent_yields_the_folder_for_the_rename_dialog() {
        assert_eq!(local_parent("/home/u/notes.txt"), "/home/u");
        assert_eq!(local_parent("/etc"), "/");
        assert_eq!(local_parent("notes.txt"), ".");
    }

    /// `NEOTERM_SPLIT` names the split side; anything else leaves the tab unsplit.
    #[test]
    fn startup_split_names_are_parsed() {
        assert_eq!(split_of("right"), Some(crate::panes::Split::Right));
        assert_eq!(split_of(" down "), Some(crate::panes::Split::Down));
        assert_eq!(split_of("left"), Some(crate::panes::Split::Left));
        assert_eq!(split_of("up"), Some(crate::panes::Split::Up));
        assert_eq!(split_of(""), None);
        assert_eq!(split_of("middle"), None);
    }

    /// Drag dari area kosong toolbar harus mengirim `StartDrag` ke OS.
    #[test]
    fn dragging_the_empty_toolbar_starts_a_native_window_drag() {
        let ctx = egui::Context::default();
        let band = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 40.0));
        let start = Pos2::new(400.0, 12.0);

        let frame = |events: Vec<egui::Event>| -> bool {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                events,
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| window_move(ui, band));
            });
            output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .iter()
                .any(|c| matches!(c, egui::ViewportCommand::StartDrag))
        };

        frame(vec![egui::Event::PointerMoved(start)]);
        frame(vec![egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }]);
        let started = frame(vec![egui::Event::PointerMoved(
            start + Vec2::new(30.0, 0.0),
        )]) || frame(vec![egui::Event::PointerMoved(
            start + Vec2::new(60.0, 0.0),
        )]);
        assert!(started, "drag di area kosong harus memulai StartDrag");
    }

    /// A click in the empty menubar space must land inside the drag band.
    #[test]
    fn menubar_empty_space_is_a_drag_band() {
        let ctx = egui::Context::default();
        let mut band = Rect::NOTHING;
        // Two menu buttons on the left, three window controls on the right, like the real bar.
        for _ in 0..2 {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                ..Default::default()
            };
            input.events = vec![egui::Event::PointerMoved(Pos2::new(400.0, 12.0))];
            let output = ctx.run(input, |ctx| {
                egui::TopBottomPanel::top("menubar")
                    .frame(egui::Frame::NONE.inner_margin(PANEL_PAD))
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui.menu_button("File", |_| {});
                            ui.menu_button("Edit", |_| {});
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    for _ in 0..3 {
                                        ui.allocate_exact_size(
                                            egui::vec2(24.0, 24.0),
                                            egui::Sense::click(),
                                        );
                                    }
                                    band = ui.available_rect_before_wrap();
                                    window_move(ui, band);
                                },
                            );
                        });
                    });
            });
            let _ = output;
        }
        assert!(
            band.contains(Pos2::new(400.0, 12.0)),
            "empty menubar space must be a drag band, got {band:?}"
        );
    }

    /// The toolbar `+`, the sidebar `+ New` and the menu all start from this same form.
    #[test]
    fn zoom_is_clamped_and_stepped() {
        assert_eq!(clamp_zoom(1.0), 1.0);
        assert_eq!(clamp_zoom(1.0 + ZOOM_STEP), 1.1);
        // Out of range is clamped, and a mid-step value snaps to the nearest step.
        assert_eq!(clamp_zoom(0.0), ZOOM_MIN);
        assert_eq!(clamp_zoom(99.0), ZOOM_MAX);
        assert_eq!(clamp_zoom(1.24), 1.2);
    }

    /// Ctrl+wheel zooms; the bounds stop it cleanly.
    #[test]
    fn ctrl_wheel_zooms_and_stops_at_the_bounds() {
        assert_eq!(zoom_from_scroll(10.0, 1.0), Some(1.1));
        assert_eq!(zoom_from_scroll(-10.0, 1.0), Some(clamp_zoom(0.9)));
        assert_eq!(
            zoom_from_scroll(10.0, ZOOM_MAX),
            None,
            "sudah di batas atas"
        );
        assert_eq!(
            zoom_from_scroll(-10.0, ZOOM_MIN),
            None,
            "sudah di batas bawah"
        );
    }

    #[test]
    fn new_session_form_starts_on_ssh_with_port_22() {
        let form = SessionForm::new_ssh();
        assert_eq!(form.kind(), SessionKind::Ssh);
        assert_eq!(form.port, "22");
        assert!(form.uuid.is_empty(), "uuid kosong = entri baru");
        assert!(!form.sftp);
        assert!(form.error.is_none());
    }

    #[test]
    fn protocol_tabs_switch_the_default_port() {
        let mut form = SessionForm::new_ssh();
        assert_eq!(form.kind(), SessionKind::Ssh);
        assert_eq!(form.port, "22");
        form.set_kind(SessionKind::Telnet);
        assert_eq!(form.port, "23");
        form.set_kind(SessionKind::Shell);
        assert_eq!(form.port, "");
        // A port the user typed survives a protocol switch.
        form.kind = "ssh".to_owned();
        form.port = "2222".to_owned();
        form.set_kind(SessionKind::Telnet);
        assert_eq!(form.port, "2222");
        // Telnet has no SFTP pane, so the flag is dropped.
        form.sftp = true;
        form.set_kind(SessionKind::Telnet);
        assert!(!form.sftp);
        assert_eq!(SessionKind::from_id("shell"), SessionKind::Shell);
        assert_eq!(SessionKind::from_id("telnet"), SessionKind::Telnet);
        assert_eq!(SessionKind::from_id("ssh"), SessionKind::Ssh);
        // Unknown protocols (older files) fall back to SSH.
        assert_eq!(SessionKind::from_id(""), SessionKind::Ssh);
    }

    /// `self.screen()` is one `MutexGuard`; two calls in one statement self-deadlock.
    #[test]
    fn screen_lock_is_taken_at_most_once_per_line() {
        for (n, line) in include_str!("ui.rs").lines().enumerate() {
            let code = match line.split_once("//") {
                Some((code, _)) => code,
                None => line,
            };
            assert!(
                code.matches("self.screen()").count() <= 1,
                "baris {}: dua `self.screen()` = deadlock",
                n + 1
            );
        }
    }

    #[test]
    fn text_event_passes_through_as_utf8() {
        assert_eq!(
            encode(&egui::Event::Text("né".into()), TermMode::NONE),
            "né".as_bytes()
        );
    }

    #[test]
    fn enter_and_backspace_use_ascii_variants() {
        assert_eq!(
            encode(&key(Key::Enter, Modifiers::NONE), TermMode::NONE),
            b"\r"
        );
        assert_eq!(
            encode(&key(Key::Backspace, Modifiers::NONE), TermMode::NONE),
            b"\x7f"
        );
    }

    #[test]
    fn arrows_respect_application_cursor_mode() {
        let normal = encode(&key(Key::ArrowUp, Modifiers::NONE), TermMode::NONE);
        assert_eq!(normal, b"\x1b[A");
        let application = encode(&key(Key::ArrowUp, Modifiers::NONE), TermMode::APP_CURSOR);
        assert_eq!(application, b"\x1bOA");
    }

    #[test]
    fn ctrl_letters_become_control_bytes() {
        assert_eq!(
            encode(&key(Key::C, Modifiers::CTRL), TermMode::NONE),
            b"\x03"
        );
        assert_eq!(
            encode(&key(Key::D, Modifiers::CTRL), TermMode::NONE),
            b"\x04"
        );
        assert_eq!(
            encode(&key(Key::Space, Modifiers::CTRL), TermMode::NONE),
            b"\0"
        );
    }

    #[test]
    fn alt_letters_get_escape_prefix() {
        assert_eq!(
            encode(&key(Key::B, Modifiers::ALT), TermMode::NONE),
            b"\x1bb"
        );
    }

    #[test]
    fn plain_letters_are_left_to_text_events() {
        assert!(encode(&key(Key::A, Modifiers::NONE), TermMode::NONE).is_empty());
    }

    #[test]
    fn function_keys_and_shift_tab() {
        assert_eq!(
            encode(&key(Key::F5, Modifiers::NONE), TermMode::NONE),
            b"\x1b[15~"
        );
        assert_eq!(
            encode(&key(Key::Tab, Modifiers::SHIFT), TermMode::NONE),
            b"\x1b[Z"
        );
    }

    #[test]
    fn key_release_is_ignored() {
        let event = egui::Event::Key {
            key: Key::A,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::CTRL,
        };
        assert!(encode(&event, TermMode::NONE).is_empty());
    }

    #[test]
    fn ctrl_c_interrupts_and_ctrl_shift_c_copies() {
        let (bytes, copy, _) = encode_all(
            &[egui::Event::Copy],
            TermMode::NONE,
            Modifiers::CTRL,
            false,
            true,
        );
        assert_eq!(bytes, b"\x03");
        assert!(!copy);

        let (bytes, copy, _) = encode_all(
            &[egui::Event::Copy],
            TermMode::NONE,
            Modifiers::CTRL | Modifiers::SHIFT,
            false,
            true,
        );
        assert!(bytes.is_empty());
        assert!(copy);
    }

    #[test]
    fn ctrl_v_is_literal_and_shift_v_pastes() {
        let (bytes, _, _) = encode_all(
            &[egui::Event::Paste("x".into())],
            TermMode::NONE,
            Modifiers::CTRL,
            false,
            true,
        );
        assert_eq!(bytes, b"\x16");

        let (bytes, _, _) = encode_all(
            &[egui::Event::Paste("x".into())],
            TermMode::BRACKETED_PASTE,
            Modifiers::CTRL | Modifiers::SHIFT,
            false,
            true,
        );
        assert_eq!(bytes, b"\x1b[200~x\x1b[201~");
    }

    #[test]
    fn alt_screen_multiline_paste_is_held_for_confirmation() {
        // `ask` on: the bytes are withheld and the text comes back for the dialog.
        let (bytes, _, confirm) = encode_all(
            &[egui::Event::Paste("a\nb".into())],
            TermMode::NONE,
            Modifiers::CTRL | Modifiers::SHIFT,
            true,
            true,
        );
        assert!(bytes.is_empty());
        assert_eq!(confirm.as_deref(), Some("a\nb"));

        // A single line is pasted straight through.
        let (bytes, _, confirm) = encode_all(
            &[egui::Event::Paste("a".into())],
            TermMode::NONE,
            Modifiers::CTRL | Modifiers::SHIFT,
            true,
            true,
        );
        assert_eq!(bytes, b"a");
        assert_eq!(confirm, None);
    }

    #[test]
    fn ctrl_enter_opens_a_line_when_the_option_is_on() {
        let enter = [key(Key::Enter, Modifiers::CTRL)];
        // Bracketed paste keeps the newline in the shell's buffer instead of running the line.
        let (bytes, _, _) = encode_all(
            &enter,
            TermMode::BRACKETED_PASTE,
            Modifiers::CTRL,
            false,
            true,
        );
        assert_eq!(bytes, b"\x1b[200~\n\x1b[201~");
        // No bracketed paste: readline/zle quoted-insert takes the LF literally.
        let (bytes, _, _) = encode_all(&enter, TermMode::NONE, Modifiers::CTRL, false, true);
        assert_eq!(bytes, b"\x16\n");
        // Off, plain Enter, and TUI apps all keep `\r`.
        let (bytes, _, _) = encode_all(&enter, TermMode::NONE, Modifiers::CTRL, false, false);
        assert_eq!(bytes, b"\r");
        let (bytes, _, _) = encode_all(
            &[key(Key::Enter, Modifiers::NONE)],
            TermMode::NONE,
            Modifiers::NONE,
            false,
            true,
        );
        assert_eq!(bytes, b"\r");
        let (bytes, _, _) = encode_all(
            &enter,
            TermMode::ALT_SCREEN | TermMode::BRACKETED_PASTE,
            Modifiers::CTRL,
            false,
            true,
        );
        assert_eq!(bytes, b"\r");
    }

    #[test]
    fn bindings_roundtrip_through_their_label() {
        for (_, label) in DEFAULT_BINDINGS {
            let binding = parse_binding(label).expect(label);
            assert_eq!(&binding.label(), label, "label tidak bolak-balik");
        }
        // A bare key or a key without a modifier is not a shortcut.
        assert!(parse_binding("B").is_none());
        assert!(parse_binding("Ctrl+Nope").is_none());
        assert!(parse_binding("Ctrl+Shift+B").is_some());
    }

    #[test]
    fn mouse_uses_sgr_when_enabled_and_x10_otherwise() {
        assert_eq!(
            mouse_bytes(TermMode::SGR_MOUSE, 0, 0, 0, true),
            b"\x1b[<0;1;1M"
        );
        assert_eq!(
            mouse_bytes(TermMode::SGR_MOUSE, 0, 0, 0, false),
            b"\x1b[<0;1;1m"
        );
        assert_eq!(
            mouse_bytes(TermMode::NONE, 0, 1, 2, true),
            b"\x1b[M\x20\x22\x23"
        );
    }

    #[test]
    fn scrollbar_position_maps_to_scrollback_offset() {
        let track = Rect::from_min_max(Pos2::new(0.0, 100.0), Pos2::new(8.0, 500.0));
        assert_eq!(offset_from_y(500.0, track, 100), 0); // bottom = newest
        assert_eq!(offset_from_y(100.0, track, 100), 100); // top = oldest
        assert_eq!(offset_from_y(300.0, track, 100), 50);
        assert_eq!(offset_from_y(9999.0, track, 100), 0); // clamped outside the track
    }
}

/// PPM P6: ImageMagick reads it, so no PNG dependency.
fn write_ppm(path: &str, image: &egui::ColorImage) -> std::io::Result<()> {
    let [width, height] = image.size;
    let mut out = Vec::with_capacity(16 + width * height * 3);
    out.extend_from_slice(format!("P6\n{width} {height}\n255\n").as_bytes());
    for pixel in &image.pixels {
        out.extend_from_slice(&[pixel.r(), pixel.g(), pixel.b()]);
    }
    std::fs::write(path, out)
}

/// User monospace font (`text.fontFamily1`) + a CJK fallback; both optional.
fn install_fonts(ctx: &egui::Context, family: &str) {
    let mut fonts = egui::FontDefinitions::default();
    // The chosen family goes first so it is used, CJK only fills the gaps it cannot cover.
    let extra = [
        ("user-mono", mono_font_path(family), true),
        ("system-cjk", cjk_font_path(), false),
        // Braille spinners/bars (docker compose, npm) need a font that has U+2800-28FF.
        ("system-symbols", symbols_font_path(), false),
    ];
    let mut changed = false;
    for (name, path, primary) in extra {
        let Some(path) = path else {
            continue;
        };
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        fonts.font_data.insert(
            name.to_owned(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        for family in [egui::FontFamily::Monospace, egui::FontFamily::Proportional] {
            let list = fonts.families.entry(family).or_default();
            if primary {
                list.insert(0, name.to_owned());
            } else {
                list.push(name.to_owned());
            }
        }
        changed = true;
    }
    if changed {
        ctx.set_fonts(fonts);
    }
}

/// Fontconfig's file for `name`, only when it is monospace (`spacing` 100).
fn mono_font_path(name: &str) -> Option<String> {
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
fn symbols_font_path() -> Option<String> {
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
fn cjk_font_path() -> Option<String> {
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

#[cfg(test)]
mod settings_tests {
    use super::*;

    /// Profile in a temp dir; never touches the real `$HOME` profile.
    fn profile() -> Profile {
        let root =
            std::env::temp_dir().join(format!("neoterm-ui-{}", crate::session::store::uuid()));
        Profile {
            name: "default".to_owned(),
            root,
        }
    }

    #[test]
    fn settings_roundtrip_and_keep_the_master_password() {
        let profile = profile();
        profile.set_master_password("hunter2").unwrap();

        let mut settings = Settings::read(&profile);
        assert_eq!(settings.font_size, DEFAULT_FONT_SIZE);
        assert!(settings.caret_blink, "default nyala");
        assert!(settings.ctrl_enter_newline, "Ctrl+Enter buka baris baru secara default");
        assert_eq!(settings.bindings[&Toggle::Sidebar], DEFAULT_SIDEBAR_BINDING);

        settings.font_size = 18.0;
        settings.scrollback = 50_000;
        settings.wheel_lines = 5.0;
        settings.copy_on_select = false;
        settings.shell_program = "/bin/zsh".to_owned();
        settings.working_directory = "~/kerja".to_owned();
        settings.bindings.remove(&Toggle::CaretBlink);
        settings.set_lang(Lang::Id);
        settings.write(&profile).unwrap();

        let read = Settings::read(&profile);
        assert!(
            profile.verify_master_password("hunter2"),
            "kunci master password jangan hilang"
        );
        // The chosen language survives a reload as `application.language`.
        assert_eq!(profile.config_value("application.language").unwrap(), "id");
        assert_eq!(read.lang, Lang::Id);
        // A cleared shortcut is written as an empty string, so it stays cleared after a reload.
        assert_eq!(profile.config_value("keymaps.text.caretBlink").unwrap(), "");
        assert!(!read.bindings.contains_key(&Toggle::CaretBlink));
        assert_eq!(read.font_size, 18.0);
        assert_eq!(read.scrollback, 50_000);
        assert_eq!(read.wheel_lines, 5.0);
        assert!(!read.copy_on_select);
        assert_eq!(read.program(), "/bin/zsh");
        assert!(read.directory().unwrap().ends_with("/kerja"));
        std::fs::remove_dir_all(&profile.root).unwrap();
    }

    /// Poll the lock's worker until it settles; `true` = unlocked, `false` = gave up or refused.
    fn wait(lock: &mut LockState) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            if lock.poll() {
                return true;
            }
            if lock.checking.is_none() {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn unlock_checks_off_thread_and_keeps_the_master() {
        let profile = profile();
        profile.set_master_password("hunter2").unwrap();

        // Interactive start (empty password): locked, and no PBKDF2 paid up front.
        let mut lock = LockState::new(profile.clone(), "");
        assert!(!lock.unlocked);

        // Wrong password: the worker rejects it and the field is cleared.
        lock.input = "nope".to_owned();
        lock.begin();
        assert!(!wait(&mut lock), "password salah tidak boleh membuka");
        assert!(lock.input.is_empty());

        // Right password: unlocks and keeps the master for sealing/unsealing.
        lock.input = "hunter2".to_owned();
        lock.begin();
        assert!(wait(&mut lock), "password benar harus membuka");
        assert_eq!(lock.master, "hunter2");

        // A relaunch with the password in `NEOTERM_MASTER_PASSWORD` skips the lock.
        assert!(LockState::new(profile.clone(), "hunter2").unlocked);

        std::fs::remove_dir_all(&profile.root).unwrap();
    }

    #[test]
    fn word_before_cursor_takes_the_directory_token() {
        assert_eq!(word_before_cursor("cd pro", 6), (3, "pro".to_owned()));
        assert_eq!(
            word_before_cursor("cd /etc/pa", 10),
            (3, "/etc/pa".to_owned())
        );
        // Caret past a space starts a fresh token.
        assert_eq!(word_before_cursor("cd ", 3), (3, String::new()));
        // A space is not part of a name, so the token stops at the last one.
        assert_eq!(word_before_cursor("ls a b", 6), (5, "b".to_owned()));
    }

    #[test]
    fn ghost_text_is_the_newest_line_that_extends_the_prefix() {
        let lines = ["cargo test --doc", "cargo test --lib", "git status"];
        assert_eq!(
            ghost_text(lines.iter().copied(), "cargo "),
            Some("test --doc".to_owned())
        );
        // Nothing left to add when the line already matches exactly, and no ghost on an empty line.
        assert_eq!(ghost_text(lines.iter().copied(), "cargo test --doc"), None);
        assert_eq!(ghost_text(lines.iter().copied(), ""), None);
        assert_eq!(ghost_text(lines.iter().copied(), "ls"), None);
    }

    #[test]
    fn follow_line_learns_the_line_and_hands_it_back_on_enter() {
        let (mut typed, mut known) = (String::new(), true);
        follow_line(&mut typed, &mut known, b"ls -l");
        follow_line(&mut typed, &mut known, &[0x7f]);
        assert_eq!(typed, "ls -");
        assert_eq!(
            follow_line(&mut typed, &mut known, b"\r"),
            Some("ls -".to_owned())
        );
        assert!(typed.is_empty() && known);
    }

    #[test]
    fn a_key_we_cannot_follow_blinds_the_ghost_until_enter() {
        let (mut typed, mut known) = (String::new(), true);
        follow_line(&mut typed, &mut known, b"echo hi");
        // Left arrow: the caret is somewhere we cannot see, so the line is no longer known.
        follow_line(&mut typed, &mut known, b"\x1b[D");
        assert!(typed.is_empty() && !known);
        follow_line(&mut typed, &mut known, b"\r");
        assert!(known, "Enter starts the next line from scratch");
    }

    #[test]
    fn only_end_or_right_alone_takes_the_ghost() {
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        assert!(takes_the_ghost(&[key(Key::End)]));
        assert!(takes_the_ghost(&[key(Key::ArrowRight)]));
        assert!(!takes_the_ghost(&[
            key(Key::End),
            egui::Event::Text("x".to_owned())
        ]));
        assert!(!takes_the_ghost(&[key(Key::ArrowLeft)]));
        assert!(!takes_the_ghost(&[]));
    }

    #[test]
    fn complete_dirs_adds_a_slash_for_a_unique_folder() {
        let root = std::env::temp_dir().join(format!("neoterm-tab-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("project")).unwrap();
        std::fs::create_dir_all(root.join("projectX")).unwrap();
        std::fs::create_dir_all(root.join("alpha")).unwrap();
        std::fs::create_dir_all(root.join("my dir")).unwrap();
        std::fs::write(root.join("profile"), "not a dir").unwrap();
        let cwd = root.to_str().unwrap();

        // Unique match: the whole name plus `/`, nothing listed.
        let (bytes, names) = completion("alp", cwd);
        assert_eq!(bytes.as_deref(), Some(b"ha/".as_slice()));
        assert_eq!(names, None);
        // A space during completion is escaped, like bash.
        assert_eq!(
            completion("m", cwd).0.as_deref(),
            Some(b"y\\ dir/".as_slice())
        );
        assert_eq!(
            completion("my d", cwd).0.as_deref(),
            Some(b"ir/".as_slice())
        );
        // Ambiguous: fill the shared prefix and list every folder that matches.
        let (bytes, names) = completion("pro", cwd);
        assert_eq!(bytes.as_deref(), Some(b"ject".as_slice()));
        assert_eq!(
            names.as_deref(),
            Some(vec!["project".to_owned(), "projectX".to_owned()].as_slice())
        );
        // Files never match, and no match hands the key back to the shell.
        assert_eq!(completion("prof", cwd), (None, None));
        assert_eq!(completion("zzz", cwd), (None, None));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
