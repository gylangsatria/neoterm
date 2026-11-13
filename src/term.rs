//! Engine terminal headless: wrapper tipis di atas `alacritty_terminal`.
//!
//! Tidak ada rendering di sini. Renderer (`egui`, nanti) membaca `Screen` yang
//! sama, begitu juga test dan `--replay`.

use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::term::search::RegexSearch;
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
    /// Regex terakhir + match terakhir, supaya `find` bisa lanjut ke berikutnya.
    search: Option<(String, RegexSearch)>,
    search_at: Option<Point>,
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
            search: None,
            search_at: None,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
    }

    /// Geser viewport ke scrollback; positif = ke baris lama.
    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(alacritty_terminal::grid::Scroll::Delta(lines));
    }

    /// Baris yang sedang di atas viewport, dihitung dari dasar (0 = di bawah).
    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    pub fn set_display_offset(&mut self, offset: usize) {
        let offset = offset.min(self.term.grid().history_size());
        let delta = offset as i32 - self.display_offset() as i32;
        self.scroll(delta);
    }

    /// Cari `needle` (regex; case-insensitive kalau tanpa huruf besar) mulai dari
    /// match sebelumnya, memutar kembali ke ujung lain grid kalau perlu. Viewport
    /// digeser supaya match terlihat. Hasil dalam koordinat viewport:
    /// (baris awal, kolom awal, baris akhir, kolom akhir), akhir inklusif.
    pub fn find(
        &mut self,
        needle: &str,
        forward: bool,
    ) -> Result<Option<(i32, usize, i32, usize)>, String> {
        if needle.is_empty() {
            self.clear_search();
            return Ok(None);
        }
        if self.search.as_ref().is_none_or(|(cached, _)| cached != needle) {
            let regex = RegexSearch::new(needle).map_err(|err| err.to_string())?;
            self.search = Some((needle.to_owned(), regex));
            self.search_at = None;
        }

        let top = Point::new(self.line(0), Column(0));
        let bottom = Point::new(self.line(self.screen_lines - 1), Column(self.columns - 1));
        let (_, regex) = self.search.as_mut().expect("baru diisi di atas");
        let mut found = None;
        // Percobaan kedua = putaran penuh dari ujung grid saat match sudah habis.
        for attempt in 0..2 {
            let (origin, direction) = match (self.search_at, forward) {
                (Some(point), true) => (Self::advance(point, true, self.columns), Direction::Right),
                (Some(point), false) => (Self::advance(point, false, self.columns), Direction::Left),
                (None, true) => (top, Direction::Right),
                (None, false) => (bottom, Direction::Left),
            };
            let side = if forward { Side::Right } else { Side::Left };
            found = self.term.search_next(regex, origin, direction, side, None);
            if found.is_some() || attempt == 1 {
                break;
            }
            self.search_at = None;
        }

        self.search_at = found
            .as_ref()
            .map(|range| if forward { *range.end() } else { *range.start() });
        let Some(range) = found else {
            return Ok(None);
        };
        let (start, end) = (*range.start(), *range.end());
        self.term.scroll_to_point(start);
        let offset = self.display_offset() as i32;
        Ok(Some((
            start.line.0 + offset,
            start.column.0,
            end.line.0 + offset,
            end.column.0,
        )))
    }

    pub fn clear_search(&mut self) {
        self.search = None;
        self.search_at = None;
    }

    /// Satu cell setelah/sebelum `point`, membungkus ke baris sebelahnya.
    fn advance(point: Point, forward: bool, columns: usize) -> Point {
        if forward {
            if point.column.0 + 1 >= columns {
                Point::new(point.line + 1, Column(0))
            } else {
                Point::new(point.line, Column(point.column.0 + 1))
            }
        } else if point.column.0 == 0 {
            Point::new(point.line - 1, Column(columns - 1))
        } else {
            Point::new(point.line, Column(point.column.0 - 1))
        }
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

    pub fn has_selection(&self) -> bool {
        self.term.selection.is_some()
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

    #[test]
    fn semantic_and_line_selections_expand() {
        let mut s = Screen::new(20, 3, 100);
        s.feed(b"hello world\r\nsecond line");
        s.selection_start(0, 8, SelectionType::Semantic);
        s.selection_update(0, 9);
        assert_eq!(s.selection_text().as_deref(), Some("world"));
        assert!(s.has_selection());
        // Triple-klik = baris penuh, termasuk line-feed (trailing newline).
        s.selection_start(1, 4, SelectionType::Lines);
        assert_eq!(s.selection_text().as_deref(), Some("second line\n"));
        s.selection_clear();
        assert!(!s.has_selection());
    }

    #[test]
    fn osc8_hyperlinks_land_on_cells() {
        let mut s = screen();
        s.feed(b"\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\");
        assert_eq!(s.cell(0, 0).hyperlink().unwrap().uri(), "https://example.com");
        assert!(s.cell(0, 5).hyperlink().is_none());
    }

    #[test]
    fn find_reports_viewport_range_and_wraps() {
        let mut s = Screen::new(10, 5, 100);
        s.feed(b"alpha\r\nbeta\r\ngamma");
        assert_eq!(s.find("beta", true).unwrap(), Some((1, 0, 1, 3)));
        // Tidak ada match lagi di bawah, jadi memutar ke atas dan menemukan yang sama.
        assert_eq!(s.find("beta", true).unwrap(), Some((1, 0, 1, 3)));
        assert_eq!(s.find("beta", false).unwrap(), Some((1, 0, 1, 3)));
        // Regex tidak valid = error, bukan panic.
        assert!(s.find("(", true).is_err());
        s.clear_search();
        assert_eq!(s.find("", true).unwrap(), None);
    }

    #[test]
    fn find_scrolls_the_viewport_to_the_match() {
        let mut s = Screen::new(5, 3, 100);
        for i in 0..10 {
            s.feed(format!("L{i}\r\n").as_bytes());
        }
        assert!(s.display_offset() == 0);
        let found = s.find("L0", true).unwrap();
        assert_eq!(found, Some((0, 0, 0, 1)));
        assert!(s.display_offset() > 0, "viewport harus ikut bergeser");
    }

    #[test]
    fn set_display_offset_clamps_to_history() {
        let mut s = Screen::new(5, 3, 100);
        for i in 0..10 {
            s.feed(format!("L{i}\r\n").as_bytes());
        }
        s.set_display_offset(9999);
        assert_eq!(s.display_offset(), s.history_size());
        s.set_display_offset(1);
        assert_eq!(s.display_offset(), 1);
    }
}
