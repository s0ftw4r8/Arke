//! Drawing one terminal and handling its keyboard and mouse: a grid of monospace cells, the
//! cursor, selection, copy and paste, wheel scrollback, and the keys sent to the shell.
//!
//! The screen and PTY live in a [`Session`](super::session::Session), which the reader thread
//! updates; this view draws a snapshot of it. Resizing is measured once per frame by a `canvas`
//! over the grid, and the shell is told when the number of columns or rows changes.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, ClipboardItem, Context, DispatchPhase, FocusHandle, HighlightStyle, Hsla,
    IntoElement, KeyDownEvent, Keystroke, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Render, ScrollDelta, ScrollEvent, SharedString, StyledText, Task,
    UnderlineStyle, Window, div, prelude::*, px,
};
use rust_i18n::t;

use super::screen::{Cell, Color, CursorShape, Style};
use super::session::Session;
use crate::theme;

/// A point of the screen: the line (scrollback lines first), then the column.
type Point = (usize, usize);

/// What is selected: the fixed end and the end that follows the pointer.
#[derive(Clone, Copy, Debug)]
struct Selection {
    anchor: Point,
    head: Point,
}

impl Selection {
    fn ordered(&self) -> (Point, Point) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    /// Whether `(line, col)` is part of it.
    fn contains(&self, line: usize, col: usize) -> bool {
        let (start, end) = self.ordered();
        if line < start.0 || line > end.0 {
            return false;
        }
        if line == start.0 && col < start.1 {
            return false;
        }
        if line == end.0 && col > end.1 {
            return false;
        }
        true
    }
}

/// The cells a terminal is drawn in, measured once per frame.
#[derive(Clone, Copy, Debug)]
struct Metrics {
    cell: (f32, f32),
    cols: usize,
    rows: usize,
}

/// Told when the shell's title or its end changes (the dock's header, the window's title bar).
type ChangeHandler = Box<dyn Fn(&mut App)>;

#[expect(
    clippy::struct_excessive_bools,
    reason = "one bool per piece of terminal state the view tracks, each its own flag"
)]
pub(crate) struct TerminalView {
    session: Arc<Session>,
    focus: FocusHandle,
    metrics: Metrics,
    /// Lines scrolled up from the newest.
    scroll: usize,
    selection: Option<Selection>,
    selecting: bool,
    /// The cursor's blink phase, flipped by a timer.
    blink_on: bool,
    /// The shell has ended.
    exited: bool,
    /// Take the keyboard as soon as the view is drawn (a new or selected tab).
    focus_pending: bool,
    /// What the tab around it was last told: the shell's title and whether it ended. Only these
    /// are told, not every line of output.
    reported: (String, bool),
    /// Told when the reported pair changes (the dock's header, the terminal window's title bar).
    on_change: Option<ChangeHandler>,
    /// Kept alive while the view is: the task that follows the shell's output.
    wake: Option<Task<()>>,
    /// Kept alive while the view is: the cursor's blink timer.
    blink: Option<Task<()>>,
}

impl TerminalView {
    /// Opens a view on `session` and starts following its output.
    pub(crate) fn open(session: Arc<Session>, cx: &mut App) -> gpui::Entity<Self> {
        let reported = (session.title(), session.exited());
        let view = cx.new(|cx| Self {
            session,
            focus: cx.focus_handle(),
            metrics: Metrics {
                cell: (8., 17.),
                cols: super::session::DEFAULT_COLS,
                rows: super::session::DEFAULT_ROWS,
            },
            scroll: 0,
            selection: None,
            selecting: false,
            blink_on: true,
            exited: false,
            focus_pending: true,
            reported,
            on_change: None,
            wake: None,
            blink: None,
        });
        view.update(cx, Self::start);
        view
    }

    /// Called when the shell's title or its end changes: the dock and the terminal window draw
    /// both in their headers.
    pub(crate) fn set_on_change(&mut self, on_change: impl Fn(&mut App) + 'static) {
        self.on_change = Some(Box::new(on_change));
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if let Some(wake) = self.session.take_wake() {
            self.wake = Some(cx.spawn(async move |this, cx| {
                while wake.recv_async().await.is_ok() {
                    // A burst of output sends one wake-up per read: draw once for all of them.
                    while wake.try_recv().is_ok() {}
                    if this
                        .update(cx, |this, cx| {
                            this.follow(cx);
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
        self.blink = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(530))
                    .await;
                if this
                    .update(cx, |this, cx| {
                        this.blink_on = !this.blink_on;
                        this.exited = this.session.exited();
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    /// New output: keep the scroll position inside the scrollback and notice the shell's end.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let back = self.session.scrollback_len();
        self.scroll = self.scroll.min(back);
        self.exited = self.session.exited();
        let reported = (self.session.title(), self.exited);
        if reported != self.reported {
            self.reported = reported;
            if let Some(on_change) = &self.on_change {
                on_change(cx);
            }
        }
    }

    pub(crate) fn title(&self) -> String {
        self.session.title()
    }

    pub(crate) fn is_exited(&self) -> bool {
        self.exited || self.session.exited()
    }

    /// Takes the keyboard the next time the view is drawn (a new tab, a tab picked, a terminal
    /// moved back from its window).
    pub(crate) fn request_focus(&mut self, cx: &mut Context<Self>) {
        if !self.focus_pending {
            self.focus_pending = true;
            cx.notify();
        }
    }

    /// Puts the keyboard in the terminal, if `window` is its.
    pub(crate) fn focus_in(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    fn metrics(&self) -> (f32, f32) {
        self.metrics.cell
    }

    fn cols(&self) -> usize {
        self.metrics.cols
    }

    fn rows(&self) -> usize {
        self.metrics.rows
    }

    /// Measures the cells the terminal is drawn with, from the monospace font.
    fn measure(window: &Window) -> (f32, f32) {
        let size = theme::scaled_px(13.);
        let font = gpui::Font {
            family: theme::MONO_FONT.into(),
            features: gpui::FontFeatures::default(),
            fallbacks: None,
            weight: gpui::FontWeight::NORMAL,
            style: gpui::FontStyle::Normal,
        };
        let text = window.text_system();
        let id = text.resolve_font(&font);
        let width = text.advance(id, size, 'M').map_or_else(
            |_| f32::from(size) * 0.6,
            |advance| f32::from(advance.width),
        );
        // The glyphs' own height, plus the little leading a line box has.
        let height =
            f32::from(text.ascent(id, size) + text.descent(id, size)) + f32::from(size) * 0.15;
        (width.max(1.), height.max(1.))
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let lines = match event.delta {
            ScrollDelta::Lines(point) => point.y,
            ScrollDelta::Pixels(point) => f32::from(point.y) / self.metrics().1,
        };
        let steps = lines.round() as i32;
        if steps == 0 {
            return;
        }
        // The wheel down (a positive delta) moves toward the newest line.
        if steps > 0 {
            self.scroll_down(steps.unsigned_abs() as usize);
        } else {
            self.scroll_up(steps.unsigned_abs() as usize);
        }
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        let key = keystroke.key.as_str();
        // The window's shortcut for this panel stays the window's.
        if modifiers.control && key == "`" {
            return;
        }
        if modifiers.control && modifiers.shift && key.eq_ignore_ascii_case("c") {
            self.copy(cx);
            cx.stop_propagation();
            return;
        }
        if modifiers.control && modifiers.shift && key.eq_ignore_ascii_case("v") {
            self.paste(cx);
            cx.stop_propagation();
            return;
        }
        if modifiers.control && modifiers.shift && key.eq_ignore_ascii_case("a") {
            self.select_all();
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if modifiers.shift && !modifiers.control && !modifiers.alt && key == "insert" {
            self.paste(cx);
            cx.stop_propagation();
            return;
        }
        if modifiers.shift && !modifiers.control && !modifiers.alt && key == "pageup" {
            self.scroll_up(self.rows().saturating_sub(1));
            cx.stop_propagation();
            return;
        }
        if modifiers.shift && !modifiers.control && !modifiers.alt && key == "pagedown" {
            self.scroll_down(self.rows().saturating_sub(1));
            cx.stop_propagation();
            return;
        }
        if self.exited {
            return;
        }
        // AltGr (or any layout that makes the typed character something else): the character
        // alone, without an Escape in front of it.
        if event.prefer_character_input
            && let Some(text) = keystroke
                .key_char
                .as_deref()
                .filter(|text| !text.is_empty())
        {
            self.session.write(text.as_bytes());
            self.scroll = 0;
            cx.notify();
            cx.stop_propagation();
            return;
        }
        let app_cursor = self.session.app_cursor_keys();
        if let Some(bytes) = encode(keystroke, app_cursor) {
            self.session.write(&bytes);
            // Typing returns to the newest line, as every terminal does.
            self.scroll = 0;
            cx.notify();
            cx.stop_propagation();
        }
    }

    fn scroll_up(&mut self, lines: usize) {
        self.scroll = (self.scroll + lines).min(self.session.scrollback_len());
    }

    fn scroll_down(&mut self, lines: usize) {
        self.scroll = self.scroll.saturating_sub(lines);
    }

    fn copy(&mut self, cx: &mut App) {
        let Some(selection) = self.selection else {
            return;
        };
        let (start, end) = selection.ordered();
        let text = self.session.text_between(start, (end.0, end.1 + 1));
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, cx: &mut App) {
        if self.exited {
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        let bracketed = self.session.bracketed_paste();
        if bracketed {
            self.session.write(b"\x1b[200~");
            self.session.write(text.as_bytes());
            self.session.write(b"\x1b[201~");
        } else {
            self.session.write(text.as_bytes());
        }
    }

    fn select_all(&mut self) {
        let snapshot = self.session.snapshot(0, self.rows());
        let back = self.session.scrollback_len();
        let cols = snapshot.lines.first().map_or(1, Vec::len);
        let last = back + snapshot.lines.len().saturating_sub(1);
        self.selection = Some(Selection {
            anchor: (0, 0),
            head: (last, cols.saturating_sub(1)),
        });
    }

    /// Where the pointer is, in the screen's points, from the grid's bounds this frame.
    fn point_at(
        bounds: gpui::Bounds<Pixels>,
        position: gpui::Point<Pixels>,
        cell: (f32, f32),
        top: usize,
        cols: usize,
        rows: usize,
        lines: usize,
    ) -> Point {
        let col = (f32::from(position.x - bounds.left()) / cell.0).floor();
        let row = (f32::from(position.y - bounds.top()) / cell.1).floor();
        let col = if col < 0. {
            0
        } else {
            (col as usize).min(cols.saturating_sub(1))
        };
        let row = if row < 0. {
            0
        } else {
            (row as usize).min(rows.saturating_sub(1))
        };
        (top + row.min(lines.saturating_sub(1)), col)
    }

    /// The canvas over the grid: measures it, and takes the mouse for selection and paste.
    #[expect(
        clippy::too_many_lines,
        reason = "the pointer's three events and the frame's measurement are one drawing pass"
    )]
    fn overlay(
        &self,
        top: usize,
        rows: usize,
        cols: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let _ = window;
        let cell = self.metrics();
        let weak = cx.entity().downgrade();
        let focus = self.focus.clone();
        let mouse = {
            move |bounds: gpui::Bounds<Pixels>, window: &mut Window, _cx: &mut App| {
                let lines = rows;
                let down = {
                    let weak = weak.clone();
                    let focus = focus.clone();
                    move |event: &MouseDownEvent,
                          phase: DispatchPhase,
                          window: &mut Window,
                          cx: &mut App| {
                        if phase != DispatchPhase::Bubble || !bounds.contains(&event.position) {
                            return;
                        }
                        window.focus(&focus, cx);
                        let point =
                            Self::point_at(bounds, event.position, cell, top, cols, rows, lines);
                        match event.button {
                            MouseButton::Left => {
                                let _ = weak.update(cx, |this, cx| {
                                    this.selection = Some(Selection {
                                        anchor: point,
                                        head: point,
                                    });
                                    this.selecting = true;
                                    cx.notify();
                                });
                            }
                            MouseButton::Right => {
                                let _ = weak.update(cx, |this, cx| this.paste(cx));
                            }
                            _ => {}
                        }
                    }
                };
                window.on_mouse_event(down);
                let moving = {
                    let weak = weak.clone();
                    move |event: &MouseMoveEvent,
                          phase: DispatchPhase,
                          _: &mut Window,
                          cx: &mut App| {
                        if phase != DispatchPhase::Bubble {
                            return;
                        }
                        let point =
                            Self::point_at(bounds, event.position, cell, top, cols, rows, lines);
                        let _ = weak.update(cx, |this, cx| {
                            if !this.selecting {
                                return;
                            }
                            if let Some(selection) = this.selection.as_mut() {
                                selection.head = point;
                                cx.notify();
                            }
                        });
                    }
                };
                window.on_mouse_event(moving);
                let up = {
                    let weak = weak.clone();
                    move |event: &MouseUpEvent,
                          phase: DispatchPhase,
                          _: &mut Window,
                          cx: &mut App| {
                        if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                            return;
                        }
                        let _ = weak.update(cx, |this, cx| {
                            if this.selecting {
                                this.selecting = false;
                                cx.notify();
                            }
                        });
                    }
                };
                window.on_mouse_event(up);
            }
        };
        let measure = {
            let weak = cx.entity().downgrade();
            move |bounds: gpui::Bounds<Pixels>, window: &mut Window, cx: &mut App| {
                let cell = Self::measure(window);
                let cols = (f32::from(bounds.size.width) / cell.0).floor().max(2.) as usize;
                let rows = (f32::from(bounds.size.height) / cell.1).floor().max(2.) as usize;
                let _ = weak.update(cx, |this, cx| {
                    if this.metrics.cols != cols || this.metrics.rows != rows {
                        this.metrics = Metrics { cell, cols, rows };
                        this.session.resize(cols, rows);
                        this.scroll = this.scroll.min(this.session.scrollback_len());
                        cx.notify();
                    } else if this.metrics.cell != cell {
                        this.metrics.cell = cell;
                        cx.notify();
                    }
                });
            }
        };
        gpui::canvas(measure, move |bounds, (), window, cx| {
            mouse(bounds, window, cx);
        })
        .absolute()
        .inset_0()
        .into_any_element()
    }

    /// The terminal background: the file list's paper.
    fn background() -> Hsla {
        theme::paper().into()
    }

    /// Draws one row's text with the styles and the selection.
    fn row(
        line: &[Cell],
        line_index: usize,
        selection: Option<(Point, Point)>,
        cursor: Option<(usize, usize)>,
        cursor_on: bool,
        palette: &Palette,
        background: Hsla,
        focused: bool,
    ) -> AnyElement {
        let mut text = String::with_capacity(line.len());
        let mut runs: Vec<(std::ops::Range<usize>, HighlightStyle)> = Vec::new();
        for (col, cell) in line.iter().enumerate() {
            if cell.continuation {
                continue;
            }
            let start = text.len();
            text.push(cell.ch);
            let end = text.len();
            let mut style = resolve(cell.style, palette, background);
            if selection.is_some_and(|(start, end)| {
                Selection {
                    anchor: start,
                    head: end,
                }
                .contains(line_index, col)
            }) {
                style.background = Some(theme::selection().into());
            }
            if let Some((crow, ccol)) = cursor
                && cursor_on
                && focused
                && crow == line_index
                && ccol == col
            {
                style.background = Some(theme::signal().into());
                style.foreground = background;
            }
            let highlight = style.highlight();
            if let Some((range, last)) = runs.last_mut()
                && last == &highlight
                && range.end == start
            {
                range.end = end;
            } else {
                runs.push((start..end, highlight));
            }
        }
        let styled = StyledText::new(SharedString::from(text)).with_highlights(runs);
        div()
            .h(px(cell_height(palette)))
            .flex_none()
            .whitespace_nowrap()
            .child(styled)
            .into_any_element()
    }
}

/// The cell height, kept beside the palette so a row can size itself.
fn cell_height(palette: &Palette) -> f32 {
    palette.cell_height
}

/// A resolved cell color and attributes, as the theme shows them.
#[expect(
    clippy::struct_excessive_bools,
    reason = "one bool per text attribute a cell can have, as the terminal's styles name them"
)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Resolved {
    foreground: Hsla,
    /// `None`: the terminal's own background shows through.
    background: Option<Hsla>,
    bold: bool,
    italic: bool,
    underline: bool,
    strikethrough: bool,
}

impl Resolved {
    fn highlight(self) -> HighlightStyle {
        HighlightStyle {
            color: Some(self.foreground),
            font_weight: self.bold.then_some(gpui::FontWeight::BOLD),
            font_style: self.italic.then_some(gpui::FontStyle::Italic),
            background_color: self.background,
            underline: self.underline.then_some(UnderlineStyle {
                thickness: px(1.),
                color: None,
                wavy: false,
            }),
            strikethrough: self.strikethrough.then_some(gpui::StrikethroughStyle {
                thickness: px(1.),
                color: None,
            }),
            ..HighlightStyle::default()
        }
    }
}

/// The color a cell asks for, or `default` when it asks for none.
fn color_of(color: Color, default: Hsla, palette: &Palette) -> Hsla {
    match color {
        Color::Default => default,
        Color::Indexed(index) => palette.entry(index),
        Color::Rgb(r, g, b) => {
            gpui::rgba(u32::from(r) << 24 | u32::from(g) << 16 | u32::from(b) << 8 | 0xff).into()
        }
    }
}

/// Resolves a cell's style against the terminal's colors: inverse swaps, hidden hides, bold
/// brightens a palette color as Windows Terminal does, dim fades.
fn resolve(style: Style, palette: &Palette, background: Hsla) -> Resolved {
    let mut foreground = color_of(style.fg, palette.foreground, palette);
    let mut back = match style.bg {
        Color::Default => None,
        _ => Some(color_of(style.bg, background, palette)),
    };
    if style.bold
        && let Color::Indexed(index @ 0..=7) = style.fg
    {
        foreground = palette.entry(index + 8);
    }
    if style.dim {
        foreground = foreground.opacity(0.65);
    }
    if style.inverse {
        let swapped = back.unwrap_or(background);
        back = Some(foreground);
        foreground = swapped;
    }
    if style.hidden {
        foreground = back.unwrap_or(background);
    }
    Resolved {
        foreground,
        background: back,
        bold: style.bold,
        italic: style.italic,
        underline: style.underline,
        strikethrough: style.strikethrough,
    }
}

/// The terminal's colors: the standard 256-color palette, worked out once per frame that needs
/// it.
struct Palette {
    foreground: Hsla,
    cell_height: f32,
    standard: [Hsla; 16],
}

impl Palette {
    fn new(cell_height: f32) -> Self {
        let dark = theme::is_dark();
        let rgb = |hex: u32| -> Hsla { gpui::rgb(hex).into() };
        let standard = if dark {
            [
                0x0C0C0C, 0xC50F1F, 0x13A10E, 0xC19C00, 0x0037DA, 0x881798, 0x3A96DD, 0xCCCCCC,
                0x767676, 0xE74856, 0x16C60C, 0xF9F1A5, 0x3B78FF, 0xB4009E, 0x61D6D6, 0xF2F2F2,
            ]
        } else {
            [
                0x000000, 0xC50F1F, 0x107C10, 0x8A6D00, 0x0037DA, 0x881798, 0x2B7BC8, 0x767676,
                0x5F5F5F, 0xC50F1F, 0x107C10, 0x8A6D00, 0x0037DA, 0x881798, 0x2B7BC8, 0x1A1A1A,
            ]
        }
        .map(rgb);
        Self {
            foreground: theme::text().into(),
            cell_height,
            standard,
        }
    }

    fn entry(&self, index: u8) -> Hsla {
        match index {
            0..=15 => self.standard[usize::from(index)],
            16..=231 => {
                let n = index - 16;
                let steps = [0u8, 95, 135, 175, 215, 255];
                let r = steps[usize::from(n / 36)];
                let g = steps[usize::from((n % 36) / 6)];
                let b = steps[usize::from(n % 6)];
                gpui::rgb(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b)).into()
            }
            _ => {
                let value = 8 + (index - 232) * 10;
                gpui::rgb(u32::from(value) << 16 | u32::from(value) << 8 | u32::from(value)).into()
            }
        }
    }
}

impl Render for TerminalView {
    #[expect(
        clippy::too_many_lines,
        reason = "the terminal's whole frame: its rows, cursor, status line and the mouse layer"
    )]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::a11y::sync(window);
        if std::mem::take(&mut self.focus_pending) {
            window.focus(&self.focus, cx);
        }
        let focused = self.focus.is_focused(window);
        let (cell_w, cell_h) = self.metrics();
        let (cols, rows) = (self.cols(), self.rows());
        let snapshot = self.session.snapshot(self.scroll, rows);
        let palette = Palette::new(cell_h);
        let background = Self::background();
        let lines: Vec<AnyElement> = snapshot
            .lines
            .iter()
            .enumerate()
            .map(|(row, line)| {
                let absolute = snapshot.top + row;
                Self::row(
                    line,
                    absolute,
                    self.selection.map(|s| s.ordered()),
                    snapshot.cursor.map(|(row, col)| (snapshot.top + row, col)),
                    self.blink_on || !snapshot.cursor_blinks,
                    &palette,
                    background,
                    focused,
                )
            })
            .collect();
        // The cursor as an outline or a bar over the grid; a block is the cell's own colors.
        let cursor = snapshot
            .cursor
            .filter(|_| snapshot.cursor_visible && (self.blink_on || !snapshot.cursor_blinks));
        let cursor_mark = cursor.and_then(|(row, col)| {
            let shape = snapshot.cursor_shape;
            let color: Hsla = if focused {
                theme::signal().into()
            } else {
                theme::text_muted().into()
            };
            let (left, top, width, height) = match shape {
                CursorShape::Block if focused => return None,
                CursorShape::Block => (
                    col as f32 * cell_w,
                    row as f32 * cell_h,
                    cell_w.max(2.),
                    cell_h,
                ),
                CursorShape::Underline => (
                    col as f32 * cell_w,
                    row as f32 * cell_h + cell_h - 2.,
                    cell_w.max(2.),
                    2.,
                ),
                CursorShape::Bar => (col as f32 * cell_w, row as f32 * cell_h, 2., cell_h),
            };
            let element = div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(width))
                .h(px(height))
                .when(shape == CursorShape::Block, gpui::Styled::border_1)
                .border_color(color)
                .when(shape == CursorShape::Block, |d| {
                    d.bg(gpui::transparent_black())
                })
                .when(shape != CursorShape::Block, |d| d.bg(color))
                .into_any_element();
            Some(element)
        });
        let starting = self.session.starting();
        let status = (self.exited || starting).then(|| {
            let text = if self.exited {
                t!("terminal.exited").into_owned()
            } else {
                t!("terminal.starting").into_owned()
            };
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .px(theme::s_8())
                .py(theme::s_2())
                .text_size(theme::fs_11())
                .text_color(theme::text_muted())
                .bg(theme::overlay())
                .child(SharedString::from(text))
                .into_any_element()
        });
        let overlay = self.overlay(snapshot.top, rows, cols, window, cx);
        div()
            .id("terminal")
            .debug_selector(|| "terminal".to_owned())
            .relative()
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    this.focus_in(window, cx);
                }),
            )
            .bg(background)
            .text_color(theme::text())
            .font_family(theme::MONO_FONT)
            .text_size(theme::scaled_px(13.))
            .line_height(px(cell_h))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .children(lines),
            )
            .children(cursor_mark)
            .children(status)
            .child(overlay)
    }
}

/// The bytes a keystroke sends to the shell, if any.
fn encode(keystroke: &Keystroke, app_cursor: bool) -> Option<Vec<u8>> {
    let modifiers = keystroke.modifiers;
    if modifiers.platform {
        return None;
    }
    let key = keystroke.key.as_str();
    let shift = modifiers.shift;
    let alt = modifiers.alt;
    let control = modifiers.control;
    let modifier = u8::from(shift) + u8::from(alt) * 2 + u8::from(control) * 4;
    let has_modifier = modifier > 0;
    let cursor = |letter: char| {
        if app_cursor && !has_modifier {
            format!("\x1bO{letter}")
        } else if has_modifier {
            format!("\x1b[1;{}{letter}", modifier + 1)
        } else {
            format!("\x1b[{letter}")
        }
    };
    // The named keys first: Ctrl+Right is a modified arrow, not Ctrl+R.
    let sequence = match key {
        "enter" => Some("\r".to_owned()),
        "tab" if shift => Some("\x1b[Z".to_owned()),
        "tab" => Some("\t".to_owned()),
        "backspace" => Some("\x7f".to_owned()),
        "escape" => Some("\x1b".to_owned()),
        "up" => Some(cursor('A')),
        "down" => Some(cursor('B')),
        "right" => Some(cursor('C')),
        "left" => Some(cursor('D')),
        "home" => Some(cursor('H')),
        "end" => Some(cursor('F')),
        "insert" => Some(numeric(2, modifier)),
        "delete" => Some(numeric(3, modifier)),
        "pageup" => Some(numeric(5, modifier)),
        "pagedown" => Some(numeric(6, modifier)),
        "f1" => Some(function(1, modifier, 'P')),
        "f2" => Some(function(2, modifier, 'Q')),
        "f3" => Some(function(3, modifier, 'R')),
        "f4" => Some(function(4, modifier, 'S')),
        "f5" => Some(numeric(15, modifier)),
        "f6" => Some(numeric(17, modifier)),
        "f7" => Some(numeric(18, modifier)),
        "f8" => Some(numeric(19, modifier)),
        "f9" => Some(numeric(20, modifier)),
        "f10" => Some(numeric(21, modifier)),
        "f11" => Some(numeric(23, modifier)),
        "f12" => Some(numeric(24, modifier)),
        _ => None,
    };
    if let Some(sequence) = sequence {
        return Some(sequence.into_bytes());
    }
    // Ctrl with a letter or a bracket is a control character.
    if control && !alt && key == "space" {
        return Some(vec![0]);
    }
    if control
        && !alt
        && let Some(ch) = key.chars().next()
    {
        let code = match ch.to_ascii_lowercase() {
            'a'..='z' => Some((ch.to_ascii_lowercase() as u8) & 0x1f),
            '[' => Some(0x1b),
            '\\' => Some(0x1c),
            ']' => Some(0x1d),
            '^' => Some(0x1e),
            '_' => Some(0x1f),
            _ => None,
        };
        if let Some(code) = code {
            return Some(vec![code]);
        }
    }
    // A printable character, as the keyboard made it (a dead key or a layout may turn it into
    // something else than the key's name).
    let typed = keystroke
        .key_char
        .as_ref()
        .filter(|text| !text.is_empty())
        .cloned()
        .or_else(|| (key.chars().count() == 1 && !control).then(|| key.to_owned()))?;
    let mut bytes = Vec::new();
    if alt {
        bytes.push(0x1b);
    }
    bytes.extend(typed.into_bytes());
    Some(bytes)
}

/// `CSI n ~` with modifiers (`CSI n;m ~`).
fn numeric(n: u16, modifier: u8) -> String {
    if modifier == 0 {
        format!("\x1b[{n}~")
    } else {
        format!("\x1b[{n};{}~", u16::from(modifier) + 1)
    }
}

/// `F1`-`F4`: `SS3 P` (or `CSI 1;m P` with modifiers).
fn function(n: u8, modifier: u8, letter: char) -> String {
    if modifier == 0 {
        format!("\x1bO{letter}")
    } else {
        format!("\x1b[{n};{}{letter}", u16::from(modifier) + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, point};

    fn keys(key: &str) -> Keystroke {
        Keystroke {
            modifiers: Modifiers::none(),
            key: key.into(),
            key_char: Some(key.into()),
        }
    }

    #[test]
    fn a_letter_is_typed_as_itself() {
        assert_eq!(encode(&keys("a"), false), Some(b"a".to_vec()));
    }

    #[test]
    fn ctrl_c_is_the_control_character() {
        let mut stroke = keys("c");
        stroke.modifiers = Modifiers {
            control: true,
            ..Modifiers::none()
        };
        assert_eq!(encode(&stroke, false), Some(vec![0x03]));
    }

    #[test]
    fn ctrl_space_is_nul() {
        let mut stroke = keys("space");
        stroke.modifiers = Modifiers {
            control: true,
            ..Modifiers::none()
        };
        assert_eq!(encode(&stroke, false), Some(vec![0]));
    }

    #[test]
    fn the_panels_shortcuts_are_valid_keys() {
        for shortcut in ["ctrl-`", "ctrl-shift-`"] {
            assert!(
                Keystroke::parse(shortcut).is_ok(),
                "{shortcut} doesn't parse"
            );
        }
    }

    #[test]
    fn arrows_and_function_keys_have_their_sequences() {
        assert_eq!(encode(&keys("up"), false), Some(b"\x1b[A".to_vec()));
        assert_eq!(encode(&keys("up"), true), Some(b"\x1bOA".to_vec()));
        assert_eq!(encode(&keys("f5"), false), Some(b"\x1b[15~".to_vec()));
        assert_eq!(encode(&keys("delete"), false), Some(b"\x1b[3~".to_vec()));
    }

    #[test]
    fn a_modified_arrow_says_which_keys_are_held() {
        let mut stroke = keys("right");
        stroke.modifiers = Modifiers {
            control: true,
            ..Modifiers::none()
        };
        assert_eq!(encode(&stroke, false), Some(b"\x1b[1;5C".to_vec()));
    }

    #[test]
    fn the_selection_is_read_in_either_direction() {
        let selection = Selection {
            anchor: (4, 2),
            head: (0, 1),
        };
        let (start, end) = selection.ordered();
        assert_eq!((start, end), ((0, 1), (4, 2)));
        assert!(selection.contains(0, 1));
        assert!(!selection.contains(0, 0));
        assert!(selection.contains(4, 2));
        assert!(!selection.contains(4, 3));
    }

    #[test]
    fn the_pointer_maps_to_a_cell() {
        let bounds = gpui::Bounds::new(point(px(10.), px(20.)), gpui::size(px(100.), px(100.)));
        let point =
            TerminalView::point_at(bounds, point(px(34.), px(55.)), (10., 20.), 3, 10, 5, 5);
        assert_eq!(point, (3 + 1, 2));
    }
}
