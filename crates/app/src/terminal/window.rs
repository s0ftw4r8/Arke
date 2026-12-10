//! A terminal in a window of its own: what "Move to a window" in the dock opens. It is the same
//! [`TerminalView`] (and so the same shell on the same screen) the dock showed, moved here; from
//! here it can go back to the dock of the window it came from.

use gpui::{
    App, AppContext as _, Bounds, Context, Render, TitlebarOptions, WeakEntity, Window,
    WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowHandle, WindowOptions, div,
    prelude::*, px, size, svg,
};
use rust_i18n::t;

use super::view::TerminalView;
use crate::assets::Icon;
use crate::theme;

const WIDTH: f32 = 920.;
const HEIGHT: f32 = 560.;

pub(crate) struct TerminalWindow {
    view: gpui::Entity<TerminalView>,
    /// The window whose dock this terminal came from, to go back there.
    dock: Option<WeakEntity<crate::workspace::Workspace>>,
    shown_title: String,
    focused_once: bool,
}

impl TerminalWindow {
    fn new(
        view: gpui::Entity<TerminalView>,
        dock: Option<WeakEntity<crate::workspace::Workspace>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let this = cx.entity().downgrade();
        view.update(cx, |view, _| {
            view.set_on_change(move |cx| {
                let _ = this.update(cx, |_, cx| cx.notify());
            });
        });
        Self {
            shown_title: view.read(cx).title(),
            view,
            dock,
            focused_once: false,
        }
    }

    fn title(&self, cx: &App) -> String {
        self.view.read(cx).title()
    }

    /// Moves the terminal back to the dock it came from, then closes this window.
    fn move_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dock) = self.dock.as_ref().and_then(WeakEntity::upgrade) else {
            return;
        };
        if self.view.read(cx).is_exited() {
            // An ended terminal has nothing to go back to: the window is its last place.
            return;
        }
        let view = self.view.clone();
        dock.update(cx, |workspace, cx| workspace.adopt_terminal(view, cx));
        window.remove_window();
    }

    fn title_bar(&self, window: &Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let title = self.title(cx);
        let can_move_back = self.dock.is_some() && !self.view.read(cx).is_exited();
        div()
            .flex_none()
            .h(theme::h_bar())
            .flex()
            .items_center()
            .child(
                div()
                    .id("terminal-titlebar")
                    .window_control_area(WindowControlArea::Drag)
                    .flex_1()
                    .h_full()
                    .pl(theme::s_16())
                    .flex()
                    .items_center()
                    .gap(theme::s_8())
                    .child(
                        svg()
                            .path(Icon::Terminal.path())
                            .size(theme::icon())
                            .flex_none()
                            .text_color(theme::text_muted()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::fs_13())
                            .text_color(theme::text_muted())
                            .child(title),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme::s_4())
                    .when(can_move_back, |d| {
                        d.child(
                            crate::components::IconButton::new(
                                "terminal-window-dock",
                                Icon::Split,
                                t!("terminal.move_to_dock"),
                            )
                            .size(crate::components::IconButtonSize::Compact)
                            .key_stop()
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.move_back(window, cx);
                                },
                            )),
                        )
                    })
                    .pr(theme::s_8())
                    .child(crate::explorer::caption_buttons(window)),
            )
            .into_any_element()
    }
}

impl Render for TerminalWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::a11y::sync(window);
        if !self.focused_once {
            self.focused_once = true;
            let view = self.view.clone();
            window.defer(cx, move |window, cx| {
                view.update(cx, |view, cx| view.focus_in(window, cx));
            });
        }
        let title = self.title(cx);
        if title != self.shown_title {
            window.set_window_title(&title);
            self.shown_title = title;
        }
        div()
            .id("terminal-window")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::frame())
            .text_color(theme::text())
            .child(self.title_bar(window, cx))
            .child(div().flex_1().min_h_0().child(self.view.clone()))
    }
}

/// Opens `view` in a window of its own, centered on the window in front. Returns `None` when the
/// window can't be opened (the terminal then stays where it was).
pub(crate) fn open(
    view: gpui::Entity<TerminalView>,
    dock: Option<WeakEntity<crate::workspace::Workspace>>,
    cx: &mut App,
) -> Option<WindowHandle<TerminalWindow>> {
    let display = cx.active_window().and_then(|handle| {
        handle
            .update(cx, |_, window, cx| {
                window.display(cx).map(|display| display.id())
            })
            .ok()
            .flatten()
    });
    let bounds = Bounds::centered(None, size(px(WIDTH), px(HEIGHT)), cx);
    let opened = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id: display,
            titlebar: Some(TitlebarOptions {
                title: Some(t!("terminal.title").into_owned().into()),
                appears_transparent: true,
                ..Default::default()
            }),
            focus: true,
            window_min_size: Some(size(theme::scaled_px(420.), theme::scaled_px(240.))),
            window_background: if theme::mica() {
                WindowBackgroundAppearance::MicaBackdrop
            } else {
                WindowBackgroundAppearance::Opaque
            },
            ..Default::default()
        },
        move |window, cx| {
            if let Some(hwnd) = crate::shell::window_ref(window) {
                crate::platform::sys::label_app_window(hwnd);
            }
            crate::app_icon::apply_to(window);
            cx.new(|cx| TerminalWindow::new(view, dock, window, cx))
        },
    );
    match opened {
        Ok(handle) => Some(handle),
        Err(err) => {
            log::error!("cannot open the terminal window: {err:#}");
            None
        }
    }
}
