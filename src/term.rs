//! Engine terminal headless: wrapper tipis di atas `alacritty_terminal`.
//!
//! Tidak ada rendering di sini. Renderer (`egui`, nanti) membaca `Screen` yang
//! sama, begitu juga test dan `--replay`.

use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::Processor;

/// Event engine yang kita pedulikan: balasan query ke PTY, judul, bell.
#[derive(Clone, Default)]
pub struct Events(Arc<Mutex<Captured>>);

#[derive(Default)]
struct Captured {
    /// Byte yang harus dikirim balik ke PTY (jawaban DA/DSR/OSC 10/11).
    replies: Vec<u8>,
    title: String,
    bells: usize,
}

impl Events {
    /// Ambil dan kosongkan balasan yang menunggu dikirim ke PTY.
    pub fn take_replies(&self) -> Vec<u8> {
        std::mem::take(&mut self.0.lock().unwrap().replies)
    }

    pub fn title(&self) -> String {
        self.0.lock().unwrap().title.clone()
    }

    pub fn bells(&self) -> usize {
        self.0.lock().unwrap().bells
    }
}

impl EventListener for Events {
    fn send_event(&self, event: Event) {
        let mut captured = self.0.lock().unwrap();
        match event {
            Event::PtyWrite(text) => captured.replies.extend_from_slice(text.as_bytes()),
            Event::Title(title) => captured.title = title,
            Event::Bell => captured.bells += 1,
            _ => {}
        }
    }
}

/// Grid + mode + cursor. Satu `Screen` = satu sesi terminal.
pub struct Screen {
    term: Term<Events>,
    parser: Processor,
    events: Events,
    columns: usize,
    screen_lines: usize,
}

impl Screen {
    pub fn new(columns: usize, screen_lines: usize, history: usize) -> Self {
        let size = TermSize::new(columns, screen_lines);
        let events = Events::default();
        let config = Config { scrolling_history: history, ..Config::default() };
        Self {
            term: Term::new(config, &size, events.clone()),
            parser: Processor::new(),
            events,
            columns,
            screen_lines,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
    }

    /// Geser viewport ke scrollback; positif = ke baris lama.
    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(alacritty_terminal::grid::Scroll::Delta(lines));
    }

    pub fn resize(&mut self, columns: usize, screen_lines: usize) {
        self.columns = columns;
        self.screen_lines = screen_lines;
        self.term.resize(TermSize::new(columns, screen_lines));
    }

    pub fn columns(&self) -> usize {
        self.columns
    }

    pub fn screen_lines(&self) -> usize {
        self.screen_lines
    }

    pub fn history_size(&self) -> usize {
        self.term.grid().history_size()
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    pub fn alt_screen(&self) -> bool {
        self.mode().contains(TermMode::ALT_SCREEN)
    }

    pub fn events(&self) -> Events {
        self.events.clone()
    }

    /// Posisi cursor relatif viewport; baris bisa negatif kalau viewport
    /// sedang di-scroll ke atas.
    pub fn cursor(&self) -> (i32, usize) {
        let content = self.term.renderable_content();
        let point = content.cursor.point;
        (point.line.0 + content.display_offset as i32, point.column.0)
    }

    fn line(&self, row: usize) -> Line {
        Line(row as i32 - self.term.grid().display_offset() as i32)
    }

    pub fn cell(&self, row: usize, col: usize) -> Cell {
        self.term.grid()[self.line(row)][Column(col)].clone()
    }

    /// Satu baris viewport, selebar `columns()`. Cell wide char menyisakan
    /// spasi di kolom keduanya (`Flags::WIDE_CHAR_SPACER`).
    pub fn row_text(&self, row: usize) -> String {
        let grid = self.term.grid();


        let line = self.line(row);
        (0..self.columns).map(|col| grid[line][Column(col)].c).collect()
    }

    /// Titik grid untuk (row, col) viewport; baris negatif = scrollback.
    fn point(&self, row: usize, col: usize) -> Point {
        Point::new(self.line(row), Column(col))
    }

    pub fn selection_start(&mut self, row: usize, col: usize, ty: SelectionType) {
        let point = self.point(row, col);
        self.term.selection = Some(Selection::new(ty, point, Side::Left));
    }

    pub fn selection_update(&mut self, row: usize, col: usize) {
        let point = self.point(row, col);
        if let Some(selection) = self.term.selection.as_mut() {
            selection.update(point, Side::Right);
        }
    }

    pub fn selection_clear(&mut self) {
        self.term.selection = None;
    }

    pub fn selection_text(&self) -> Option<String> {
        self.term.selection_to_string()
    }

    /// Rentang seleksi di koordinat viewport: (baris awal, kolom awal, baris
    /// akhir, kolom akhir). `None` kalau tidak ada seleksi atau seluruhnya di
    /// luar grid.
    pub fn selection_rows(&self) -> Option<(i32, usize, i32, usize)> {
        let range = self.term.selection.as_ref()?.to_range(&self.term)?;
        let offset = self.term.grid().display_offset() as i32;
        Some((
            range.start.line.0 + offset,
            range.start.column.0,
            range.end.line.0 + offset,
            range.end.column.0,
        ))
    }

    /// State yang bisa di-assert: header + isi layar.
    pub fn dump(&self) -> String {
        let (row, col) = self.cursor();
        let mut out = format!(
            "size={}x{} cursor=({row},{col}) alt={} wrap={} history={}",
            self.columns,
            self.screen_lines,
            self.alt_screen(),
            self.mode().contains(TermMode::LINE_WRAP),
            self.history_size(),
        );
        for row in 0..self.screen_lines {
            out.push('\n');
            out.push_str(self.row_text(row).trim_end());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::term::cell::Flags;

    fn screen() -> Screen {
        Screen::new(10, 5, 100)
    }

    #[test]
    fn prints_and_advances_cursor() {
        let mut s = screen();
        s.feed(b"hi");
        assert_eq!(s.row_text(0), "hi        ");
        assert_eq!(s.cursor(), (0, 2));
    }

    #[test]
    fn cup_positions_cursor() {
        let mut s = screen();
        s.feed(b"\x1b[3;5H");
        assert_eq!(s.cursor(), (2, 4));
    }

    #[test]
    fn erase_line_clears_to_end() {
        let mut s = screen();
        s.feed(b"abcdef\x1b[1;2H\x1b[K");
        assert_eq!(s.row_text(0), "a         ");
    }

    #[test]
    fn sgr_sets_cell_flags() {
        let mut s = screen();
        s.feed(b"\x1b[1;4mX");
        let cell = s.cell(0, 0);
        assert_eq!(cell.c, 'X');
        assert!(cell.flags.contains(Flags::BOLD));
        assert!(cell.flags.contains(Flags::UNDERLINE));
    }

    #[test]
    fn autowrap_marks_wrapline() {
        let mut s = Screen::new(4, 2, 100);
        s.feed(b"abcde");
        assert_eq!(s.row_text(0), "abcd");
        assert_eq!(s.row_text(1), "e   ");
        assert!(s.cell(0, 3).flags.contains(Flags::WRAPLINE));
    }

    #[test]
    fn alt_screen_toggles_without_touching_primary() {
        let mut s = screen();
        s.feed(b"main\x1b[?1049halt\x1b[?1049l");
        assert!(!s.alt_screen());
        assert_eq!(s.row_text(0), "main      ");
    }

    #[test]
    fn scroll_region_confines_linefeed() {
        let mut s = Screen::new(5, 4, 100);
        s.feed(b"1\r\n2\r\n3\r\n4");
        s.feed(b"\x1b[2;3r\x1b[3;1H\n");
        assert_eq!(s.row_text(0), "1    ");
        assert_eq!(s.row_text(1), "3    ");
        assert_eq!(s.row_text(2), "     ");
        assert_eq!(s.row_text(3), "4    ");
    }

    #[test]
    fn resize_reflows_wrapped_lines() {
        let mut s = Screen::new(5, 3, 100);
        s.feed(b"0123456789");
        assert_eq!(s.row_text(0), "01234");
        assert_eq!(s.row_text(1), "56789");
        s.resize(6, 3);
        assert_eq!(s.row_text(0), "012345");
        assert_eq!(s.row_text(1), "6789  ");
    }

    #[test]
    fn scrollback_is_capped_by_history() {
        let mut s = Screen::new(5, 3, 10);
        for i in 0..100 {
            s.feed(format!("L{i}\r\n").as_bytes());
        }
        assert_eq!(s.history_size(), 10);
    }

    #[test]
    fn device_status_query_is_answered() {
        let mut s = screen();
        s.feed(b"\x1b[6n");
        assert_eq!(s.events().take_replies(), b"\x1b[1;1R");
    }

    #[test]
    fn osc_title_and_bell_are_captured() {
        let mut s = screen();
        s.feed(b"\x1b]0;hello\x07\x07");
        assert_eq!(s.events().title(), "hello");
        assert_eq!(s.events().bells(), 1);
    }

    #[test]
    fn wide_char_occupies_two_cells() {
        let mut s = screen();
        s.feed("你a".as_bytes());
        assert_eq!(s.cell(0, 0).c, '你');
        assert!(s.cell(0, 1).flags.contains(Flags::WIDE_CHAR_SPACER));
        assert_eq!(s.cell(0, 2).c, 'a');
    }

    #[test]
    fn partial_escape_sequence_survives_split_feed() {
        let mut s = screen();
        s.feed(b"\x1b[1;");
        s.feed(b"4mZ");
        assert_eq!(s.cell(0, 0).c, 'Z');
        assert!(s.cell(0, 0).flags.contains(Flags::BOLD));
        assert!(s.cell(0, 0).flags.contains(Flags::UNDERLINE));
    }

    #[test]
    fn selection_copies_the_dragged_cells() {
        let mut s = Screen::new(12, 3, 100);
        s.feed(b"hello world");
        s.selection_start(0, 6, SelectionType::Simple);
        s.selection_update(0, 10);
        assert_eq!(s.selection_text().as_deref(), Some("world"));
        // Kolom akhir inklusif, jadi 6..=10.
        assert_eq!(s.selection_rows(), Some((0, 6, 0, 10)));
        s.selection_clear();
        assert_eq!(s.selection_text(), None);
        assert_eq!(s.selection_rows(), None);
    }

    #[test]
    fn selection_rows_are_in_viewport_coordinates() {
        let mut s = Screen::new(5, 3, 100);
        for i in 0..10 {
            s.feed(format!("L{i}\r\n").as_bytes());
        }
        s.scroll(2);
        s.selection_start(0, 0, SelectionType::Simple);
        s.selection_update(0, 1);
        // Baris grid -2 (scrollback) tampil di baris viewport 0.
        assert_eq!(s.selection_rows(), Some((0, 0, 0, 1)));
    }
}
