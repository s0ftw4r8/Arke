//! The terminal at the bottom of a window: showing and hiding it, and its tabs.

use super::*;
use crate::terminal::{Session, TerminalView};
use std::sync::Arc;

#[gpui::test]
fn the_terminal_dock_shows_and_hides(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\o", vec![file("a.txt", 1)]);
    let (ws, cx) = setup_workspace_with(cx, fs, Arc::new(FakeShell::default()), r"C:\o");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\o"));

    // A terminal without a shell: its own window tests cover starting one.
    let session = Arc::new(Session::blank(40, 10));
    let terminal = cx.update(|_, cx| TerminalView::open(session, cx));
    ws.update(cx, |ws, cx| {
        ws.terminal.add(terminal);
        ws.terminal.open();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("terminal-dock").is_some(),
        "the dock is drawn"
    );
    assert!(cx.debug_bounds("terminal").is_some(), "the screen is drawn");

    cx.simulate_keystrokes("ctrl-`");
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("terminal-dock").is_none(),
        "Ctrl+` hides it"
    );

    // Showing it again brings the same tab back: hiding doesn't end the shell.
    cx.simulate_keystrokes("ctrl-`");
    cx.run_until_parked();
    assert!(cx.debug_bounds("terminal-dock").is_some());
    assert!(cx.debug_bounds("terminal").is_some());
}
