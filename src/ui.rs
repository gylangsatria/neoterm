//! Renderer egui untuk satu sesi + input keyboard → byte PTY.
//!
//! Cell digambar per-run (bukan per-cell) supaya satu baris jarang lebih dari
//! beberapa galley. Font memakai monospace bawaan egui, tanpa fontconfig.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use alacritty_terminal::selection::SelectionType;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use eframe::egui::{
    self, Align2, Color32, FontId, Key, Modifiers, Pos2, Rect, Stroke, StrokeKind, Vec2,
};

use crate::pty::LocalSession;
use crate::term::Screen;

pub fn run(
    program: &str,
    args: &[String],
    columns: u16,
    rows: u16,
) -> Result<(), Box<dyn std::error::Error>> {
    let session = LocalSession::spawn(program, args, columns, rows)?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("neoterm")
            .with_inner_size([960.0, 600.0])
            .with_min_inner_size([160.0, 80.0]),
        ..Default::default()
    };
    eframe::run_native(
        "neoterm",
        options,
        Box::new(move |cc| Ok(Box::new(TermApp::new(session, cc)))),
    )?;
    Ok(())
}

struct Palette {
    fg: Color32,
    bg: Color32,
    cursor: Color32,
    ansi: [Color32; 16],
}

impl Default for Palette {
    fn default() -> Self {
        // xterm default: 16 warna ANSI.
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

/// Lebar strip scrollbar di tepi kanan.
const SCROLLBAR_WIDTH: f32 = 8.0;
/// Overlay seleksi & match pencarian.
fn selection_color() -> Color32 {
    Color32::from_rgba_unmultiplied(0x5c, 0x7c, 0xc8, 0x80)
}

fn find_color() -> Color32 {
    Color32::from_rgba_unmultiplied(0xd0, 0x90, 0x20, 0xa0)
}

struct TermApp {
    session: LocalSession,
    screen: Arc<Mutex<Screen>>,
    font: FontId,
    palette: Palette,
    title: String,
    snapshot: Option<Snapshot>,
    /// Bar pencarian (Ctrl+Shift+F): `find_open` menyembunyikan input keyboard
    /// dari PTY, `find_range` match saat ini dalam koordinat viewport.
    find_open: bool,
    find_focus: bool,
    query: String,
    find_error: Option<String>,
    find_range: Option<(i32, usize, i32, usize)>,
}

/// `NEOTERM_SNAPSHOT=<file.ppm>`: ambil satu frame lalu keluar. Dipakai untuk
/// memverifikasi renderer tanpa perlu screenshot tool di host.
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
    fn new(session: LocalSession, cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        install_system_fallback(&cc.egui_ctx);
        Self {
            screen: session.screen(),
            session,
            font: FontId::monospace(14.0),
            palette: Palette::default(),
            title: String::new(),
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
        }
    }

    /// Lebar & tinggi satu cell, dari metrik font monospace.
    fn cell_size(ctx: &egui::Context, font: &FontId) -> (f32, f32) {
        ctx.fonts_mut(|f| (f.glyph_width(font, 'M').max(1.0), f.row_height(font)))
    }

    /// Minta satu screenshot setelah beberapa frame, tulis PPM, lalu tutup.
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
}

impl eframe::App for TermApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.session.poll_exit() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        self.snapshot(ctx);

        let (cell_w, cell_h) = Self::cell_size(ctx, &self.font);
        let (mode, title) = {
            let screen = self.screen.lock().unwrap();
            (screen.mode(), screen.events().title())
        };
        if title != self.title && !title.is_empty() {
            self.title = title.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }

        // Ctrl+Shift+F: buka/tutup bar pencarian. egui-winit tidak menerjemahkan
        // kombinasi ini, jadi aman di-consume di sini.
        if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::F)) {
            self.find_open = !self.find_open;
            self.find_focus = self.find_open;
            if !self.find_open {
                self.close_find();
            }
        }

        let modifiers = ctx.input(|i| i.modifiers);
        let events = ctx.input(|i| i.events.clone());
        // Saat bar pencarian terbuka, ketikan jadi milik bar, bukan PTY.
        let (input, copy) = if self.find_open {
            (Vec::new(), false)
        } else {
            encode_all(&events, mode, modifiers)
        };

        if copy {
            if let Some(text) = self.screen.lock().unwrap().selection_text() {
                if !text.is_empty() {
                    ctx.copy_text(text);
                }
            }
        }

        if !input.is_empty() {
            let _ = self.session.write(&input);
        }

        if self.find_open {
            self.find_bar(ctx);
        }

        let palette_bg = self.palette.bg;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(palette_bg))
            .show(ctx, |ui| {
                let area = ui.max_rect();
                // Grid menyisakan strip kanan untuk scrollbar supaya kolom stabil.
                let grid = Rect::from_min_max(
                    area.min,
                    Pos2::new((area.max.x - SCROLLBAR_WIDTH).max(area.min.x), area.max.y),
                );
                let columns = ((grid.width() / cell_w).floor() as usize).max(2);
                let rows = ((grid.height() / cell_h).floor() as usize).max(1);
                let stale = {
                    let screen = self.screen.lock().unwrap();
                    screen.columns() != columns || screen.screen_lines() != rows
                };
                if stale {
                    let _ = self.session.resize(columns as u16, rows as u16);
                }
                self.paint(ui, area, grid, cell_w, cell_h);
                self.pointer(ui, area, grid, cell_w, cell_h, mode);
            });

        // ponytail: repaint tetap 60fps; ganti dengan wake-up dari reader thread
        // (Event proxy) kalau konsumsi CPU jadi masalah.
        ctx.request_repaint_after(Duration::from_millis(16));
    }
}


impl TermApp {
    fn paint(&self, ui: &egui::Ui, area: Rect, grid: Rect, cell_w: f32, cell_h: f32) {
        let rect = grid;
        let painter = ui.painter();
        let screen = self.screen.lock().unwrap();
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

        // Seleksi & match pencarian digambar di atas teks (bukan mengubah warna
        // cell) supaya tidak perlu menghitung ulang style per cell.
        let lines = screen.screen_lines();
        if let Some(range) = screen.selection_rows() {
            Self::highlight(painter, grid, cell_w, cell_h, columns, lines, range, selection_color());
        }
        if let Some(range) = self.find_range {
            Self::highlight(painter, grid, cell_w, cell_h, columns, lines, range, find_color());
        }

        // Scrollbar: hanya kalau ada scrollback (alt-screen tidak punya).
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

    /// Kotak highlight untuk rentang viewport (baris awal, kolom awal, baris
    /// akhir, kolom akhir) dengan akhir inklusif.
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

    /// Bar pencarian di atas grid: Enter = berikutnya, Shift+Enter = sebelumnya,
    /// Esc = tutup. Pola dianggap regex (case-insensitive selama tanpa huruf besar).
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
        match self.screen.lock().unwrap().find(&query, forward) {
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
        self.screen.lock().unwrap().clear_search();
    }

    /// Mouse: scrollbar, reporting ke PTY kalau program memintanya, kalau tidak
    /// jadi seleksi lokal. Wheel: tombol 64/65, panah di alt-screen, atau scrollback.
    fn pointer(
        &mut self,
        ui: &egui::Ui,
        area: Rect,
        grid: Rect,
        cell_w: f32,
        cell_h: f32,
        mode: TermMode,
    ) {
        // Scrollbar dulu: klik/drag di strip kanan menggeser viewport, dan
        // interaksi di strip itu tidak boleh ikut jadi seleksi.
        if !mode.contains(TermMode::ALT_SCREEN) {
            let history = self.screen.lock().unwrap().history_size();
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
                    self.screen.lock().unwrap().set_display_offset(offset);
                }
                if grab.hovered() || grab.dragged() {
                    return;
                }
            }
        }

        let response = ui.interact(grid, ui.id().with("grid"), egui::Sense::click_and_drag());
        let (columns, rows) = {
            let screen = self.screen.lock().unwrap();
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
                    let _ = self.session.write(&bytes);
                }
            } else if mode.contains(TermMode::ALT_SCREEN) {
                // Alt-screen tanpa mouse reporting: wheel jadi tombol panah.
                let seq: &[u8] = if lines > 0 { b"\x1b[A" } else { b"\x1b[B" };
                let mut bytes = Vec::new();
                for _ in 0..lines.unsigned_abs() {
                    bytes.extend_from_slice(seq);
                }
                let _ = self.session.write(&bytes);
            } else {
                self.screen.lock().unwrap().scroll(lines);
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
                // Drag = motion dengan tombol ditahan (kode 32 + tombol).
                if down && delta != Vec2::ZERO && mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION)
                {
                    bytes.extend(mouse_bytes(mode, 32 + code, col, row, true));
                }
                if released {
                    bytes.extend(mouse_bytes(mode, code, col, row, false));
                }
            }
            if !bytes.is_empty() {
                let _ = self.session.write(&bytes);
            }
            return;
        }

        // Hyperlink OSC 8: Ctrl+klik buka di browser. ponytail: belum ada sniffing
        // URL polos di teks; tambah kalau memang diperlukan.
        let link = self.screen.lock().unwrap().cell(row, col).hyperlink();
        let mut opened_link = false;
        if let Some(link) = &link {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            response.clone().on_hover_text(link.uri());
            if response.clicked() && ui.input(|i| i.modifiers.ctrl) {
                open_link(link.uri());
                opened_link = true;
            }
        }

        // Shift+drag memperluas seleksi yang sudah ada, bukan memulai yang baru.
        let shift = ui.input(|i| i.modifiers.shift);
        let extending = shift && self.screen.lock().unwrap().has_selection();
        if response.drag_started() && !extending {
            if let Some(pos) = response.interact_pointer_pos() {
                let (row, col) = cell(pos);
                self.screen
                    .lock()
                    .unwrap()
                    .selection_start(row, col, SelectionType::Simple);
            }
        } else if response.dragged() {
            if let Some(pos) = response.interact_pointer_pos() {
                let (row, col) = cell(pos);
                let mut screen = self.screen.lock().unwrap();
                // Autoscroll: pointer di luar grid menyeret viewport 1 baris/frame,
                // seleksi tetap menempel di baris tepi karena `cell` meng-clamp.
                if pos.y < grid.min.y {
                    screen.scroll(1);
                } else if pos.y > grid.max.y {
                    screen.scroll(-1);
                }
                screen.selection_update(row, col);
            }
        } else if response.triple_clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let (row, _) = cell(pos);
                self.screen
                    .lock()
                    .unwrap()
                    .selection_start(row, 0, SelectionType::Lines);
            }
        } else if response.double_clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let (row, col) = cell(pos);
                self.screen
                    .lock()
                    .unwrap()
                    .selection_start(row, col, SelectionType::Semantic);
            }
        } else if response.clicked() && !opened_link {
            self.screen.lock().unwrap().selection_clear();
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

    /// 16 ANSI, lalu 6×6×6 color cube, lalu 24 abu-abu (xterm).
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


/// Byte untuk PTY dari seluruh event satu frame, plus flag "salin seleksi ke
/// clipboard".
///
/// `egui-winit` menerjemahkan Ctrl+C/X/V jadi `Copy`/`Cut`/`Paste` sebelum
/// sampai ke sini, jadi batasnya digeser ke Shift: tanpa Shift = perilaku
/// terminal (SIGINT/literal), dengan Shift = clipboard lokal.
fn encode_all(events: &[egui::Event], mode: TermMode, modifiers: Modifiers) -> (Vec<u8>, bool) {
    let mut bytes = Vec::new();
    let mut copy = false;
    for event in events {
        match event {
            egui::Event::Copy if !modifiers.shift => bytes.extend_from_slice(b"\x03"),
            egui::Event::Cut if !modifiers.shift => bytes.extend_from_slice(b"\x18"),
            egui::Event::Copy | egui::Event::Cut => copy = true,
            egui::Event::Paste(text) if modifiers.shift => {
                if mode.contains(TermMode::BRACKETED_PASTE) {
                    bytes.extend_from_slice(b"\x1b[200~");
                    bytes.extend_from_slice(text.as_bytes());
                    bytes.extend_from_slice(b"\x1b[201~");
                } else {
                    bytes.extend_from_slice(text.as_bytes());
                }
            }
            egui::Event::Paste(_) => bytes.push(0x16),
            event => bytes.extend(encode(event, mode)),
        }
    }
    (bytes, copy)
}

/// Buka URL lewat opener platform. ponytail: Linux saja (`xdg-open`); pakai crate
/// `open` kalau macOS/Windows ikut disupport.
fn open_link(uri: &str) {
    let _ = std::process::Command::new("xdg-open").arg(uri).spawn();
}

/// Offset scrollback dari posisi y di track: atas track = baris paling lama,
/// bawah = baris terbaru (offset 0).
fn offset_from_y(y: f32, track: Rect, history: usize) -> usize {
    let frac = ((y - track.min.y) / track.height()).clamp(0.0, 1.0);
    ((1.0 - frac) * history as f32).round() as usize
}

/// Urutan mouse X10 atau SGR (kolom/baris 1-based, seperti protokol xterm).
fn mouse_bytes(mode: TermMode, button: u8, col: usize, row: usize, press: bool) -> Vec<u8> {
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if press { 'M' } else { 'm' };
        format!("\x1b[<{};{};{}{end}", button, col + 1, row + 1).into_bytes()
    } else {
        // X10 tidak bisa membedakan press/release dan mentok di 223.
        let col = 33 + (col.min(222) as u8);
        let row = 33 + (row.min(222) as u8);
        vec![0x1b, b'[', b'M', 32 + button, col, row]
    }
}

/// Terjemahkan satu event egui jadi byte untuk PTY.
fn encode(event: &egui::Event, mode: TermMode) -> Vec<u8> {
    match event {
        egui::Event::Text(text) => text.as_bytes().to_vec(),
        egui::Event::Key { key, pressed: true, modifiers, .. } => {
            key_bytes(*key, *modifiers, mode).unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

/// Tombol non-teks + kombinasi Ctrl/Alt. Tombol biasa dibiarkan `None` supaya
/// `Event::Text` yang mengirim (kalau tidak, satu ketikan jadi dua).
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

/// Ctrl+<char> mengikuti tabel ASCII control.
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
        assert_eq!(offset_from_y(500.0, track, 100), 0); // bawah = terbaru
        assert_eq!(offset_from_y(100.0, track, 100), 100); // atas = paling lama
        assert_eq!(offset_from_y(300.0, track, 100), 50);
        assert_eq!(offset_from_y(9999.0, track, 100), 0); // clamp di luar track
    }
}


/// PPM P6: bisa dibaca ImageMagick tanpa menambah dependency PNG.
fn write_ppm(path: &str, image: &egui::ColorImage) -> std::io::Result<()> {
    let [width, height] = image.size;
    let mut out = Vec::with_capacity(16 + width * height * 3);
    out.extend_from_slice(format!("P6\n{width} {height}\n255\n").as_bytes());
    for pixel in &image.pixels {
        out.extend_from_slice(&[pixel.r(), pixel.g(), pixel.b()]);
    }
    std::fs::write(path, out)
}

/// Tambahkan fallback CJK dari fontconfig supaya karakter di luar font bawaan
/// egui tidak jadi tofu. Gagal senyap kalau `fc-list` / font tidak ada.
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

/// `fc-match` mengembalikan font default yang belum tentu punya glyph CJK,
/// jadi pakai `fc-list :lang=zh` (yang memang memfilter cakupan).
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
