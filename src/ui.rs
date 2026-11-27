//! egui renderer for one session + keyboard input -> PTY bytes (cells drawn per run).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use alacritty_terminal::selection::SelectionType;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use eframe::egui::{
    self, Align2, Color32, FontId, Key, Modifiers, Pos2, Rect, Stroke, StrokeKind, Vec2,
};

use crate::data::Registry;
use crate::menu::{Item, Menubar};
use crate::script::Engine;
use crate::session::Session;
use crate::session::store::Profile;
use crate::sftp::human_size;
use crate::statusbar::Statusbar;
use crate::term::{Request, Screen};
use crate::theme::Theme;

/// M3 lock screen; `unlocked` starts `true` when `NEOTERM_MASTER_PASSWORD` matches.
#[derive(Clone)]
pub struct LockState {
    profile: Profile,
    input: String,
    error: Option<String>,
    unlocked: bool,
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
        Self {
            unlocked: !locked || profile.verify_master_password(password),
            profile,
            input: String::new(),
            error: None,
        }
    }

    /// Try to unlock: correct -> `unlocked`, wrong -> an error message.
    fn attempt(&mut self) {
        if self.profile.verify_master_password(&self.input) {
            self.unlocked = true;
            self.error = None;
        } else {
            self.error = Some("master password salah".to_owned());
        }
        self.input.clear();
    }

    /// Relock after idle; the input state is cleared so no old password lingers.
    fn relock(&mut self) {
        self.unlocked = false;
        self.input.clear();
        self.error = None;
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
    dyn Fn(&crate::session::store::StoredSession, Option<String>) -> Result<Opened, String>,
>;

pub fn run(
    session: Box<dyn Session>,
    lock: Option<(Profile, String)>,
    protocol: &str,
    spawn: Option<Spawn>,
    session_spawn: Option<SessionSpawn>,
) -> Result<(), Box<dyn std::error::Error>> {
    let lock = lock.map(|(profile, password)| LockState::new(profile, &password));
    let protocol = protocol.to_owned();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("neoterm")
            .with_app_id("neoterm")
            .with_inner_size([960.0, 600.0])
            .with_min_inner_size([160.0, 80.0]),
        ..Default::default()
    };
    eframe::run_native(
        "neoterm",
        options,
        Box::new(move |cc| {
            Ok(Box::new(TermApp::new(session, lock, protocol, spawn, session_spawn, cc)))
        }),

    )?;
    Ok(())
}

struct Palette {
    fg: Color32,
    bg: Color32,
    cursor: Color32,
    ansi: [Color32; 16],
}

impl Palette {
    /// Palette from a theme (`data/themes/*.theme`); unreadable colors fall back to defaults.
    fn from_theme(theme: &Theme) -> Self {
        let base = Self::default();
        let ansi = crate::theme::ansi32(theme);
        Self {
            fg: crate::theme::color32(&theme.style.foreground),
            bg: crate::theme::color32(&theme.style.background),
            cursor: crate::theme::color32(&theme.style.cursor),
            ansi: std::array::from_fn(|index| ansi[index].unwrap_or(base.ansi[index])),
        }
    }
}

impl Default for Palette {
    fn default() -> Self {
        // xterm defaults: 16 ANSI colors.
        const ANSI: [u32; 16] = [
            0x000000, 0xcd0000, 0x00cd00, 0xcdcd00, 0x0000ee, 0xcd00cd, 0x00cdcd, 0xe5e5e5, 0x7f7f7f,
            0xff0000, 0x00ff00, 0xffff00, 0x5c5cff, 0xff00ff, 0x00ffff, 0xffffff,
        ];
        Self {
            fg: Color32::from_rgb(0xd0, 0xd0, 0xd0),
            bg: Color32::from_rgb(0x10, 0x10, 0x10),
            cursor: Color32::from_rgb(0xd0, 0xd0, 0xd0),
            ansi: ANSI.map(|c| {
                Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
            }),
        }
    }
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
    ToggleSidebar,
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

fn selection_color() -> Color32 {
    Color32::from_rgba_unmultiplied(0x5c, 0x7c, 0xc8, 0x80)
}

/// Width of the scrollbar strip on the right edge.
const SCROLLBAR_WIDTH: f32 = 8.0;

/// How long an error stays before the JS statusbar recomputes over it.
const ERROR_LINGER: Duration = Duration::from_secs(8);

/// Whole-window zoom bounds + per-step factor (also the `text.zoomFactor` range).
const ZOOM_MIN: f32 = 0.5;
const ZOOM_MAX: f32 = 3.0;
const ZOOM_STEP: f32 = 0.1;

/// Project homepage; shown in Help -> About and used by the appdata file.
const HOMEPAGE: &str = "https://github.com/gylangsatria/neoterm";

fn find_color() -> Color32 {
    Color32::from_rgba_unmultiplied(0xd0, 0x90, 0x20, 0xa0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SidebarMode {
    Sessions,
    Explorer,
    Remote,
    History,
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


/// One tab: a session + its own grid (M6 tabs); SSH tabs may carry an SFTP pane.
struct Tab {
    session: Box<dyn Session>,
    screen: Arc<Mutex<Screen>>,
    title: String,
    /// SFTP client for the remote Explorer pane (`None` until opened / for Shell tabs).
    remote: Option<crate::sftp::Sftp>,
    /// Remote pane state: path, `(name, is_dir, size)` entries, error, loaded flag.
    remote_path: String,
    remote_entries: Vec<(String, bool, u64)>,
    remote_error: Option<String>,
    remote_loaded: bool,
}

impl Tab {
    /// Wrap a session; `sftp` is `Some` for SSH entries that asked for a remote pane.
    fn new(session: Box<dyn Session>, sftp: Option<crate::sftp::Sftp>, title: String) -> Self {
        let screen = session.screen();
        Self {
            session,
            screen,
            title,
            remote: sftp,
            remote_path: ".".to_owned(),
            remote_entries: Vec::new(),
            remote_error: None,
            remote_loaded: false,
        }
    }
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
    /// Idle auto-lock (M7): last activity + threshold; `Duration::ZERO` disables it.
    last_activity: Instant,
    idle: Duration,
    /// `view.protocolName` for the script engine (`Shell` / `SSH`).
    protocol: String,
    font: FontId,
    /// Whole-window zoom (`text.zoomFactor`); 1.0 = 100%.
    zoom: f32,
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
    /// Lock screen; `None` = unlocked from the start. See `LockState`.
    lock: Option<LockState>,
    /// WindTerm-style left sidebar: sessions / file explorer / command history.
    sidebar_open: bool,
    sidebar_mode: SidebarMode,
    profile: Profile,
    sessions: Vec<crate::session::store::StoredSession>,
    /// Directory listed by the explorer pane + its entries `(name, is_dir)`.
    explorer_path: String,
    explorer_entries: Vec<(String, bool)>,
    explorer_error: Option<String>,
    /// False until the first `refresh_explorer`, so the pane fills on open.
    explorer_loaded: bool,
    /// Command history (from the shell history file) + filter query.
    history: Vec<String>,
    history_query: String,
    /// Opens a saved session as a new tab; `None` when the app cannot connect out.
    session_spawn: Option<SessionSpawn>,
    /// Add/edit form for a saved session; `None` = the form is closed.
    session_form: Option<SessionForm>,
    /// Session whose password was not sealed; kept for this run.
    pending_password: Option<crate::session::store::StoredSession>,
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
    /// SSH only: also list the remote tree through SFTP (WindTerm-style).
    sftp: bool,
    error: Option<String>,
}

impl SessionForm {
    /// A new entry, defaulting to SSH (the common case), port 22 prefilled.
    fn new_ssh() -> Self {
        Self { kind: "ssh".to_owned(), port: "22".to_owned(), ..Self::default() }
    }

    /// Edit an existing entry; the password stays in the profile (never shown back).
    fn from_stored(session: &crate::session::store::StoredSession) -> Self {
        Self {
            uuid: session.uuid.clone(),
            kind: SessionKind::from_id(&session.protocol).id().to_owned(),
            label: session.label.clone(),
            host: session.target.clone(),
            user: session.user.clone(),
            port: if session.port == 0 { String::new() } else { session.port.to_string() },
            password: String::new(),
            key: session.key.clone(),
            sftp: session.sftp,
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
    /// Active session; tabs are always filled except right after the last one closes.
    fn session(&mut self) -> &mut Box<dyn Session> {
        &mut self.tabs[self.active].session
    }

    /// Grid of the active tab; the guard stays locked while in use.
    fn screen(&self) -> std::sync::MutexGuard<'_, Screen> {
        self.tabs[self.active].screen.lock().unwrap()
    }

    /// Host snapshot for the script engine; refreshed whenever the statusbar recomputes.
    fn host(&self) -> crate::script::Host {
        // One guard only: two `self.screen()` calls in one statement deadlock (non-reentrant Mutex).
        let (columns, rows) = {
            let screen = self.screen();
            (screen.columns() as u16, screen.screen_lines() as u16)
        };
        crate::script::Host { columns, rows, protocol: self.protocol.clone(), ..Default::default() }
    }

    /// Recompute the status line through JS; called every 500 ms, not every frame.
    fn refresh_status(&mut self) {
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
                self.tabs.push(Tab::new(session, None, String::new()));
                self.active = self.tabs.len() - 1;
            }
            Err(error) => eprintln!("neoterm: tab baru gagal: {error}"),
        }
        ctx.request_repaint();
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
        egui::TopBottomPanel::top("menubar").show(ctx, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                for menu in &menus {
                    ui.menu_button(menu.label.clone(), |ui| {
                        self.menu_items(ui, &menu.entries, &mut command);
                    });
                }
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
                Item::Action { label, id } if id.is_empty() && is_command_bar(label, "commandPalette") => {
                    if ui.button("Command palette…").clicked() {
                        ui.close();
                        *command = Some(MenuCommand::Palette);
                    }
                }
                Item::Action { label, id } if id.is_empty() && is_command_bar(label, "selectAll") => {
                    if ui.button("Select all").clicked() {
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
                if !text.is_empty() {
                    let _ = self.session().write(&paste_bytes(&text, mode));
                }
            }
            MenuCommand::FullScreen(current) => {
                self.fullscreen = !current;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
            }
            MenuCommand::Theme(name) => {
                match Theme::load(&name) {
                    Ok(theme) => {
                        self.palette = Palette::from_theme(&theme);
                        self.theme = theme;
                    }
                    Err(error) => {
                        self.status_line = error;
                        self.status_at = Instant::now();
                    }
                }
            }
            MenuCommand::Palette => {
                self.palette_open = true;
                self.palette_query.clear();
            }
            MenuCommand::Zoom(factor) => self.set_zoom(ctx, factor),
            MenuCommand::ToggleSidebar => self.sidebar_open = !self.sidebar_open,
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
            .ok_or_else(|| "engine script tidak tersedia".to_owned())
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
        egui::Window::new("Command palette")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 80.0))
            .show(ctx, |ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.palette_query)
                        .hint_text("filter action id / text")
                        .desired_width(320.0),
                );
                field.request_focus();
                let enter = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
                let escape = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
                egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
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
        egui::Window::new("About NeoTerm")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(egui::RichText::new("NeoTerm").heading());
                ui.label(format!("version {}", env!("CARGO_PKG_VERSION")));
                ui.label("GPU terminal emulator with SSH, SFTP, telnet and a scriptable statusbar.");
                ui.separator();
                if ui.link(HOMEPAGE).clicked() {
                    open_link(HOMEPAGE);
                }
                ui.label("MIT license");
                escape = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
            });
        self.about_open = open && !escape;
    }

    /// Tab bar: pick a tab, close per tab, open a new one (Ctrl+Shift+T).
    fn tab_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("tabs")
            .frame(egui::Frame::NONE.fill(Color32::from_rgb(0x1e, 0x1e, 0x1e)).inner_margin(2.0))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    // MobaXterm-style toolbar toggle for the sidebar.
                    if ui
                        .add(egui::Button::new("☰").selected(self.sidebar_open))
                        .on_hover_text("show/hide sidebar (Ctrl+Shift+B)")
                        .clicked()
                    {
                        self.sidebar_open = !self.sidebar_open;
                    }
                    let (mut select, mut close) = (None, None);
                    for (index, tab) in self.tabs.iter().enumerate() {
                        let label = if tab.title.is_empty() {
                            format!("{}: shell", index + 1)
                        } else {
                            tab.title.clone()
                        };
                        if ui.selectable_label(index == self.active, label).clicked() {
                            select = Some(index);
                        }
                        if self.tabs.len() > 1 && ui.small_button("×").clicked() {
                            close = Some(index);
                        }
                    }
                    if self.session_spawn.is_some()
                        && ui
                            .button("+")
                            .on_hover_text("New session (sama seperti + New di sidebar)")
                            .clicked()
                    {
                        // Identical to the sidebar `+ New`: the same New Session dialog.
                        self.open_new_session_form();
                    }
                    if let Some(index) = select {
                        self.active = index;
                    }
                    if let Some(index) = close {
                        self.close_tab(index, ctx);
                    }
                });
            });
    }

    /// Script status line; the bottom panel must be added before `CentralPanel`.
    fn status_bar(&self, ctx: &egui::Context) {
        if self.status_line.is_empty() {
            return;
        }
        egui::TopBottomPanel::bottom("statusbar")
            .frame(egui::Frame::NONE.fill(Color32::from_rgb(0x1e, 0x1e, 0x1e)).inner_margin(2.0))
            .show(ctx, |ui| {
                ui.label(egui::RichText::new(&self.status_line).color(self.palette.fg));
            });
    }
    /// Left sidebar (MobaXterm style): a vertical icon rail + the active pane.
    fn side_bar(&mut self, ctx: &egui::Context) {
        if !self.sidebar_open {
            return;
        }
        egui::SidePanel::left("sidebar")
            .resizable(true)
            .default_width(260.0)
            .show(ctx, |ui| {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        self.rail_button(ui, SidebarMode::Sessions, "🗂", "Sessions");
                        self.rail_button(ui, SidebarMode::Explorer, "📁", "Explorer");
                        let remote_tip = if self.has_remote() {
                            "Remote files (SFTP)"
                        } else {
                            "Remote files (SFTP) — buka sesi SSH dengan SFTP dulu"
                        };
                        self.rail_button(ui, SidebarMode::Remote, "🛰", remote_tip);
                        self.rail_button(ui, SidebarMode::History, "🕘", "History");
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        ui.set_min_width(190.0);
                        match self.sidebar_mode {
                            SidebarMode::Sessions => self.ui_sessions(ui),
                            SidebarMode::Explorer => self.ui_explorer(ui),
                            SidebarMode::Remote => self.ui_remote(ui),
                            SidebarMode::History => self.ui_history(ui),
                        }
                    });
                });
            });
    }

    /// One rail icon; the active pane is highlighted.
    fn rail_button(&mut self, ui: &mut egui::Ui, mode: SidebarMode, icon: &str, tip: &str) {
        let active = self.sidebar_mode == mode;
        if ui.add(egui::Button::new(icon).selected(active)).on_hover_text(tip).clicked() {
            self.sidebar_mode = mode;
        }
    }

    fn ui_sessions(&mut self, ui: &mut egui::Ui) {
        let mut connect = None;
        let mut edit = None;
        let mut remove = None;

        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Sessions").strong());
            if ui.small_button("＋ New").clicked() {
                self.open_new_session_form();
            }
        });
        if self.session_spawn.is_none() {
            ui.weak("Membuka sesi baru tidak tersedia di jendela ini.");
        }
        ui.separator();

        egui::ScrollArea::vertical().show(ui, |ui| {
            for session in &self.sessions {
                let kind = SessionKind::from_id(&session.protocol);
                let icon = match kind {
                    SessionKind::Shell => ">_",
                    SessionKind::Ssh => "🔒",
                    SessionKind::Telnet => "📡",
                };
                let tip = if session.target.is_empty() {
                    format!("{} (shell lokal)", session.label)
                } else {
                    format!(
                        "{} — {}:{} [{}]",
                        session.label,
                        session.target,
                        session.port,
                        session.protocol
                    )
                };
                ui.horizontal(|ui| {
                    let badge = if session.sftp { " +SFTP" } else { "" };
                    let label = format!("{icon} {}{badge}", session.label);
                    if ui.button(label).on_hover_text(tip).clicked() {
                        connect = Some(session.clone());
                    }
                    if ui.small_button("✎").on_hover_text("edit").clicked() {
                        edit = Some(session.clone());
                    }
                    if ui.small_button("🗑").on_hover_text("delete").clicked() {
                        remove = Some(session.uuid.clone());
                    }
                });
            }
            if self.sessions.is_empty() {
                ui.weak("Belum ada session. Klik New untuk menambah.");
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
        ui.horizontal(|ui| {
            if ui.small_button("⬆").on_hover_text("parent folder").clicked() {
                navigate = Some(
                    std::path::Path::new(&self.explorer_path)
                        .parent()
                        .map(|p| p.to_string_lossy().into_owned()),
                );
            }
            ui.label(egui::RichText::new(short_path(&self.explorer_path)).strong())
                .on_hover_text(&self.explorer_path);
            if ui.small_button("⟳").clicked() {
                self.refresh_explorer();
            }
        });

        if let Some(err) = &self.explorer_error {
            ui.colored_label(Color32::LIGHT_RED, err);
        }

        let mut action = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (name, is_dir) in &self.explorer_entries {
                let icon = if *is_dir { "📁" } else { "📄" };
                if ui.selectable_label(false, format!("{icon} {name}")).clicked() {
                    action = Some((name.clone(), *is_dir));
                }
            }
        });

        if let Some((name, is_dir)) = action {
            let path = std::path::Path::new(&self.explorer_path).join(&name);
            let path = path.to_string_lossy().into_owned();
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
        self.tabs.get(self.active).is_some_and(|tab| tab.remote.is_some())
    }

    /// Opens the New Session dialog; shared by the sidebar, the toolbar and the menu.
    fn open_new_session_form(&mut self) {
        self.session_form = Some(SessionForm::new_ssh());
    }

    /// Open a saved session as a new tab through the protocol factory.
    fn open_session(&mut self, session: &crate::session::store::StoredSession) {
        let Some(session_spawn) = self.session_spawn.clone() else {
            self.show_status("tidak bisa membuka sesi baru pada jendela ini");
            return;
        };
        // A local Shell starts in the active tab's directory, same as Ctrl+Shift+T.
        let cwd =
            if session.protocol == SessionKind::Shell.id() { self.active_cwd() } else { None };
        match session_spawn(session, cwd) {
            Ok(opened) => {
                let title = session.label.clone();
                self.tabs.push(Tab::new(opened.session, opened.sftp, title));
                self.active = self.tabs.len() - 1;
            }
            Err(error) => self.show_status(&format!("{}: {error}", session.label)),
        }
    }

    /// Apply + persist the whole-window zoom (`text.zoomFactor`).
    fn set_zoom(&mut self, ctx: &egui::Context, factor: f32) {
        self.zoom = clamp_zoom(factor);
        ctx.set_zoom_factor(self.zoom);
        // One decimal only, so the JSON stays readable (f32 -> f64 would print 1.399999976158142).
        let stored: f64 = format!("{:.1}", self.zoom).parse().unwrap_or(1.0);
        let _ = self.profile.set_config_value("text.zoomFactor", serde_json::json!(stored));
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
        egui::Window::new(if form.uuid.is_empty() { "New Session" } else { "Edit Session" })
            .collapsible(false)
            .resizable(false)
            .default_width(440.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    for kind in SessionKind::all() {
                        if ui.selectable_label(form.kind() == kind, kind.name()).clicked() {
                            form.set_kind(kind);
                        }
                    }
                });
                ui.separator();
                egui::Frame::group(ui.style()).inner_margin(10.0).show(ui, |ui| {
                    ui.set_min_width(400.0);
                    let kind = form.kind();
                    if kind == SessionKind::Shell {
                        ui.label("Sesi shell lokal memakai `$SHELL`.");
                        ui.weak("Direktori awal mengikuti tab yang sedang aktif.");
                    }
                    if kind != SessionKind::Shell {
                        form_row(ui, "Host", |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut form.host)
                                    .hint_text("hostname atau IP")
                                    .desired_width(240.0),
                            );
                        });
                        form_row(ui, "Port", |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut form.port).desired_width(80.0),
                            );
                        });
                    }
                    if kind == SessionKind::Ssh {
                        form_row(ui, "User", |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut form.user)
                                    .hint_text("user")
                                    .desired_width(240.0),
                            );
                        });
                        form_row(ui, "Password", |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut form.password)
                                    .password(true)
                                    .hint_text("butuh master password untuk disimpan")
                                    .desired_width(240.0),
                            );
                        });
                        form_row(ui, "Key file", |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut form.key)
                                    .hint_text("~/.ssh/id_ed25519 (opsional)")
                                    .desired_width(240.0),
                            );
                        });
                    }
                    form_row(ui, "Label", |ui| {
                        let hint = if form.host.trim().is_empty() {
                            "nama sesi".to_owned()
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
                        ui.checkbox(&mut form.sftp, "Jelajah file remote lewat SFTP");
                        ui.weak("Membuka pane Remote di sidebar setelah sesi terhubung.");
                    }
                });
                if let Some(error) = &form.error {
                    ui.colored_label(Color32::LIGHT_RED, error);
                }
                // Password not sealed (no master password yet).
                if let Some(pending) = &self.pending_password
                    && pending.uuid == form.uuid
                {
                    ui.weak("Password dipakai untuk sesi ini saja; set master password agar tersimpan.");
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        save = ui.button("Save").clicked();
                        cancel = ui.button("Cancel").clicked();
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
                if self.pending_password.as_ref().is_some_and(|p| p.uuid == form.uuid) {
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
            return Err("host wajib diisi".to_owned());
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
                form.port.trim().parse().unwrap_or_else(|_| kind.default_port())
            },
            user: form.user.trim().to_owned(),
            term: "xterm-256color".to_owned(),
            key: form.key.trim().to_owned(),
            sftp: form.sftp && kind == SessionKind::Ssh,
            password: form.password.clone(),
            ..Default::default()
        };
        // Unsealed password is kept in memory only, never written to JSON.
        if !session.password.is_empty() {
            if let Ok(key) = std::env::var("NEOTERM_MASTER_PASSWORD") {
                self.profile
                    .seal_secrets(std::slice::from_mut(&mut session), &key)
                    .map_err(|error| error.to_string())?;
            } else {
                self.pending_password = Some(session.clone());
                session.password.clear();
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
                *existing = session;
            }
            None => self.sessions.push(session),
        }
        self.profile.save_sessions(&self.sessions).map_err(|error| error.to_string())
    }

    /// Remote pane: list `path` over SFTP for the active tab (no-op for local tabs).
    fn refresh_remote(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        tab.remote_loaded = true;
        let Some(client) = tab.remote.as_ref() else {
            return;
        };
        match client.list(&tab.remote_path) {
            Ok(entries) => {
                tab.remote_entries =
                    entries.into_iter().map(|entry| (entry.name, entry.dir, entry.size)).collect();
                tab.remote_error = None;
            }
            Err(error) => tab.remote_error = Some(error.to_string()),
        }
    }

    /// Remote pane: parent button, listing, and download on click.
    fn ui_remote(&mut self, ui: &mut egui::Ui) {
        if !self.has_remote() {
            ui.weak("Tab ini tidak punya pane SFTP.");
            ui.weak("Buat sesi SSH lalu centang \"Jelajah file remote lewat SFTP\".");
            return;
        }
        if !self.tabs[self.active].remote_loaded {
            self.refresh_remote();
        }

        let mut navigate: Option<String> = None;
        ui.horizontal(|ui| {
            if ui.small_button("⬆").on_hover_text("folder induk").clicked() {
                let path = self.tabs[self.active].remote_path.clone();
                navigate = crate::sftp::parent_of(&path);
            }
            let path = self.tabs[self.active].remote_path.clone();
            ui.label(egui::RichText::new(short_path(&path)).strong()).on_hover_text(&path);
            if ui.small_button("⟳").on_hover_text("refresh").clicked() {
                self.refresh_remote();
            }
        });
        if let Some(error) = &self.tabs[self.active].remote_error {
            ui.colored_label(Color32::LIGHT_RED, error);
        }

        let mut action = None;
        let entries = self.tabs[self.active].remote_entries.clone();
        egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
            for (name, is_dir, size) in &entries {
                let text = if *is_dir {
                    format!("📁 {name}")
                } else {
                    format!("📄 {name}  {}", human_size(*size))
                };
                if ui.selectable_label(false, text).on_hover_text(name).clicked() {
                    action = Some((name.clone(), *is_dir));
                }
            }
            if entries.is_empty() {
                ui.weak("(kosong)");
            }
        });

        let root = self.tabs[self.active].remote_path.clone();
        if let Some((name, is_dir)) = action {
            let path = crate::sftp::join(&root, &name);
            if is_dir {
                navigate = Some(path);
            } else {
                self.download_remote(&path);
            }
        }
        if let Some(target) = navigate {
            self.tabs[self.active].remote_path = target;
            self.refresh_remote();
        }
    }

    /// Download one remote file into `~/Downloads/neoterm` (SFTP `get`).
    fn download_remote(&mut self, remote: &str) {
        let name = remote.rsplit('/').next().unwrap_or("download").to_owned();
        let dir = std::env::var("HOME")
            .map(|home| std::path::PathBuf::from(home).join("Downloads/neoterm"));
        let Ok(dir) = dir else {
            self.show_status("$HOME tidak diketahui, unduhan dibatalkan");
            return;
        };
        let result = match self.tabs[self.active].remote.as_ref() {
            Some(client) => client.download(remote, &dir.join(&name)),
            None => return,
        };
        match result {
            Ok(report) => {
                let message =
                    format!("{name}: {} diunduh ke {}", human_size(report.bytes), dir.display());
                self.show_status(message.as_str());
            }
            Err(error) => {
                let message = format!("{name}: {error}");
                self.show_status(message.as_str());
            }
        }
    }


    fn ui_history(&mut self, ui: &mut egui::Ui) {
        ui.add(egui::TextEdit::singleline(&mut self.history_query).hint_text("filter history…"));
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
        if let Ok(mut sessions) = self.profile.load_sessions() {
            // Unseal password markers when the master password is available.
            if let Ok(master) = std::env::var("NEOTERM_MASTER_PASSWORD") {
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

    fn load_history(&mut self) {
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
                self.explorer_entries.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
                self.explorer_error = None;
            }
            Err(err) => self.explorer_error = Some(err.to_string()),
        }
    }


}


/// Shift `active` by `step`, wrapping over `count` tabs (Ctrl+Shift+Tab).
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
    let mut parts: Vec<&str> = path.trim_end_matches('/').rsplit('/').filter(|p| !p.is_empty()).collect();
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

/// `NEOTERM_SNAPSHOT=<file.ppm>` grabs a frame then exits; `NEOTERM_LOCK_IDLE_SECS=N` relocks after N idle seconds.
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

impl TermApp {
    fn new(
        session: Box<dyn Session>,
        lock: Option<LockState>,
        protocol: String,
        spawn: Option<Spawn>,
        session_spawn: Option<SessionSpawn>,
        cc: &eframe::CreationContext<'_>,
    ) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        install_system_fallback(&cc.egui_ctx);
        // Theme: `NEOTERM_THEME=<name>` picks `~/.wind/themes/<name>.theme`.
        let theme = match std::env::var("NEOTERM_THEME") {
            Ok(name) => Theme::load(&name).unwrap_or_else(|error| {
                eprintln!("neoterm: {error}; pakai tema terbundel");
                Theme::bundled().unwrap_or_else(|error| panic!("tema terbundel rusak: {error}"))
            }),
            Err(_) => Theme::bundled().unwrap_or_else(|error| panic!("tema terbundel rusak: {error}")),
        };
        let tabs = vec![Tab::new(session, None, String::new())];
        // Engine + menubar are built once; a broken config is skipped, the GUI keeps running.
        let (statusbar, menubar) = match Registry::bundled() {
            Ok(registry) => {
                let host = crate::script::Host { protocol: protocol.clone(), ..Default::default() };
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
        let mut app = Self {
            tabs,
            active: 0,
            spawn,
            statusbar,
            status_line: String::new(),
            status_at: Instant::now(),
            notice_at: None,
            last_activity: Instant::now(),
            // `NEOTERM_LOCK_IDLE_SECS=N`: relock after N idle seconds (0 = off).
            idle: Duration::from_secs(
                std::env::var("NEOTERM_LOCK_IDLE_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(0),
            ),
            protocol,
            font: FontId::monospace(14.0),
            palette: Palette::from_theme(&theme),
            theme,
            menubar,
            fullscreen: false,
            palette_open: false,
            palette_query: String::new(),
            about_open: false,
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
            lock,
            sidebar_open: std::env::var("NEOTERM_SIDEBAR").map(|v| v != "0").unwrap_or(true),
            sidebar_mode: match std::env::var("NEOTERM_SIDEBAR_MODE").unwrap_or_default().as_str() {
                "explorer" => SidebarMode::Explorer,
                "remote" => SidebarMode::Remote,
                "history" => SidebarMode::History,
                _ => SidebarMode::Sessions,
            },
            profile: Profile::open(
                std::env::var("NEOTERM_PROFILE").unwrap_or_else(|_| "default".to_owned()),
            ),
            sessions: Vec::new(),
            explorer_path: std::env::var("HOME").unwrap_or_else(|_| "/".to_owned()),
            explorer_entries: Vec::new(),
            explorer_error: None,
            explorer_loaded: false,
            history: Vec::new(),
            history_query: String::new(),
            session_spawn,
            session_form: None,
            pending_password: None,
            // `text.zoomFactor` from the profile (or `NEOTERM_ZOOM`), applied after `app` exists.
            zoom: 1.0,
        };
        app.refresh_status();
        app.reload_sessions();
        app.load_history();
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
        // `NEOTERM_SESSION_FORM=1`: open the New Session dialog at startup (used for snapshots).
        if std::env::var("NEOTERM_SESSION_FORM").is_ok() {
            app.open_new_session_form();
        }
        app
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
        } else if self.snapshot.as_ref().is_some_and(|s| s.frames >= s.at && !s.requested) {
            if let Some(snapshot) = self.snapshot.as_mut() {
                snapshot.requested = true;
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
    }

    /// Lock screen: covers the window until the master password is right (back content stays unpainted).
    fn lock_screen(&mut self, ctx: &egui::Context) {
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
                    ui.heading(format!("neoterm — profil {}", lock.profile.name));
                    ui.label("Layar terkunci. Masukkan master password.");
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut lock.input)
                            .password(true)
                            .desired_width(240.0),
                    );
                    field.request_focus();
                    ui.add_space(8.0);
                    let submitted = ui.button("Unlock").clicked()
                        || ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
                    if submitted {
                        lock.attempt();
                    }
                    if let Some(error) = &lock.error {
                        ui.label(egui::RichText::new(error).color(Color32::LIGHT_RED));
                    }
                });
            });
    }
}

impl eframe::App for TermApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.session().poll_exit() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        self.snapshot(ctx);

        // Our zoom is authoritative: egui's own Ctrl +/- handling would fight the saved value.
        ctx.set_zoom_factor(self.zoom);

        // Idle auto-lock: relock (terminal hidden) after N seconds without activity.
        if self.idle > Duration::ZERO
            && self.lock.as_ref().is_some_and(|lock| lock.unlocked)
            && self.last_activity.elapsed() >= self.idle
            && let Some(lock) = self.lock.as_mut()
        {
            lock.relock();
        }
        if ctx.input(|i| !i.events.is_empty()) {
            self.last_activity = Instant::now();
        }

        // Locked: hide the terminal and only capture the password.
        if self.lock.as_ref().is_some_and(|lock| !lock.unlocked) {
            self.lock_screen(ctx);
            ctx.request_repaint_after(Duration::from_millis(50));
            return;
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
        // Ctrl+Shift+T/W/Tab: new/close/next tab (egui-winit does not translate these).
        let tab_keys = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::T),
                i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::W),
                i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab),
            )
        });
        if tab_keys.0 {
            self.new_tab(ctx);
        }
        if tab_keys.1 {
            self.close_tab(self.active, ctx);
        }
        if tab_keys.2 {
            self.cycle_tab(1);
        }
        // Ctrl+Shift+B: toggle the sidebar (WindTerm-style left panel).
        if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::B)) {
            self.sidebar_open = !self.sidebar_open;
        }
        if self.tabs.is_empty() {
            return;
        }

        self.menu_bar(ctx);
        self.tab_bar(ctx);
        self.side_bar(ctx);
        // The dialog is drawn here, not inside `side_bar`: the toolbar `+` must work with the sidebar hidden.
        self.session_editor(ctx);

        let (cell_w, cell_h) = Self::cell_size(ctx, &self.font);
        let (mode, title) = {
            let screen = self.screen();
            (screen.mode(), screen.events().title())
        };
        if title != self.tabs[self.active].title && !title.is_empty() {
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

        let modifiers = ctx.input(|i| i.modifiers);
        let events = ctx.input(|i| i.events.clone());
        // An open dialog owns the keyboard, not the PTY behind it.
        let dialog_open = self.find_open
            || self.palette_open
            || self.session_form.is_some()
            || self.about_open;
        let (input, copy) = if dialog_open {
            (Vec::new(), false)
        } else {
            encode_all(&events, mode, modifiers)
        };

        if copy
            && let Some(text) = self.screen().selection_text()
            && !text.is_empty()
        {
            ctx.copy_text(text);
        }

        if !input.is_empty() {
            let _ = self.session().write(&input);
        }

        // Answer engine requests (OSC 52/size/color) + apply OSC 52 writes.
        {
            let screen = Arc::clone(&self.tabs[self.active].screen);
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

        // The JS statusbar recomputes every 500 ms (costly); the title follows the active tab.
        if self.status_at.elapsed() >= Duration::from_millis(500) {
            self.refresh_status();
        }
        self.status_bar(ctx);

        let palette_bg = self.palette.bg;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(palette_bg))
            .show(ctx, |ui| {
                let area = ui.max_rect();
                // The grid leaves a right strip for the scrollbar so columns stay stable.
                let grid = Rect::from_min_max(
                    area.min,
                    Pos2::new((area.max.x - SCROLLBAR_WIDTH).max(area.min.x), area.max.y),
                );
                let columns = ((grid.width() / cell_w).floor() as usize).max(2);
                let rows = ((grid.height() / cell_h).floor() as usize).max(1);
                let stale = {
                    let screen = self.screen();
                    screen.columns() != columns || screen.screen_lines() != rows
                };
                if stale {
                    let _ = self.session().resize(columns as u16, rows as u16);
                }
                self.paint(ui, area, grid, cell_w, cell_h);
                self.pointer(ui, area, grid, cell_w, cell_h, mode);
            });

        // ponytail: repaint at 60fps; switch to a reader-thread wake-up if CPU is wasteful.
        ctx.request_repaint_after(Duration::from_millis(16));
    }
}


impl TermApp {
    fn paint(&self, ui: &egui::Ui, area: Rect, grid: Rect, cell_w: f32, cell_h: f32) {
        let rect = grid;
        let painter = ui.painter();
        let screen = self.screen();
        let columns = screen.columns();

        for row in 0..screen.screen_lines() {
            let y = rect.min.y + row as f32 * cell_h;
            let mut col = 0;
            while col < columns {
                let cell = screen.cell(row, col);
                if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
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
                    painter.rect_filled(Rect::from_min_size(pos, Vec2::new(width, cell_h)), 0.0, style.bg);
                }
                if !text.trim().is_empty() {
                    painter.text(pos, Align2::LEFT_TOP, &text, self.font.clone(), style.fg);
                }
                if style.underline || style.strike {
                    let line_y = if style.strike { y + cell_h * 0.5 } else { y + cell_h - 1.0 };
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
            Self::highlight(painter, grid, cell_w, cell_h, columns, lines, range, selection_color());
        }
        if let Some(range) = self.find_range {
            Self::highlight(painter, grid, cell_w, cell_h, columns, lines, range, find_color());
        }

        // Scrollbar: only when there is scrollback (the alt screen has none).
        if !screen.alt_screen() && screen.history_size() > 0 {
            let track =
                Rect::from_min_max(Pos2::new(area.max.x - SCROLLBAR_WIDTH, area.min.y), area.max);
            painter.rect_filled(track, 0.0, Color32::from_rgb(0x18, 0x18, 0x18));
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
                Color32::from_rgb(0x50, 0x5a, 0x70),
            );
        }

        let (cursor_row, cursor_col) = screen.cursor();
        if cursor_row >= 0
            && (cursor_row as usize) < screen.screen_lines()
            && screen.mode().contains(TermMode::SHOW_CURSOR)
        {
            let pos = Pos2::new(
                rect.min.x + cursor_col as f32 * cell_w,
                rect.min.y + cursor_row as f32 * cell_h,
            );
            painter.rect_stroke(
                Rect::from_min_size(pos, Vec2::new(cell_w, cell_h)),
                0.0,
                Stroke::new(1.0, self.palette.cursor),
                StrokeKind::Inside,
            );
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
            let end = if row == last { end_col.min(columns - 1) } else { columns - 1 };
            let min =
                Pos2::new(grid.min.x + start as f32 * cell_w, grid.min.y + row as f32 * cell_h);
            let size = Vec2::new(end.saturating_sub(start) as f32 * cell_w + cell_w, cell_h);
            painter.rect_filled(Rect::from_min_size(min, size), 0.0, color);
        }
    }

    /// Find bar: Enter = next, Shift+Enter = previous, Esc = close (regex).
    fn find_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("find")
            .frame(
                egui::Frame::NONE
                    .fill(Color32::from_rgb(0x1e, 0x1e, 0x1e))
                    .inner_margin(4.0),
            )
            .show(ctx, |ui| {
                let (changed, next, previous, escape) = ui
                    .horizontal(|ui| {
                        ui.label("Find:");
                        let text = ui.add(
                            egui::TextEdit::singleline(&mut self.query)
                                .hint_text("regex")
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
    fn pointer(
        &mut self,
        ui: &egui::Ui,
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
                let grab = ui.interact(track, ui.id().with("scrollbar"), egui::Sense::click_and_drag());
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

        let response = ui.interact(grid, ui.id().with("grid"), egui::Sense::click_and_drag());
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
        if let Some(pos) = response.hover_pos().or_else(|| response.interact_pointer_pos()) {
            (row, col) = cell(pos);
        }

        let scroll = ui.input(|i| i.raw_scroll_delta.y);
        if scroll != 0.0 {
            let lines = (scroll / cell_h).round() as i32;
            let lines = if lines == 0 { scroll.signum() as i32 } else { lines };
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
                if down && delta != Vec2::ZERO && mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION)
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
        if let Some(link) = &link {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            response.clone().on_hover_text(link.uri());
            if response.clicked() && ui.input(|i| i.modifiers.ctrl) {
                open_link(link.uri());
                opened_link = true;
            }
        }

        // Middle click = paste the X11 primary selection (when the program does not use the mouse).
        if !mode.intersects(TermMode::MOUSE_MODE)
            && response.clicked_by(egui::PointerButton::Middle)
        {
            let primary = clipboard_read(true);
            if !primary.is_empty() {
                let _ = self.session().write(&paste_bytes(&primary, mode));
            }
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
        } else if response.drag_stopped() && let Some(text) = self.screen().selection_text() {
            // Copy on select into the X11 primary selection so other apps can middle-click paste.
            clipboard_write(&text, true);
        } else if response.triple_clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let (row, _) = cell(pos);
                self.screen()
                    .selection_start(row, 0, SelectionType::Lines);
            }
        } else if response.double_clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let (row, col) = cell(pos);
                self.screen()
                    .selection_start(row, col, SelectionType::Semantic);
            }
        } else if response.clicked() && !opened_link {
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


/// PTY bytes for one frame of events + a copy flag for the selection (Shift = local clipboard).
fn encode_all(events: &[egui::Event], mode: TermMode, modifiers: Modifiers) -> (Vec<u8>, bool) {
    let mut bytes = Vec::new();
    let mut copy = false;
    for event in events {
        match event {
            egui::Event::Copy if !modifiers.shift => bytes.extend_from_slice(b"\x03"),
            egui::Event::Cut if !modifiers.shift => bytes.extend_from_slice(b"\x18"),
            egui::Event::Copy | egui::Event::Cut => copy = true,
            egui::Event::Paste(text) if modifiers.shift => bytes.extend_from_slice(&paste_bytes(text, mode)),
            egui::Event::Paste(_) => bytes.push(0x16),
            event => bytes.extend(encode(event, mode)),
        }
    }
    (bytes, copy)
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

/// Clamp a zoom factor into `ZOOM_MIN..=ZOOM_MAX`, rounded to the step.
fn clamp_zoom(factor: f32) -> f32 {
    let stepped = (factor / ZOOM_STEP).round() * ZOOM_STEP;
    stepped.clamp(ZOOM_MIN, ZOOM_MAX)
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
        egui::Event::Key { key, pressed: true, modifiers, .. } => {
            key_bytes(*key, *modifiers, mode).unwrap_or_default()
        }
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

    /// `self.screen()` is one `MutexGuard`; two calls in one statement self-deadlock, so the window freezes.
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
        assert_eq!(encode(&egui::Event::Text("né".into()), TermMode::NONE), "né".as_bytes());
    }

    #[test]
    fn enter_and_backspace_use_ascii_variants() {
        assert_eq!(encode(&key(Key::Enter, Modifiers::NONE), TermMode::NONE), b"\r");
        assert_eq!(encode(&key(Key::Backspace, Modifiers::NONE), TermMode::NONE), b"\x7f");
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
        assert_eq!(encode(&key(Key::C, Modifiers::CTRL), TermMode::NONE), b"\x03");
        assert_eq!(encode(&key(Key::D, Modifiers::CTRL), TermMode::NONE), b"\x04");
        assert_eq!(encode(&key(Key::Space, Modifiers::CTRL), TermMode::NONE), b"\0");
    }

    #[test]
    fn alt_letters_get_escape_prefix() {
        assert_eq!(encode(&key(Key::B, Modifiers::ALT), TermMode::NONE), b"\x1bb");
    }

    #[test]
    fn plain_letters_are_left_to_text_events() {
        assert!(encode(&key(Key::A, Modifiers::NONE), TermMode::NONE).is_empty());
    }

    #[test]
    fn function_keys_and_shift_tab() {
        assert_eq!(encode(&key(Key::F5, Modifiers::NONE), TermMode::NONE), b"\x1b[15~");
        assert_eq!(encode(&key(Key::Tab, Modifiers::SHIFT), TermMode::NONE), b"\x1b[Z");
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
        let (bytes, copy) = encode_all(&[egui::Event::Copy], TermMode::NONE, Modifiers::CTRL);
        assert_eq!(bytes, b"\x03");
        assert!(!copy);

        let (bytes, copy) = encode_all(
            &[egui::Event::Copy],
            TermMode::NONE,
            Modifiers::CTRL | Modifiers::SHIFT,
        );
        assert!(bytes.is_empty());
        assert!(copy);
    }

    #[test]
    fn ctrl_v_is_literal_and_shift_v_pastes() {
        let (bytes, _) = encode_all(
            &[egui::Event::Paste("x".into())],
            TermMode::NONE,
            Modifiers::CTRL,
        );
        assert_eq!(bytes, b"\x16");

        let (bytes, _) = encode_all(
            &[egui::Event::Paste("x".into())],
            TermMode::BRACKETED_PASTE,
            Modifiers::CTRL | Modifiers::SHIFT,
        );
        assert_eq!(bytes, b"\x1b[200~x\x1b[201~");
    }

    #[test]
    fn mouse_uses_sgr_when_enabled_and_x10_otherwise() {
        assert_eq!(mouse_bytes(TermMode::SGR_MOUSE, 0, 0, 0, true), b"\x1b[<0;1;1M");
        assert_eq!(mouse_bytes(TermMode::SGR_MOUSE, 0, 0, 0, false), b"\x1b[<0;1;1m");
        assert_eq!(mouse_bytes(TermMode::NONE, 0, 1, 2, true), b"\x1b[M\x20\x22\x23");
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

/// CJK fallback font from fontconfig so non-Latin characters are not tofu.
fn install_system_fallback(ctx: &egui::Context) {
    let Some(path) = cjk_font_path() else {
        return;
    };
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    fonts
        .font_data
        .insert("system-cjk".to_owned(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
    for family in [egui::FontFamily::Monospace, egui::FontFamily::Proportional] {
        fonts.families.entry(family).or_default().push("system-cjk".to_owned());
    }
    ctx.set_fonts(fonts);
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
