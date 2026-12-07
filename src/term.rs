//! Headless terminal engine: a thin wrapper over `alacritty_terminal` (no rendering).

use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::term::search::RegexSearch;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Osc52, Term, TermMode};
use alacritty_terminal::vte::ansi::{Processor, Rgb};

/// Program queries that need an answer back (OSC 52, colors, text area size).
pub enum Request {
    /// Read the clipboard; `format` wraps text into an OSC 52 escape.
    Clipboard { selection: bool, format: ClipboardFormatter },
    /// Color at `index` for the program (OSC 10/11/4).
    Color { index: usize, format: ColorFormatter },
    /// Text area size in cells/pixels (CSI 18 t).
    TextAreaSize { format: SizeFormatter },
}

pub type ClipboardFormatter = Arc<dyn Fn(&str) -> String + Sync + Send + 'static>;
pub type ColorFormatter = Arc<dyn Fn(Rgb) -> String + Sync + Send + 'static>;
pub type SizeFormatter = Arc<dyn Fn(WindowSize) -> String + Sync + Send + 'static>;

/// Engine events we care about: query replies to the PTY, title, bell, clipboard.
#[derive(Clone, Default)]
pub struct Events(Arc<Mutex<Captured>>);

#[derive(Default)]
struct Captured {
    /// Bytes to send back to the PTY (DA/DSR/OSC 10/11 replies).
    replies: Vec<u8>,
    /// Requests that need UI data (OSC 52 read, colors, size).
    requests: Vec<Request>,
    /// OSC 52 write: `(to selection?, text)`; the UI decides whether to store it.
    stores: Vec<(bool, String)>,
    title: String,
    cwd: String,
    bells: usize,
}

impl Events {
    /// Take and clear the replies waiting to go to the PTY.
    pub fn take_replies(&self) -> Vec<u8> {
        std::mem::take(&mut self.0.lock().unwrap().replies)
    }

    /// Take and clear the requests for the UI (answered by writing to the PTY).
    pub fn take_requests(&self) -> Vec<Request> {
        std::mem::take(&mut self.0.lock().unwrap().requests)
    }

    /// Take and clear OSC 52 write requests: `(to selection?, text)`.
    pub fn take_clipboard_stores(&self) -> Vec<(bool, String)> {
        std::mem::take(&mut self.0.lock().unwrap().stores)
    }

    pub fn title(&self) -> String {
        self.0.lock().unwrap().title.clone()
    }

    pub fn cwd(&self) -> String {
        self.0.lock().unwrap().cwd.clone()
    }

    pub fn bells(&self) -> usize {
        self.0.lock().unwrap().bells
    }
}

/// The request queue is capped: without a GUI (CLI `--replay`) nothing drains it.
const MAX_PENDING: usize = 64;

/// Push onto the queue, dropping the oldest entry when full.
fn push_capped<T>(queue: &mut Vec<T>, item: T) {
    if queue.len() >= MAX_PENDING {
        queue.remove(0);
    }
    queue.push(item);
}

impl EventListener for Events {
    fn send_event(&self, event: Event) {
        let mut captured = self.0.lock().unwrap();
        match event {
            Event::PtyWrite(text) => captured.replies.extend_from_slice(text.as_bytes()),
            Event::ClipboardStore(clipboard_type, text) => push_capped(
                &mut captured.stores,
                (matches!(clipboard_type, alacritty_terminal::term::ClipboardType::Selection), text),
            ),
            Event::ClipboardLoad(clipboard_type, format) => push_capped(
                &mut captured.requests,
                Request::Clipboard {
                    selection: matches!(
                        clipboard_type,
                        alacritty_terminal::term::ClipboardType::Selection
                    ),
                    format,
                },
            ),
            Event::ColorRequest(index, format) => {
                push_capped(&mut captured.requests, Request::Color { index, format })
            }
            Event::TextAreaSizeRequest(format) => {
                push_capped(&mut captured.requests, Request::TextAreaSize { format })
            }
            Event::Title(title) => captured.title = title,
            Event::Bell => captured.bells += 1,
            _ => {}
        }
    }
}

/// Repaint hook the GUI installs on a grid; the transport reader threads call it after new bytes.
pub type Wake = Arc<dyn Fn() + Send + Sync + 'static>;

/// Grid + mode + cursor. One `Screen` is one terminal session.
pub struct Screen {
    term: Term<Events>,
    parser: Processor,
    events: Events,
    columns: usize,
    screen_lines: usize,
    /// Last regex + last match so `find` can continue to the next hit.
    search: Option<(String, RegexSearch)>,
    search_at: Option<Point>,
    /// Compiled regex hints, keyed by the joined patterns (building a DFA is not per-frame work).
    hint_regexes: Option<(String, Vec<Option<RegexSearch>>)>,
    wake: Option<Wake>,
}

impl Screen {
    pub fn new(columns: usize, screen_lines: usize, history: usize) -> Self {
        Self::with_osc52(columns, screen_lines, history, Osc52::CopyPaste)
    }

    /// Like `new`, but OSC 52 can be denied (`Osc52::Disabled` rejects every request).
    pub fn with_osc52(columns: usize, screen_lines: usize, history: usize, osc52: Osc52) -> Self {
        let size = TermSize::new(columns, screen_lines);
        let events = Events::default();
        let config = Config { scrolling_history: history, osc52, ..Config::default() };
        Self {
            term: Term::new(config, &size, events.clone()),
            parser: Processor::new(),
            events,
            columns,
            screen_lines,
            search: None,
            search_at: None,
            hint_regexes: None,
            wake: None,
        }
    }

    /// Install the GUI's repaint hook (see `session::feed`); re-arming the same one is a no-op.
    pub fn set_wake(&mut self, wake: Wake) {
        self.wake = Some(wake);
    }

    /// Cheap `Arc` identity check, so the app only clones the hook when a pane is new.
    pub fn has_wake(&self, wake: &Wake) -> bool {
        self.wake.as_ref().is_some_and(|current| Arc::ptr_eq(current, wake))
    }

    /// Clone the hook so a reader thread can call it *outside* the grid lock.
    pub fn wake_handle(&self) -> Option<Wake> {
        self.wake.clone()
    }

    /// Explicit colors for `Request::Color` (OSC 4/10/11/12); index 0..255 palette, 256 fg, 257 bg, 258 cursor.
    pub fn color(&self, index: usize) -> Rgb {
        self.term.colors()[index].unwrap_or(match index {
            256 => Rgb { r: 0xd0, g: 0xd0, b: 0xd0 },
            257 => Rgb { r: 0x10, g: 0x10, b: 0x10 },
            _ => Rgb { r: 0, g: 0, b: 0 },
        })
    }

    /// Answer `Request::Clipboard`/`Color`/`TextAreaSize`; `clipboard` is the reply text.
    pub fn answer(&self, request: Request, clipboard: &str) -> String {
        match request {
            Request::Clipboard { format, .. } => format(clipboard),
            Request::Color { index, format } => format(self.color(index)),
            Request::TextAreaSize { format } => format(WindowSize {
                num_lines: self.screen_lines as u16,
                num_cols: self.columns as u16,
                cell_width: 0,
                cell_height: 0,
            }),
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
        if let Some(path) = osc7_path(bytes) {
            self.events.0.lock().unwrap().cwd = path;
        }
    }

    /// Move the viewport into scrollback; positive goes to older lines.
    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(alacritty_terminal::grid::Scroll::Delta(lines));
    }

    /// Change the scrollback cap (`window.scrollbackLimit`); lines beyond it are dropped.
    pub fn set_history(&mut self, history: usize) {
        self.term.grid_mut().update_history(history);
    }

    /// Line at the top of the viewport, counted from the bottom (0 = bottom).
    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    pub fn set_display_offset(&mut self, offset: usize) {
        let offset = offset.min(self.term.grid().history_size());
        let delta = offset as i32 - self.display_offset() as i32;
        self.scroll(delta);
    }

    /// Search `needle` (regex) from the previous match; viewport coords, end inclusive.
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
        // A second attempt wraps fully from the grid end once matches run out.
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

    /// Match every hint pattern over the viewport: `(rule, row, start col, end col)`, end inclusive.
    ///
    /// A match that runs over a line break is skipped (a URL or path is one line); scanning stops
    /// after one cell per column, so even a pattern that matches empty text cannot spin.
    pub fn hint_spans(&mut self, patterns: &[&str]) -> Vec<(usize, usize, usize, usize)> {
        let key = patterns.join("\u{1f}");
        if self.hint_regexes.as_ref().is_none_or(|(cached, _)| *cached != key) {
            let regexes = patterns
                .iter()
                .map(|pattern| RegexSearch::new(pattern).ok())
                .collect();
            self.hint_regexes = Some((key, regexes));
        }
        let lines = self.screen_lines;
        let columns = self.columns;
        let offset = self.display_offset() as i32;
        let Some((_, regexes)) = self.hint_regexes.as_mut() else {
            return Vec::new();
        };

        let row_of = |line: Line| {
            let row = line.0 + offset;
            (0..lines as i32).contains(&row).then_some(row as usize)
        };
        let top = Line(-offset);
        let mut spans = Vec::new();
        for (rule, regex) in regexes.iter_mut().enumerate() {
            let Some(regex) = regex else {
                continue;
            };
            let mut origin = Point::new(top, Column(0));
            for _ in 0..(columns * lines) {
                let Some(found) =
                    self.term.search_next(regex, origin, Direction::Right, Side::Right, Some(lines))
                else {
                    break;
                };
                let (start, end) = (*found.start(), *found.end());
                // `search_next` falls back to the first match on the line, so a match that ends
                // before the origin means nothing is left; without this the loop never advances.
                let progressed = end.line.0 > origin.line.0
                    || (end.line.0 == origin.line.0 && end.column.0 >= origin.column.0);
                if !progressed {
                    break;
                }
                let after_origin = start.line.0 > origin.line.0
                    || (start.line.0 == origin.line.0 && start.column.0 >= origin.column.0);
                if after_origin
                    && start.line == end.line
                    && end.column.0 < columns
                    && let Some(row) = row_of(start.line)
                {
                    spans.push((rule, row, start.column.0, end.column.0));
                }
                // `end` is inclusive; step past it, dropping off the viewport ends the rule.
                let next = if end.column.0 + 1 < columns {
                    Point::new(end.line, Column(end.column.0 + 1))
                } else {
                    Point::new(Line(end.line.0 + 1), Column(0))
                };
                if row_of(next.line).is_none() {
                    break;
                }
                origin = next;
            }
        }
        spans
    }

    /// First hint under a viewport cell: `(rule, start col, end col)`.
    pub fn hint_at(
        &mut self,
        row: usize,
        col: usize,
        patterns: &[&str],
    ) -> Option<(usize, usize, usize)> {
        self.hint_spans(patterns)
            .into_iter()
            .find(|&(_, at, start, end)| at == row && (start..=end).contains(&col))
            .map(|(rule, _, start, end)| (rule, start, end))
    }

    /// Cells of one row from `start` to `end` (inclusive) as text, e.g. the text behind a hint.
    pub fn span_text(&self, row: usize, start: usize, end: usize) -> String {
        let grid = self.term.grid();
        let line = self.line(row);
        (start..=end.min(self.columns - 1))
            .map(|col| grid[line][Column(col)].c)
            .collect()
    }

    /// One cell after/before `point`, wrapping into the neighbouring line.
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

    /// Wipe the grid + scrollback back to a blank screen (used on reconnect).
    pub fn reset(&mut self) {
        // Exit alt-screen, reset attributes, clear screen + scrollback, home the cursor.
        self.feed(b"\x1b[?1049l\x1b[0m\x1b[2J\x1b[3J\x1b[H");
        self.clear_search();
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

    /// Cursor row relative to the viewport; it can be negative while scrolled up.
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

    /// One viewport line; a wide char leaves a spacer in its second column.
    pub fn row_text(&self, row: usize) -> String {
        let grid = self.term.grid();


        let line = self.line(row);
        (0..self.columns).map(|col| grid[line][Column(col)].c).collect()
    }

    /// Grid point for a viewport (row, col); negative rows are scrollback.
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

    /// Viewport selection range (start-end row/col); `None` when nothing is selected.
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

    /// Cursor as an absolute grid point (`line` is negative while scrolled into history).
    pub fn cursor_point(&self) -> Point {
        self.term.renderable_content().cursor.point
    }

    /// Top and bottom visible lines in absolute grid coordinates.
    pub fn viewport_lines(&self) -> (Line, Line) {
        let offset = self.display_offset() as i32;
        (Line(-offset), Line(self.screen_lines as i32 - 1 - offset))
    }

    /// Replace the selection with a simple one spanning two absolute grid points.
    pub fn select_points(&mut self, anchor: Point, caret: Point) {
        let mut selection = Selection::new(SelectionType::Simple, anchor, Side::Left);
        selection.update(caret, Side::Right);
        self.term.selection = Some(selection);
    }

    /// Assertable state: header + screen contents.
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

/// Current working directory from an OSC 7 escape (`ESC ]7;file://host/path`), if present.
fn osc7_path(bytes: &[u8]) -> Option<String> {
    let marker = b"\x1b]7;";
    let pos = bytes.windows(marker.len()).position(|w| w == marker)?;
    let rest = &bytes[pos + marker.len()..];
    let end = rest.iter().position(|&b| b == 0x07 || b == 0x1b)?;
    let osc = String::from_utf8_lossy(&rest[..end]);
    let path = &osc[osc.find("://")? + 3..];
    let path = &path[path.find('/')?..];
    Some(percent_decode(path))
}

/// `%XX` -> byte, so `/home/a%20b` reaches the shell unchanged.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(byte) = u8::from_str_radix(&text[i + 1..i + 3], 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::term::cell::Flags;

    fn screen() -> Screen {
        Screen::new(10, 5, 100)
    }

    #[test]
    fn osc7_tracks_the_working_directory() {
        let mut s = screen();
        s.feed(b"\x1b]7;file://host/home/gylang/Projects\x07");
        assert_eq!(s.events().cwd(), "/home/gylang/Projects");
        // A later report replaces the previous one; percent escapes are decoded.
        s.feed(b"\x1b]7;file://host/home/gylang/My%20Book\x1b\\");
        assert_eq!(s.events().cwd(), "/home/gylang/My Book");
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
        // The end column is inclusive, so 6..=10.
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
        // Grid line -2 (scrollback) shows up as viewport row 0.
        assert_eq!(s.selection_rows(), Some((0, 0, 0, 1)));
    }

    #[test]
    fn select_points_spans_absolute_cells() {
        let mut s = Screen::new(12, 3, 100);
        s.feed(b"hello world");
        assert_eq!(s.cursor_point(), Point::new(Line(0), Column(11)));
        s.select_points(Point::new(Line(0), Column(6)), Point::new(Line(0), Column(10)));
        assert_eq!(s.selection_text().as_deref(), Some("world"));
    }

    #[test]
    fn viewport_lines_follow_the_display_offset() {
        let mut s = Screen::new(5, 3, 100);
        for i in 0..10 {
            s.feed(format!("L{i}\r\n").as_bytes());
        }
        assert_eq!(s.viewport_lines(), (Line(0), Line(2)));
        s.scroll(2);
        assert_eq!(s.viewport_lines(), (Line(-2), Line(0)));
    }

    #[test]
    fn semantic_and_line_selections_expand() {
        let mut s = Screen::new(20, 3, 100);
        s.feed(b"hello world\r\nsecond line");
        s.selection_start(0, 8, SelectionType::Semantic);
        s.selection_update(0, 9);
        assert_eq!(s.selection_text().as_deref(), Some("world"));
        assert!(s.has_selection());
        // Triple click selects the whole line, including the trailing newline.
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
        // No match below, so the search wraps up and finds the same one.
        assert_eq!(s.find("beta", true).unwrap(), Some((1, 0, 1, 3)));
        assert_eq!(s.find("beta", false).unwrap(), Some((1, 0, 1, 3)));
        // An invalid regex is an error, not a panic.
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
    fn hints_mark_urls_and_paths() {
        let mut s = Screen::new(40, 3, 100);
        s.feed(b"see https://example.com/x and /tmp/a.txt\r\nblank line");
        let spans = s.hint_spans(&["https?://[^\\s\"'<>]+", "/[A-Za-z0-9._/-]+"]);
        let texts: Vec<String> = spans
            .iter()
            .map(|&(_, row, start, end)| s.span_text(row, start, end))
            .collect();
        assert_eq!(texts[0], "https://example.com/x");
        assert!(texts.contains(&"/tmp/a.txt".to_owned()), "{texts:?}");
        // Rule index travels with the span, so the click knows whether to open or copy.
        assert_eq!(spans[0].0, 0);
        let at = s.hint_at(0, 6, &["https?://[^\\s\"'<>]+"]).unwrap();
        assert_eq!(s.span_text(0, at.1, at.2), "https://example.com/x");
        // A cell outside any match finds nothing instead of the nearest hint.
        assert!(s.hint_at(1, 0, &["https?://[^\\s\"'<>]+"]).is_none());
    }

    #[test]
    fn an_empty_hint_pattern_cannot_spin() {
        let mut s = Screen::new(6, 2, 10);
        s.feed(b"abc");
        assert!(s.hint_spans(&[""]).len() <= 6 * 2);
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

    #[test]
    fn osc52_store_asks_the_ui_and_load_is_answered() {
        let mut s = Screen::new(5, 3, 100);
        // OSC 52 write `c` = main clipboard: base64 of "hi".
        s.feed(b"\x1b]52;c;aGk=\x07");
        assert_eq!(s.events().take_clipboard_stores(), vec![(false, "hi".to_owned())]);
        // OSC 52 read becomes a `Request`; `answer` wraps text like the engine formatter.
        s.feed(b"\x1b]52;c;?\x07");
        let requests = s.events().take_requests();
        assert_eq!(requests.len(), 1);
        let reply = s.answer(requests.into_iter().next().unwrap(), "hai");
        assert_eq!(reply, "\x1b]52;c;aGFp\x07");
    }

    #[test]
    fn osc52_disabled_is_ignored() {
        let mut s = Screen::with_osc52(5, 3, 100, Osc52::Disabled);
        s.feed(b"\x1b]52;c;aGk=\x07\x1b]52;c;?\x07");
        assert!(s.events().take_clipboard_stores().is_empty());
        assert!(s.events().take_requests().is_empty());
    }

    #[test]
    fn color_and_size_requests_are_answered() {
        let s = Screen::new(7, 4, 0);
        let request = Request::Color { index: 256, format: Arc::new(|_| "x".to_owned()) };
        assert_eq!(s.answer(request, ""), "x");
        let format: SizeFormatter = Arc::new(|size| format!("{}x{}", size.num_cols, size.num_lines));
        assert_eq!(s.answer(Request::TextAreaSize { format }, ""), "7x4");
    }
}
