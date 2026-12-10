//! The terminal at the bottom of the window: starting shells, the dock's tabs and its header,
//! moving a terminal to a window of its own and back, and the line above it that is dragged.
//!
//! The screen, session, view and window live in `crate::terminal`. A session starts on a
//! background thread: the panel opens at once and the tab appears when the shell is up.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    AnyElement, Context, CursorStyle, MouseDownEvent, MouseMoveEvent, Pixels, Window, div,
    prelude::*, px, svg,
};
use rust_i18n::t;

use super::Workspace;
use crate::assets::Icon;
use crate::components::{IconButton, IconButtonSize};
use crate::settings::SettingsStore;
use crate::splitter::{DragEnd, Splitter};
use crate::terminal::dock::{DEFAULT_HEIGHT, MAX_SHARE, MIN_HEIGHT};
use crate::terminal::{Session, TerminalView};
use crate::theme;

impl Workspace {
    /// Ctrl+` and the command palette: show the dock (starting a terminal when there is none) or
    /// hide it. Hiding keeps the shells running; showing brings them back.
    pub(super) fn toggle_terminal(
        &mut self,
        _: &super::ToggleTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.terminal.is_open() {
            self.terminal.close();
            let view = self.active_view().clone();
            view.update(cx, |_, cx| cx.notify());
            // The terminal had the keyboard, and it is gone from the window now.
            self.focus_active(window, cx);
            cx.notify();
            return;
        }
        self.terminal.open();
        if self.terminal.is_empty() && self.terminal.pending == 0 {
            let folder = self.terminal_folder(cx);
            self.start_terminal(folder, window, cx);
        } else if let Some(view) = self.terminal.active_view().cloned() {
            view.update(cx, TerminalView::request_focus);
        }
        cx.notify();
    }

    /// Ctrl+Shift+` and the command palette: a new terminal tab, in the active tab's folder.
    pub(super) fn new_terminal_tab(
        &mut self,
        _: &super::NewTerminalTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminal.open();
        let folder = self.terminal_folder(cx);
        self.start_terminal(folder, window, cx);
        cx.notify();
    }

    /// The folder a new terminal starts in: the active tab's, unless it is a page or a remote
    /// location (a shell can't run there).
    fn terminal_folder(&self, cx: &Context<Self>) -> PathBuf {
        let path = self
            .active_view()
            .read(cx)
            .display_path()
            .map(PathBuf::from);
        path.filter(|path| !arke_core::remote::is_remote(path))
            .unwrap_or_else(crate::app_windows::home_folder)
    }

    /// Starts a shell in `folder` on a background thread, then puts its tab in the dock.
    fn start_terminal(&mut self, folder: PathBuf, _window: &mut Window, cx: &mut Context<Self>) {
        self.terminal.pending += 1;
        let (tx, rx) = flume::bounded(1);
        let start = folder.clone();
        crate::platform::spawn_thread("terminal-start", move || {
            let _sent = tx.send(Session::spawn(
                &start,
                crate::terminal::session::DEFAULT_COLS,
                crate::terminal::session::DEFAULT_ROWS,
            ));
        });
        cx.spawn(async move |this, cx| {
            let result = rx.recv_async().await;
            let _ = this.update(cx, |workspace, cx| {
                workspace.terminal.pending = workspace.terminal.pending.saturating_sub(1);
                match result {
                    Ok(Ok(session)) => {
                        let view = TerminalView::open(Arc::new(session), cx);
                        view.update(cx, TerminalView::request_focus);
                        Self::watch_terminal(view.clone(), cx);
                        workspace.terminal.add(view);
                    }
                    Ok(Err(err)) => {
                        log::warn!("couldn't start a terminal in {}: {err}", folder.display());
                        workspace.terminal.open();
                    }
                    Err(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A terminal moved back from its own window: shown in the dock again, in front.
    pub(crate) fn adopt_terminal(
        &mut self,
        view: gpui::Entity<TerminalView>,
        cx: &mut Context<Self>,
    ) {
        view.update(cx, TerminalView::request_focus);
        Self::watch_terminal(view.clone(), cx);
        self.terminal.adopt(view);
        self.terminal.open();
        cx.notify();
    }

    /// The dock's header draws the shell's title and whether it ended, which the terminal view
    /// tells the window when they change.
    fn watch_terminal(view: gpui::Entity<TerminalView>, cx: &mut Context<Self>) {
        let workspace = cx.entity().downgrade();
        view.update(cx, |view, _| {
            view.set_on_change(move |cx| {
                let _ = workspace.update(cx, |_, cx| cx.notify());
            });
        });
    }

    /// Closes the terminal tab at `ix`; its shell ends with it.
    pub(super) fn close_terminal_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.terminal.close_tab(ix) {
            if let Some(view) = self.terminal.active_view().cloned() {
                view.update(cx, TerminalView::request_focus);
            }
            cx.notify();
        }
    }

    /// Moves the terminal in front to a window of its own; it stays there if the window could not
    /// open.
    fn detach_terminal(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.terminal.take_active() else {
            return;
        };
        let dock = cx.entity().downgrade();
        let window = crate::terminal::window::open(view.clone(), Some(dock), cx);
        if window.is_none() {
            self.terminal.add(view);
        }
        cx.notify();
    }

    /// The dock's height: what it was dragged to, or the default, at the window's scale and never
    /// more than half of it.
    fn terminal_height(&self, window: &Window, cx: &Context<Self>) -> Pixels {
        let saved = SettingsStore::try_global(cx)
            .map_or(0., |store| store.read(cx).settings.terminal_height);
        let base = if self.terminal_drag_height > 0. {
            self.terminal_drag_height
        } else if saved > 0. {
            saved
        } else {
            DEFAULT_HEIGHT
        };
        let room = f32::from(window.viewport_size().height) * MAX_SHARE;
        let least = f32::from(theme::scaled_px(MIN_HEIGHT));
        let wanted = f32::from(theme::scaled_px(base)).min(room.max(least));
        px(wanted)
    }

    /// The divider above the dock: dragged to size it, double-clicked back to the default.
    fn terminal_edge(&self, cx: &mut Context<Self>) -> AnyElement {
        let hit = div().w_full().h(theme::s_8()).flex().items_center();
        let line = div().w_full().h(px(1.)).bg(theme::line());
        Splitter::new("terminal-edge", CursorStyle::ResizeRow)
            .dragging(self.dividers.terminal)
            .on_start(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.dividers.terminal = true;
                cx.notify();
            }))
            .on_double_click(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.terminal_drag_height = 0.;
                SettingsStore::global(cx).update(cx, |store, cx| {
                    store.update(|settings| settings.terminal_height = 0., cx);
                });
                cx.notify();
            }))
            .on_drag(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                let bottom = f32::from(window.viewport_size().height);
                let base =
                    (bottom - f32::from(event.position.y)) * 100. / theme::scale_pct() as f32;
                let room = f32::from(window.viewport_size().height) * MAX_SHARE;
                let base = base.min(room * 100. / theme::scale_pct() as f32);
                this.terminal_drag_height = base.max(MIN_HEIGHT);
                cx.notify();
            }))
            .on_end(cx.listener(|this, _: &DragEnd, _, cx| {
                if std::mem::take(&mut this.dividers.terminal) {
                    let height = this.terminal_drag_height;
                    SettingsStore::global(cx).update(cx, |store, cx| {
                        store.update(|settings| settings.terminal_height = height, cx);
                    });
                    this.terminal_drag_height = 0.;
                    cx.notify();
                }
            }))
            .render(hit, line)
            .into_any_element()
    }

    /// The dock under the window's content, when it is open.
    pub(super) fn render_terminal_dock(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.terminal.is_open() {
            return None;
        }
        let height = self.terminal_height(window, cx);
        let placed = !self.terminal.is_empty() || self.terminal.pending > 0;
        let body: AnyElement = match self.terminal.active_view().cloned() {
            Some(view) => div().size_full().child(view).into_any_element(),
            None => Self::terminal_empty_state(cx),
        };
        let header = (height > theme::scaled_px(MIN_HEIGHT)).then(|| self.terminal_header(cx));
        Some(
            div()
                .id("terminal-dock")
                .debug_selector(|| "terminal-dock".to_owned())
                .flex_none()
                .w_full()
                .h(height)
                .flex()
                .flex_col()
                .child(self.terminal_edge(cx))
                .children(header)
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .when(!placed, |d| d.border_t_1().border_color(theme::line()))
                        .child(body),
                )
                .into_any_element(),
        )
    }

    /// The dock's header: its tabs, then a new terminal, moving the one in front out, and hiding
    /// the dock.
    #[expect(
        clippy::too_many_lines,
        reason = "the header's tabs, its buttons and their handlers are one row"
    )]
    fn terminal_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let tabs = self
            .terminal
            .tabs()
            .iter()
            .enumerate()
            .map(|(ix, view)| {
                let view = view.read(cx);
                let title = view.title();
                let exited = view.is_exited();
                let active = ix == self.terminal.active();
                div()
                    .id(("terminal-tab", ix))
                    .debug_selector(move || format!("terminal-tab-{ix}"))
                    .h(theme::h_ctl_xs())
                    .px(theme::s_8())
                    .flex()
                    .items_center()
                    .gap(theme::s_4())
                    .rounded(theme::r_4())
                    .cursor_pointer()
                    .text_size(theme::fs_12())
                    .when(active, |d| d.bg(theme::wash_strong()))
                    .when(!active, |d| d.text_color(theme::text_muted()))
                    .when(exited, |d| d.text_color(theme::text_disabled()))
                    .child(
                        div()
                            .max_w(theme::scaled_px(180.))
                            .truncate()
                            .child(gpui::SharedString::from(title)),
                    )
                    .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                        this.terminal.select(ix);
                        if let Some(view) = this.terminal.active_view().cloned() {
                            view.update(cx, TerminalView::request_focus);
                        }
                        cx.notify();
                    }))
                    .child(
                        IconButton::new(
                            ("terminal-tab-close", ix),
                            Icon::Close,
                            t!("terminal.close_tab"),
                        )
                        .size(IconButtonSize::Small)
                        .quiet()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.close_terminal_tab(ix, cx);
                        })),
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        div()
            .id("terminal-header")
            .flex_none()
            .h(theme::h_bar())
            .w_full()
            .px(theme::s_8())
            .flex()
            .items_center()
            .gap(theme::s_4())
            .border_b_1()
            .border_color(theme::line())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme::s_4())
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .children(tabs)
                    .children((self.terminal.pending > 0).then(|| {
                        div()
                            .px(theme::s_8())
                            .text_size(theme::fs_12())
                            .text_color(theme::text_muted())
                            .child(t!("terminal.starting"))
                            .into_any_element()
                    })),
            )
            .child(
                IconButton::new("terminal-new", Icon::Plus, t!("terminal.new"))
                    .size(IconButtonSize::Compact)
                    .key_stop()
                    .on_click(cx.listener(|this, _: &gpui::ClickEvent, window, cx| {
                        this.new_terminal_tab(&super::NewTerminalTab, window, cx);
                    })),
            )
            .child(
                IconButton::new(
                    "terminal-detach",
                    Icon::External,
                    t!("terminal.move_to_window"),
                )
                .size(IconButtonSize::Compact)
                .key_stop()
                .disabled(self.terminal.is_empty())
                .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                    this.detach_terminal(cx);
                })),
            )
            .child(
                IconButton::new("terminal-hide", Icon::Close, t!("terminal.hide"))
                    .size(IconButtonSize::Compact)
                    .key_stop()
                    .on_click(cx.listener(|this, _: &gpui::ClickEvent, window, cx| {
                        this.toggle_terminal(&super::ToggleTerminal, window, cx);
                    })),
            )
            .into_any_element()
    }

    /// What the dock shows with no terminal in it: how to start one.
    fn terminal_empty_state(cx: &mut Context<Self>) -> AnyElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(theme::s_12())
            .child(
                svg()
                    .path(Icon::Terminal.path())
                    .size(theme::scaled_px(24.))
                    .text_color(theme::text_disabled()),
            )
            .child(
                div()
                    .text_size(theme::fs_13())
                    .text_color(theme::text_muted())
                    .child(t!("terminal.empty").into_owned()),
            )
            .child(
                crate::components::Button::new("terminal-start", t!("terminal.new").into_owned())
                    .in_row()
                    .key_stop()
                    .on_click(cx.listener(|this, _: &gpui::ClickEvent, window, cx| {
                        this.new_terminal_tab(&super::NewTerminalTab, window, cx);
                    })),
            )
            .into_any_element()
    }
}
