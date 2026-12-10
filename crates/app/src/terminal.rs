//! The terminal: a shell in a pseudoconsole, its screen and view, the dock it sits in at the
//! bottom of a window, and the window it can move to.
//!
//! `screen.rs` is the grid and the ANSI/VT sequences (no GPUI, no system); `session.rs` runs the
//! shell and feeds it; `view.rs` draws one terminal and takes its keys and mouse; `dock.rs` keeps
//! the tabs; `window.rs` is a terminal in a window of its own. The window's own glue (open, close,
//! detach, the saved height) is `workspace/terminal.rs`.

pub(crate) mod dock;
pub(crate) mod screen;
pub(crate) mod session;
pub(crate) mod view;
pub(crate) mod window;

pub(crate) use dock::Dock;
pub(crate) use session::Session;
pub(crate) use view::TerminalView;
