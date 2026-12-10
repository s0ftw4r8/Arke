//! The terminal's screen: a grid of cells, a cursor, scrollback, and the ANSI/VT sequences a
//! shell writes into it. The parser is `vte`'s (Alacritty's); what a sequence does is here.
//!
//! Nothing in this module talks to the system or to GPUI: it is fed bytes and read as rows, which
//! makes it testable and keeps the drawing in `view.rs`. Colors and attributes are kept as the
//! shell sent them (palette indexes, RGB, bold, ...); `view.rs` turns them into the theme's.

use std::collections::VecDeque;

use unicode_width::UnicodeWidthChar as _;
use vte::{Params, Perform};

/// How many lines the scrollback keeps, at most.
pub(crate) const SCROLLBACK_MAX: usize = 2000;

/// A color the shell asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Color {
    /// The terminal's own (the theme's text or background).
    #[default]
    Default,
    /// One of the 256 palette entries.
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// How a character is drawn.
#[expect(
    clippy::struct_excessive_bools,
    reason = "one bool per SGR attribute a shell can set, as the escape sequences name them"
)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Style {
    pub(crate) fg: Color,
    pub(crate) bg: Color,
    pub(crate) bold: bool,
    pub(crate) dim: bool,
    pub(crate) italic: bool,
    pub(crate) underline: bool,
    pub(crate) strikethrough: bool,
    pub(crate) inverse: bool,
    pub(crate) hidden: bool,
}

/// One cell of the grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cell {
    pub(crate) ch: char,
    pub(crate) style: Style,
    /// The second half of a wide character; the first half draws it.
    pub(crate) continuation: bool,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            style: Style::default(),
            continuation: false,
        }
    }
}

/// How the cursor is drawn (`CSI q`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CursorShape {
    #[default]
    Block,
    Underline,
    Bar,
}

/// The grid and everything the sequences move around.
#[expect(
    clippy::struct_excessive_bools,
    reason = "one bool per DEC private mode the screen honours, as the escape sequences name them"
)]
pub(crate) struct Screen {
    cols: usize,
    rows: usize,
    grid: Vec<Vec<Cell>>,
    /// Lines scrolled off the top, oldest first.
    scrollback: VecDeque<Vec<Cell>>,
    /// The lines scrolled off the main screen while the alternate one is shown are still here.
    cursor: (usize, usize),
    saved_cursor: (usize, usize),
    pen: Style,
    saved_pen: Style,
    scroll_top: usize,
    scroll_bottom: usize,
    /// The next character starts on the next row (the cursor rests on the last column).
    wrap_next: bool,
    autowrap: bool,
    insert: bool,
    origin: bool,
    newline_mode: bool,
    cursor_visible: bool,
    cursor_shape: CursorShape,
    cursor_blink: bool,
    bracketed_paste: bool,
    app_cursor_keys: bool,
    /// The alternate screen is showing: the main grid is kept aside.
    alt: Option<Box<Alternate>>,
    title: String,
    /// Bytes last sent back to the shell (a device status report, say), for the tests.
    responses: Vec<u8>,
    /// Bumped as the screen changes, so the view knows it has to draw again.
    pub(crate) revision: u64,
}

struct Alternate {
    grid: Vec<Vec<Cell>>,
    cursor: (usize, usize),
    pen: Style,
    scroll_top: usize,
    scroll_bottom: usize,
    wrap_next: bool,
    origin: bool,
}

impl Screen {
    /// A blank screen `cols` x `rows`, with the cursor at the top left.
    pub(crate) fn new(cols: usize, rows: usize) -> Self {
        let (cols, rows) = (cols.max(2), rows.max(2));
        Self {
            cols,
            rows,
            grid: blank_grid(cols, rows),
            scrollback: VecDeque::new(),
            cursor: (0, 0),
            saved_cursor: (0, 0),
            pen: Style::default(),
            saved_pen: Style::default(),
            scroll_top: 0,
            scroll_bottom: rows - 1,
            wrap_next: false,
            autowrap: true,
            insert: false,
            origin: false,
            newline_mode: false,
            cursor_visible: true,
            cursor_shape: CursorShape::Block,
            cursor_blink: true,
            bracketed_paste: false,
            app_cursor_keys: false,
            alt: None,
            title: String::new(),
            responses: Vec::new(),
            revision: 0,
        }
    }

    pub(crate) const fn cols(&self) -> usize {
        self.cols
    }

    pub(crate) const fn rows(&self) -> usize {
        self.rows
    }

    pub(crate) const fn cursor(&self) -> (usize, usize) {
        self.cursor
    }

    pub(crate) const fn cursor_visible(&self) -> bool {
        self.cursor_visible
    }

    pub(crate) const fn cursor_shape(&self) -> CursorShape {
        self.cursor_shape
    }

    pub(crate) const fn cursor_blinks(&self) -> bool {
        self.cursor_blink
    }

    pub(crate) const fn bracketed_paste(&self) -> bool {
        self.bracketed_paste
    }

    pub(crate) const fn app_cursor_keys(&self) -> bool {
        self.app_cursor_keys
    }

    pub(crate) fn title(&self) -> &str {
        &self.title
    }

    /// A visible row.
    pub(crate) fn line(&self, y: usize) -> &[Cell] {
        &self.grid[y]
    }

    /// A line of the scrollback, oldest first.
    pub(crate) fn scrollback_line(&self, ix: usize) -> Option<&[Cell]> {
        self.scrollback.get(ix).map(Vec::as_slice)
    }

    pub(crate) fn scrollback_len(&self) -> usize {
        self.scrollback.len()
    }

    /// Text of a visible row from `from` to `to` (columns, `to` exclusive), with trailing blank
    /// cells left out.
    pub(crate) fn row_text(&self, y: usize, from: usize, to: usize) -> String {
        Self::line_text(self.line(y), from, to)
    }

    /// Text of a scrollback row.
    pub(crate) fn back_text(&self, ix: usize, from: usize, to: usize) -> String {
        self.scrollback
            .get(ix)
            .map_or_else(String::new, |line| Self::line_text(line, from, to))
    }

    fn line_text(line: &[Cell], from: usize, to: usize) -> String {
        let from = from.min(line.len());
        let to = to.min(line.len());
        let mut text = String::new();
        for cell in &line[from..to.max(from)] {
            if cell.continuation {
                continue;
            }
            text.push(cell.ch);
        }
        text.trim_end().to_owned()
    }

    /// Bytes the shell is owed (a reply to a query).
    pub(crate) fn take_responses(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.responses)
    }

    /// Makes a change visible to the view.
    fn touch(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    fn reply(&mut self, bytes: &[u8]) {
        self.responses.extend_from_slice(bytes);
    }

    /// Changes the grid's size, keeping what fits.
    pub(crate) fn resize(&mut self, cols: usize, rows: usize) {
        let (cols, rows) = (cols.max(2), rows.max(2));
        if (cols, rows) == (self.cols, self.rows) {
            return;
        }
        for line in &mut self.grid {
            line.resize(cols, Cell::default());
        }
        self.grid.resize_with(rows, || blank_row(cols));
        if let Some(alt) = self.alt.as_mut() {
            for line in &mut alt.grid {
                line.resize(cols, Cell::default());
            }
            alt.grid.resize_with(rows, || blank_row(cols));
            alt.cursor.0 = alt.cursor.0.min(rows - 1);
            alt.cursor.1 = alt.cursor.1.min(cols - 1);
            alt.scroll_top = 0;
            alt.scroll_bottom = rows - 1;
        }
        self.cols = cols;
        self.rows = rows;
        self.scroll_top = 0;
        self.scroll_bottom = rows - 1;
        self.cursor.0 = self.cursor.0.min(rows - 1);
        self.cursor.1 = self.cursor.1.min(cols - 1);
        self.wrap_next = false;
        self.touch();
    }

    /// A blank row, as wide as the screen.
    fn blank_row(&self) -> Vec<Cell> {
        blank_row(self.cols)
    }

    fn clamp_cursor(&mut self) {
        self.cursor.0 = self.cursor.0.min(self.rows - 1);
        self.cursor.1 = self.cursor.1.min(self.cols - 1);
    }

    /// Wraps the cursor to the next line because it reached the last column.
    fn wrap_line(&mut self) {
        self.cursor.1 = 0;
        self.line_feed();
        self.wrap_next = false;
    }

    fn line_feed(&mut self) {
        if self.cursor.0 == self.scroll_bottom {
            self.scroll_up(1);
        } else {
            self.cursor.0 = (self.cursor.0 + 1).min(self.rows - 1);
        }
        self.wrap_next = false;
        if self.newline_mode {
            self.cursor.1 = 0;
        }
    }

    /// Moves the lines from the top of the scroll region up `count` lines, adding blanks at the
    /// bottom; the top row goes into the scrollback when the region is the whole screen.
    fn scroll_up(&mut self, count: usize) {
        for _ in 0..count {
            let line = self.grid.remove(self.scroll_top);
            self.grid.insert(self.scroll_bottom, self.blank_row());
            if self.alt.is_none() && self.scroll_top == 0 && self.scroll_bottom == self.rows - 1 {
                self.scrollback.push_back(line);
                while self.scrollback.len() > SCROLLBACK_MAX {
                    self.scrollback.pop_front();
                }
            }
        }
        self.touch();
    }

    /// Moves the lines from the bottom of the region down, adding blanks at the top.
    fn scroll_down(&mut self, count: usize) {
        for _ in 0..count {
            self.grid.remove(self.scroll_bottom);
            self.grid.insert(self.scroll_top, self.blank_row());
        }
        self.touch();
    }

    fn print(&mut self, ch: char) {
        let width = ch.width().unwrap_or(0);
        if width == 0 {
            // A combining mark: it has nowhere of its own to go on a one-character cell. Kept on
            // the cell before it so a composed letter isn't lost.
            let (row, col) = self.cursor;
            if col > 0 {
                let cell = &mut self.grid[row][col - 1];
                if !cell.continuation {
                    let mut text = String::new();
                    text.push(cell.ch);
                    text.push(ch);
                    cell.ch = text.chars().next().unwrap_or(cell.ch);
                }
            }
            self.touch();
            return;
        }
        if self.wrap_next && self.autowrap {
            self.wrap_line();
        }
        let width = width.min(2);
        if self.cursor.1 + width > self.cols {
            if self.autowrap {
                self.wrap_line();
            } else {
                self.cursor.1 = self.cols.saturating_sub(width);
            }
        }
        let y = self.cursor.0;
        let x = self.cursor.1;
        if self.insert {
            let line = &mut self.grid[y];
            for _ in 0..width {
                line.insert(x, Cell::default());
                line.truncate(self.cols);
            }
        }
        let style = self.pen;
        self.grid[y][x] = Cell {
            ch,
            style,
            continuation: false,
        };
        if width == 2 && x + 1 < self.cols {
            self.grid[y][x + 1] = Cell {
                ch: ' ',
                style,
                continuation: true,
            };
        }
        self.cursor.1 += width;
        if self.cursor.1 >= self.cols {
            self.cursor.1 = self.cols - 1;
            self.wrap_next = true;
        }
        self.touch();
    }

    fn tab(&mut self) {
        let next = (self.cursor.1 / 8 + 1) * 8;
        self.cursor.1 = next.min(self.cols - 1);
        self.touch();
    }

    fn backspace(&mut self) {
        self.wrap_next = false;
        self.cursor.1 = self.cursor.1.saturating_sub(1);
        self.touch();
    }

    fn move_up(&mut self, n: usize) {
        let top = if self.origin { self.scroll_top } else { 0 };
        self.cursor.0 = self.cursor.0.saturating_sub(n).max(top);
        self.wrap_next = false;
        self.touch();
    }

    fn move_down(&mut self, n: usize) {
        let bottom = if self.origin {
            self.scroll_bottom
        } else {
            self.rows - 1
        };
        self.cursor.0 = (self.cursor.0 + n).min(bottom);
        self.wrap_next = false;
        self.touch();
    }

    fn move_right(&mut self, n: usize) {
        self.cursor.1 = (self.cursor.1 + n).min(self.cols - 1);
        self.wrap_next = false;
        self.touch();
    }

    fn move_left(&mut self, n: usize) {
        self.cursor.1 = self.cursor.1.saturating_sub(n);
        self.wrap_next = false;
        self.touch();
    }

    fn move_to(&mut self, row: usize, col: usize) {
        let top = if self.origin { self.scroll_top } else { 0 };
        let bottom = if self.origin {
            self.scroll_bottom
        } else {
            self.rows - 1
        };
        self.cursor.0 = (top + row).min(bottom);
        self.cursor.1 = col.min(self.cols - 1);
        self.wrap_next = false;
        self.touch();
    }

    fn move_line(&mut self, row: usize) {
        let top = if self.origin { self.scroll_top } else { 0 };
        let bottom = if self.origin {
            self.scroll_bottom
        } else {
            self.rows - 1
        };
        self.cursor.0 = (top + row).min(bottom);
        self.wrap_next = false;
        self.touch();
    }

    fn erase_line(&mut self, mode: u16) {
        let (row, col) = self.cursor;
        let line = &mut self.grid[row];
        match mode {
            0 => line[col..].fill(Cell::default()),
            1 => line[..=col].fill(Cell::default()),
            _ => line.fill(Cell::default()),
        }
        self.touch();
    }

    fn erase_display(&mut self, mode: u16) {
        let (row, col) = self.cursor;
        match mode {
            0 => {
                self.grid[row][col..].fill(Cell::default());
                for y in row + 1..self.rows {
                    self.grid[y].fill(Cell::default());
                }
            }
            1 => {
                self.grid[row][..=col].fill(Cell::default());
                for line in self.grid.iter_mut().take(row) {
                    line.fill(Cell::default());
                }
            }
            _ => {
                for line in &mut self.grid {
                    line.fill(Cell::default());
                }
                if mode == 3 {
                    self.scrollback.clear();
                }
            }
        }
        self.touch();
    }

    fn erase_chars(&mut self, n: usize) {
        let (row, col) = self.cursor;
        let end = (col + n).min(self.cols);
        self.grid[row][col..end].fill(Cell::default());
        self.touch();
    }

    fn insert_chars(&mut self, n: usize) {
        let (row, col) = self.cursor;
        let line = &mut self.grid[row];
        for _ in 0..n.min(self.cols - col) {
            line.insert(col, Cell::default());
            line.truncate(self.cols);
        }
        self.touch();
    }

    fn delete_chars(&mut self, n: usize) {
        let (row, col) = self.cursor;
        let line = &mut self.grid[row];
        for _ in 0..n.min(self.cols - col) {
            line.remove(col);
            line.push(Cell::default());
        }
        self.touch();
    }

    fn insert_lines(&mut self, n: usize) {
        if self.cursor.0 < self.scroll_top || self.cursor.0 > self.scroll_bottom {
            return;
        }
        for _ in 0..n.min(self.scroll_bottom - self.cursor.0 + 1) {
            self.grid.remove(self.scroll_bottom);
            self.grid.insert(self.cursor.0, self.blank_row());
        }
        self.touch();
    }

    fn delete_lines(&mut self, n: usize) {
        if self.cursor.0 < self.scroll_top || self.cursor.0 > self.scroll_bottom {
            return;
        }
        for _ in 0..n.min(self.scroll_bottom - self.cursor.0 + 1) {
            self.grid.remove(self.cursor.0);
            self.grid.insert(self.scroll_bottom, self.blank_row());
        }
        self.touch();
    }

    fn set_scroll_region(&mut self, top: usize, bottom: usize) {
        let top = top.min(self.rows - 1);
        let bottom = bottom.min(self.rows - 1);
        if top < bottom {
            self.scroll_top = top;
            self.scroll_bottom = bottom;
        } else {
            self.scroll_top = 0;
            self.scroll_bottom = self.rows - 1;
        }
        self.move_to(0, 0);
    }

    fn save_cursor(&mut self) {
        self.saved_cursor = self.cursor;
        self.saved_pen = self.pen;
    }

    fn restore_cursor(&mut self) {
        self.cursor = self.saved_cursor;
        self.pen = self.saved_pen;
        self.clamp_cursor();
        self.wrap_next = false;
        self.touch();
    }

    /// Enters the alternate screen (`47`, `1047`) or the one that saves the cursor (`1049`).
    fn enter_alternate(&mut self, save_cursor: bool) {
        if self.alt.is_some() {
            return;
        }
        if save_cursor {
            self.save_cursor();
        }
        let alt = Alternate {
            grid: std::mem::replace(&mut self.grid, blank_grid(self.cols, self.rows)),
            cursor: self.cursor,
            pen: self.pen,
            scroll_top: self.scroll_top,
            scroll_bottom: self.scroll_bottom,
            wrap_next: self.wrap_next,
            origin: self.origin,
        };
        self.alt = Some(Box::new(alt));
        self.cursor = (0, 0);
        self.scroll_top = 0;
        self.scroll_bottom = self.rows - 1;
        self.wrap_next = false;
        self.touch();
    }

    fn leave_alternate(&mut self, restore_cursor: bool) {
        let Some(alt) = self.alt.take() else {
            return;
        };
        self.grid = alt.grid;
        self.cursor = alt.cursor;
        self.pen = alt.pen;
        self.scroll_top = alt.scroll_top;
        self.scroll_bottom = alt.scroll_bottom;
        self.wrap_next = alt.wrap_next;
        self.origin = alt.origin;
        if restore_cursor {
            self.restore_cursor();
        }
        self.clamp_cursor();
        self.touch();
    }

    fn set_mode(&mut self, mode: u16, on: bool) {
        match mode {
            4 => self.insert = on,
            6 => self.origin = on,
            7 => self.autowrap = on,
            12 => self.cursor_blink = on,
            20 => self.newline_mode = on,
            25 => self.cursor_visible = on,
            47 | 1047 => {
                if on {
                    self.enter_alternate(false);
                } else {
                    self.leave_alternate(false);
                }
            }
            1049 => {
                if on {
                    self.enter_alternate(true);
                } else {
                    self.leave_alternate(true);
                }
            }
            2004 => self.bracketed_paste = on,
            // Application cursor keys and mouse reporting modes are remembered for the view and
            // the keyboard; mouse reporting itself is not acted on.
            1 => self.app_cursor_keys = on,
            _ => {}
        }
        self.touch();
    }

    fn sgr(&mut self, params: &Params) {
        let groups: Vec<&[u16]> = params.iter().collect();
        if groups.is_empty() {
            self.pen = Style::default();
            self.touch();
            return;
        }
        let mut at = 0;
        while at < groups.len() {
            let group = groups[at];
            at += 1;
            let Some(&code) = group.first() else {
                continue;
            };
            match code {
                0 => self.pen = Style::default(),
                1 => self.pen.bold = true,
                2 => self.pen.dim = true,
                3 => self.pen.italic = true,
                4 => self.pen.underline = true,
                7 => self.pen.inverse = true,
                8 => self.pen.hidden = true,
                9 => self.pen.strikethrough = true,
                22 => {
                    self.pen.bold = false;
                    self.pen.dim = false;
                }
                23 => self.pen.italic = false,
                24 => self.pen.underline = false,
                27 => self.pen.inverse = false,
                28 => self.pen.hidden = false,
                29 => self.pen.strikethrough = false,
                30..=37 => self.pen.fg = Color::Indexed((code - 30) as u8),
                38 => {
                    if let Some((color, used)) = extended_color(&groups, at - 1) {
                        self.pen.fg = color;
                        at += used;
                    }
                }
                39 => self.pen.fg = Color::Default,
                40..=47 => self.pen.bg = Color::Indexed((code - 40) as u8),
                48 => {
                    if let Some((color, used)) = extended_color(&groups, at - 1) {
                        self.pen.bg = color;
                        at += used;
                    }
                }
                49 => self.pen.bg = Color::Default,
                90..=97 => self.pen.fg = Color::Indexed((code - 90 + 8) as u8),
                100..=107 => self.pen.bg = Color::Indexed((code - 100 + 8) as u8),
                _ => {}
            }
        }
        self.touch();
    }

    fn reset(&mut self) {
        let (cols, rows) = (self.cols, self.rows);
        *self = Self::new(cols, rows);
        self.touch();
    }

    fn feed(&mut self, parser: &mut vte::Parser, bytes: &[u8]) {
        // The parser calls back into `Screen` directly: `Screen` is the `Perform`.
        parser.advance(self, bytes);
        self.touch();
    }
}

/// A `CSI 38`/`CSI 48` color at `at`: a colon form in one parameter (`38:2::r:g:b`), or the
/// semicolon form spread over several (`38;2;r;g;b`, `38;5;n`). Returns the color and how many
/// more parameter groups it used.
fn extended_color(groups: &[&[u16]], at: usize) -> Option<(Color, usize)> {
    let group = *groups.get(at)?;
    if group.len() > 1 {
        let values = &group[1..];
        return match *values.first()? {
            5 => Some((Color::Indexed(u8::try_from(*values.get(1)?).ok()?), 0)),
            2 => {
                let mut values = values;
                if values.get(1) == Some(&0) && values.len() >= 5 {
                    values = &values[1..];
                }
                let r = *values.get(1)?;
                let g = *values.get(2)?;
                let b = *values.get(3)?;
                Some((
                    Color::Rgb(
                        u8::try_from(r.min(255)).ok()?,
                        u8::try_from(g.min(255)).ok()?,
                        u8::try_from(b.min(255)).ok()?,
                    ),
                    0,
                ))
            }
            _ => None,
        };
    }
    let kind = *groups.get(at + 1)?.first()?;
    match kind {
        5 => {
            let n = *groups.get(at + 2)?.first()?;
            Some((Color::Indexed(u8::try_from(n).ok()?), 2))
        }
        2 => {
            let r = *groups.get(at + 2)?.first()?;
            let g = *groups.get(at + 3)?.first()?;
            let b = *groups.get(at + 4)?.first()?;
            Some((
                Color::Rgb(
                    u8::try_from(r.min(255)).ok()?,
                    u8::try_from(g.min(255)).ok()?,
                    u8::try_from(b.min(255)).ok()?,
                ),
                4,
            ))
        }
        _ => None,
    }
}

impl Perform for Screen {
    fn print(&mut self, c: char) {
        self.print(c);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x08 => self.backspace(),
            0x09 => self.tab(),
            0x0A..=0x0C => self.line_feed(),
            0x0D => {
                self.cursor.1 = 0;
                self.wrap_next = false;
                self.touch();
            }
            _ => {}
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one arm per CSI sequence, in the order of the standard"
    )]
    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        if ignore {
            return;
        }
        let first = |n: usize| {
            params
                .iter()
                .nth(n)
                .and_then(|p| p.first().copied())
                .map_or(0, usize::from)
        };
        let count = |n: usize| first(n).max(1);
        let private = intermediates.first() == Some(&b'?');
        match action {
            'A' => self.move_up(count(0)),
            'B' => self.move_down(count(0)),
            'C' => self.move_right(count(0)),
            'D' => self.move_left(count(0)),
            'E' => {
                self.move_down(count(0));
                self.cursor.1 = 0;
            }
            'F' => {
                self.move_up(count(0));
                self.cursor.1 = 0;
            }
            'G' | '`' => self.cursor.1 = (count(0) - 1).min(self.cols - 1),
            'd' => self.move_line(count(0) - 1),
            'H' | 'f' => self.move_to(count(0) - 1, count(1) - 1),
            'J' => self.erase_display(
                params
                    .iter()
                    .next()
                    .and_then(|p| p.first().copied())
                    .unwrap_or(0),
            ),
            'K' => self.erase_line(
                params
                    .iter()
                    .next()
                    .and_then(|p| p.first().copied())
                    .unwrap_or(0),
            ),
            'L' => self.insert_lines(count(0)),
            'M' => self.delete_lines(count(0)),
            'P' => self.delete_chars(count(0)),
            '@' => self.insert_chars(count(0)),
            'X' => self.erase_chars(count(0)),
            'S' => self.scroll_up(count(0)),
            'T' => self.scroll_down(count(0)),
            'r' => self.set_scroll_region(count(0) - 1, count(1) - 1),
            'm' => self.sgr(params),
            'h' => {
                if private || intermediates.is_empty() {
                    for p in params {
                        if let Some(&mode) = p.first() {
                            self.set_mode(mode, true);
                        }
                    }
                }
            }
            'l' => {
                if private || intermediates.is_empty() {
                    for p in params {
                        if let Some(&mode) = p.first() {
                            self.set_mode(mode, false);
                        }
                    }
                }
            }
            's' => self.save_cursor(),
            'u' => self.restore_cursor(),
            'n' => match first(0) {
                5 => self.reply(b"\x1b[0n"),
                6 => {
                    let (row, col) = self.cursor;
                    let (row, col) = if self.origin {
                        (row.saturating_sub(self.scroll_top) + 1, col + 1)
                    } else {
                        (row + 1, col + 1)
                    };
                    let report = format!("\x1b[{row};{col}R");
                    self.reply(report.as_bytes());
                }
                _ => {}
            },
            'c' => {
                if intermediates.contains(&b'>') {
                    self.reply(b"\x1b[>0;10;1c");
                } else {
                    self.reply(b"\x1b[?1;2c");
                }
            }
            'q' => {
                self.cursor_shape = match first(0) {
                    3 | 4 => CursorShape::Underline,
                    5 | 6 => CursorShape::Bar,
                    _ => CursorShape::Block,
                };
                self.cursor_blink = !matches!(first(0), 2 | 4 | 6);
                self.touch();
            }
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, _intermediates: &[u8], _ignore: bool, byte: u8) {
        match byte {
            b'7' => self.save_cursor(),
            b'8' => self.restore_cursor(),
            b'D' => self.line_feed(),
            b'E' => {
                self.cursor.1 = 0;
                self.line_feed();
            }
            b'M' => {
                if self.cursor.0 == self.scroll_top {
                    self.scroll_down(1);
                } else {
                    self.cursor.0 = self.cursor.0.saturating_sub(1);
                }
                self.touch();
            }
            b'c' => self.reset(),
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        // 0 and 2 set the window title; anything else (colors, links, the clipboard) is left.
        if let [kind, text] = params
            && matches!(*kind, b"0" | b"2")
        {
            self.title = String::from_utf8_lossy(text).into_owned();
            self.touch();
        }
    }
}

/// The byte-feeding side: the parser and the screen together, as the reader thread holds them.
pub(crate) struct Terminal {
    screen: Screen,
    parser: vte::Parser,
}

impl Terminal {
    pub(crate) fn new(cols: usize, rows: usize) -> Self {
        Self {
            screen: Screen::new(cols, rows),
            parser: vte::Parser::new(),
        }
    }

    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        self.screen.feed(&mut self.parser, bytes);
    }

    pub(crate) fn screen(&self) -> &Screen {
        &self.screen
    }

    pub(crate) fn screen_mut(&mut self) -> &mut Screen {
        &mut self.screen
    }

    pub(crate) fn resize(&mut self, cols: usize, rows: usize) {
        self.screen.resize(cols, rows);
    }
}

fn blank_grid(cols: usize, rows: usize) -> Vec<Vec<Cell>> {
    (0..rows).map(|_| blank_row(cols)).collect()
}

fn blank_row(cols: usize) -> Vec<Cell> {
    vec![Cell::default(); cols]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(cols: usize, rows: usize, bytes: &[u8]) -> Screen {
        let mut terminal = Terminal::new(cols, rows);
        terminal.feed(bytes);
        terminal.screen
    }

    fn row(screen: &Screen, y: usize) -> String {
        screen.row_text(y, 0, screen.cols())
    }

    #[test]
    fn text_is_printed_and_wrapped() {
        let screen = screen(5, 3, b"abcdef");
        assert_eq!(row(&screen, 0), "abcde");
        assert_eq!(row(&screen, 1), "f");
        assert_eq!(screen.cursor(), (1, 1));
    }

    #[test]
    fn carriage_return_and_line_feed_move_the_cursor() {
        let screen = screen(10, 3, b"one\r\ntwo");
        assert_eq!(row(&screen, 0), "one");
        assert_eq!(row(&screen, 1), "two");
        assert_eq!(screen.cursor(), (1, 3));
    }

    #[test]
    fn colors_bold_and_inverse_reach_the_cells() {
        let screen = screen(10, 1, b"\x1b[1;31;44mx\x1b[0m y");
        assert!(screen.line(0)[0].style.bold);
        assert_eq!(screen.line(0)[0].style.fg, Color::Indexed(1));
        assert_eq!(screen.line(0)[0].style.bg, Color::Indexed(4));
        assert!(!screen.line(0)[2].style.bold);
    }

    #[test]
    fn truecolor_and_palette_extended_colors() {
        let screen = screen(10, 1, b"\x1b[38;2;0;255;0ma\x1b[38;5;123mb");
        assert_eq!(screen.line(0)[0].style.fg, Color::Rgb(0, 255, 0));
        assert_eq!(screen.line(0)[1].style.fg, Color::Indexed(123));
    }

    #[test]
    fn the_colon_form_of_a_truecolor_is_read() {
        let screen = screen(10, 1, b"\x1b[38:2::10:20:30ma");
        assert_eq!(screen.line(0)[0].style.fg, Color::Rgb(10, 20, 30));
    }

    #[test]
    fn erase_line_and_display() {
        let screen = screen(5, 2, b"abcde\x1b[2K");
        assert_eq!(row(&screen, 0), "");
        assert_eq!(row(&screen, 1), "");
    }

    #[test]
    fn cursor_moves_and_reports_its_position() {
        let mut screen = screen(10, 5, b"\x1b[3;4H");
        assert_eq!(screen.cursor(), (2, 3));
        screen.feed(&mut vte::Parser::new(), b"\x1b[6n");
        assert_eq!(screen.take_responses(), b"\x1b[3;4R");
    }

    #[test]
    fn a_full_screen_scroll_keeps_the_top_line_in_the_scrollback() {
        let screen = screen(6, 2, b"one\r\ntwo\r\nthree");
        assert_eq!(screen.scrollback_len(), 1);
        assert_eq!(screen.back_text(0, 0, 6), "one");
        assert_eq!(row(&screen, 0), "two");
        assert_eq!(row(&screen, 1), "three");
    }

    #[test]
    fn the_alternate_screen_comes_back() {
        let screen = screen(10, 3, b"main\x1b[?1049hALT\x1b[?1049l");
        assert_eq!(row(&screen, 0), "main");
    }

    #[test]
    fn a_wide_character_takes_two_cells() {
        let screen = screen(6, 1, "日本".as_bytes());
        assert_eq!(screen.line(0)[0].ch, '日');
        assert!(screen.line(0)[1].continuation);
        assert_eq!(screen.line(0)[2].ch, '本');
        assert!(screen.line(0)[3].continuation);
        assert_eq!(screen.cursor(), (0, 4));
    }

    #[test]
    fn the_title_comes_from_osc_2() {
        let screen = screen(10, 1, b"\x1b]2;my title\x07");
        assert_eq!(screen.title(), "my title");
    }

    #[test]
    fn insert_and_delete_lines_stay_in_the_scroll_region() {
        let screen = screen(5, 4, b"a\r\nb\r\nc\r\nd\x1b[2;3r\x1b[2;1H\x1b[L");
        assert_eq!(row(&screen, 0), "a");
        assert_eq!(row(&screen, 1), "");
        assert_eq!(row(&screen, 2), "b");
        // Below the region, d did not move.
        assert_eq!(row(&screen, 3), "d");
    }

    #[test]
    fn resizing_keeps_what_fits_and_clamps_the_cursor() {
        let mut screen = screen(10, 4, b"0123456789\r\nabc");
        screen.resize(5, 2);
        assert_eq!(screen.cols(), 5);
        assert_eq!(screen.rows(), 2);
        assert_eq!(row(&screen, 0), "01234");
        assert!(screen.cursor().1 < 5);
    }

    #[test]
    fn insert_and_delete_characters() {
        let inserted = screen(6, 1, b"abcd\x1b[1;2H\x1b[2@");
        assert_eq!(row(&inserted, 0), "a  bcd");
        let deleted = screen(6, 1, b"abcdef\x1b[1;2H\x1b[2P");
        assert_eq!(row(&deleted, 0), "adef");
    }

    #[test]
    fn a_reset_clears_everything() {
        let screen = screen(5, 2, b"\x1b[31mred\x1bc");
        assert_eq!(row(&screen, 0), "");
        assert!(!screen.line(0)[0].style.bold);
        assert_eq!(screen.line(0)[0].style.fg, Color::Default);
    }
}
