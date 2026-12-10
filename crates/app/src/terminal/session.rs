//! A terminal session: a shell in a pseudoconsole, its screen, and the thread that reads its
//! output into that screen. The view (`view.rs`) draws the screen and sends input; the dock
//! (`dock.rs`) keeps them in tabs and the window (`window.rs`) can hold one on its own.
//!
//! The shell starts on a background thread, so opening a terminal doesn't wait for PowerShell.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::screen::{Cell, CursorShape, Terminal};
use crate::platform::terminal::Pty;

/// How long a terminal waits for its shell to print something before saying it is starting.
const START_NOTICE: Duration = Duration::from_millis(400);

/// The lines a fresh screen has until the view measures the panel.
pub(crate) const DEFAULT_COLS: usize = 80;
pub(crate) const DEFAULT_ROWS: usize = 24;

/// Where a terminal starts: the folder its shell opens in.
pub(crate) struct Session {
    /// The shell, when this session has one (tests use none).
    pty: Option<Arc<Pty>>,
    screen: Arc<Mutex<Terminal>>,
    /// Told whenever the output changed the screen, so the view draws again.
    wake: flume::Sender<()>,
    /// Handed to the view once; a session belongs to one view.
    listener: Mutex<Option<flume::Receiver<()>>>,
    revision: Arc<AtomicU64>,
    exited: Arc<AtomicBool>,
    /// The shell's path and the folder it started in, for the tab and the window title.
    shell: String,
    folder: PathBuf,
    started: Instant,
}

impl Session {
    /// Starts a shell in `folder`, drawing into a `cols` x `rows` screen. Runs on a background
    /// thread at the caller's choice: starting a shell takes a moment.
    pub(crate) fn spawn(folder: &Path, cols: usize, rows: usize) -> std::io::Result<Self> {
        let (shell, args) = shell();
        let (pty, mut output) = Pty::spawn(&shell, &args, folder, cols as u16, rows as u16)?;
        let pty = Arc::new(pty);
        let screen = Arc::new(Mutex::new(Terminal::new(cols, rows)));
        let revision = Arc::new(AtomicU64::new(0));
        let exited = Arc::new(AtomicBool::new(false));
        let (wake, listener) = flume::unbounded();
        crate::platform::spawn_thread("terminal-read", {
            let pty = Arc::clone(&pty);
            let screen = Arc::clone(&screen);
            let revision = Arc::clone(&revision);
            let exited = Arc::clone(&exited);
            let wake = wake.clone();
            move || {
                let mut buffer = [0u8; 16 * 1024];
                loop {
                    match output.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(n) => {
                            let responses = {
                                let mut terminal = screen.lock();
                                terminal.feed(&buffer[..n]);
                                terminal.screen_mut().take_responses()
                            };
                            if !responses.is_empty() {
                                pty.write(&responses);
                            }
                            revision.fetch_add(1, Ordering::Relaxed);
                            let _sent = wake.send(());
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(err) => {
                            log::info!("terminal output ended: {err}");
                            break;
                        }
                    }
                }
                exited.store(true, Ordering::Relaxed);
                revision.fetch_add(1, Ordering::Relaxed);
                pty.close();
                let _sent = wake.send(());
            }
        });
        Ok(Self {
            pty: Some(pty),
            screen,
            wake,
            listener: Mutex::new(Some(listener)),
            revision,
            exited,
            shell: shell.file_name().map_or_else(
                || shell.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            ),
            folder: folder.to_path_buf(),
            started: Instant::now(),
        })
    }

    /// A session waiting for tests: no shell, a screen fed by hand.
    #[cfg(test)]
    pub(crate) fn blank(cols: usize, rows: usize) -> Self {
        let (wake, listener) = flume::unbounded();
        Self {
            pty: None,
            screen: Arc::new(Mutex::new(Terminal::new(cols, rows))),
            wake,
            listener: Mutex::new(Some(listener)),
            revision: Arc::new(AtomicU64::new(0)),
            exited: Arc::new(AtomicBool::new(false)),
            shell: "test".into(),
            folder: PathBuf::from(r"C:\"),
            started: Instant::now(),
        }
    }

    /// The stream that says the screen changed; a session hands it out once.
    pub(crate) fn take_wake(&self) -> Option<flume::Receiver<()>> {
        self.listener.lock().take()
    }

    /// Sends `bytes` to the shell.
    pub(crate) fn write(&self, bytes: &[u8]) {
        let Some(pty) = &self.pty else {
            return;
        };
        if self.exited.load(Ordering::Relaxed) {
            return;
        }
        pty.write(bytes);
    }

    /// The screen's size changed: the shell is told, and the screen reshaped.
    pub(crate) fn resize(&self, cols: usize, rows: usize) {
        self.screen.lock().resize(cols, rows);
        if let Some(pty) = &self.pty {
            pty.resize(cols as u16, rows as u16);
        }
        self.revision.fetch_add(1, Ordering::Relaxed);
        let _sent = self.wake.send(());
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    pub(crate) fn exited(&self) -> bool {
        self.exited.load(Ordering::Relaxed)
    }

    /// Still waiting for the shell's first output, after a moment.
    pub(crate) fn starting(&self) -> bool {
        self.revision() == 0 && self.started.elapsed() < START_NOTICE
    }

    pub(crate) fn scrollback_len(&self) -> usize {
        self.screen.lock().screen().scrollback_len()
    }

    /// Whether a paste is bracketed (`CSI ? 2004 h`).
    pub(crate) fn bracketed_paste(&self) -> bool {
        self.screen.lock().screen().bracketed_paste()
    }

    /// Whether the shell reads the arrows as an application's keys rather than a line editor's.
    pub(crate) fn app_cursor_keys(&self) -> bool {
        self.screen.lock().screen().app_cursor_keys()
    }

    pub(crate) fn title(&self) -> String {
        let title = self.screen.lock().screen().title().trim().to_owned();
        if title.is_empty() {
            self.folder.file_name().map_or_else(
                || self.shell.clone(),
                |n| format!("{} — {}", self.shell, n.to_string_lossy()),
            )
        } else {
            title
        }
    }

    /// What the view draws now: the rows on screen at `scroll` lines off the bottom, the cursor,
    /// and what the shell said about itself.
    pub(crate) fn snapshot(&self, scroll: usize, rows: usize) -> Snapshot {
        let terminal = self.screen.lock();
        let screen = terminal.screen();
        let back = screen.scrollback_len();
        let screen_rows = screen.rows();
        let cols = screen.cols();
        let total = back + screen_rows;
        let rows = rows.max(1);
        let top = total.saturating_sub(rows + scroll);
        let mut lines = Vec::with_capacity(rows);
        for offset in 0..rows {
            let ix = top + offset;
            let line = if ix < back {
                screen.scrollback_line(ix).map(<[Cell]>::to_vec)
            } else {
                (ix - back < screen_rows).then(|| screen.line(ix - back).to_vec())
            };
            lines.push(line.unwrap_or_else(|| vec![Cell::default(); cols]));
        }
        let (crow, ccol) = screen.cursor();
        let absolute_cursor = back + crow;
        let cursor = (absolute_cursor >= top && absolute_cursor < top + rows)
            .then(|| (absolute_cursor - top, ccol));
        let cursor_visible = screen.cursor_visible();
        let cursor_shape = screen.cursor_shape();
        let cursor_blinks = screen.cursor_blinks();
        drop(terminal);
        Snapshot {
            lines,
            top,
            cursor,
            cursor_visible,
            cursor_shape,
            cursor_blinks,
        }
    }

    /// The text between two points of the screen (line indexes from the oldest scrollback line,
    /// columns from the left), with trailing spaces left out.
    pub(crate) fn text_between(&self, start: (usize, usize), end: (usize, usize)) -> String {
        let (start, end) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        let terminal = self.screen.lock();
        let screen = terminal.screen();
        let back = screen.scrollback_len();
        let cols = screen.cols();
        let mut text = String::new();
        for line_ix in start.0..=end.0 {
            let from = if line_ix == start.0 { start.1 } else { 0 };
            let to = if line_ix == end.0 { end.1 } else { cols };
            let part = if line_ix < back {
                screen.back_text(line_ix, from, to)
            } else if line_ix - back < screen.rows() {
                screen.row_text(line_ix - back, from, to)
            } else {
                String::new()
            };
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&part);
        }
        drop(terminal);
        text
    }

    /// Ends the shell.
    pub(crate) fn close(&self) {
        if let Some(pty) = &self.pty {
            pty.close();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}

/// What the view draws in one frame.
pub(crate) struct Snapshot {
    pub lines: Vec<Vec<Cell>>,
    /// The first line's index (scrollback lines come first).
    pub top: usize,
    /// The cursor's row in `lines` and its column, when it is on screen.
    pub cursor: Option<(usize, usize)>,
    pub cursor_visible: bool,
    pub cursor_shape: CursorShape,
    pub cursor_blinks: bool,
}

/// The shell to run: PowerShell 7 where it is installed, Windows PowerShell, else `cmd.exe`.
fn shell() -> (PathBuf, Vec<OsString>) {
    let exists = |path: &Path| path.is_file();
    if let Some(program_files) = std::env::var_os("ProgramFiles") {
        let pwsh = Path::new(&program_files).join(r"PowerShell\7\pwsh.exe");
        if exists(&pwsh) {
            return (pwsh, vec![OsString::from("-NoLogo")]);
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let pwsh = Path::new(&local).join(r"Microsoft\WindowsApps\pwsh.exe");
        if exists(&pwsh) {
            return (pwsh, vec![OsString::from("-NoLogo")]);
        }
    }
    let system_root =
        std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    let powershell = system_root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    if exists(&powershell) {
        return (powershell, vec![OsString::from("-NoLogo")]);
    }
    let cmd = std::env::var_os("COMSPEC")
        .map_or_else(|| system_root.join(r"System32\cmd.exe"), PathBuf::from);
    (cmd, Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_keeps_what_its_screen_shows() {
        let session = Session::blank(20, 5);
        {
            let mut terminal = session.screen.lock();
            terminal.feed(b"hello\r\nworld");
        }
        let snapshot = session.snapshot(0, 5);
        assert_eq!(snapshot.lines[0][0].ch, 'h');
        assert_eq!(snapshot.cursor, Some((1, 5)));
    }

    #[test]
    fn text_between_normalizes_the_order_of_the_two_ends() {
        let session = Session::blank(20, 3);
        {
            let mut terminal = session.screen.lock();
            terminal.feed(b"one\r\ntwo\r\nthree");
        }
        let text = session.text_between((2, 5), (0, 0));
        assert_eq!(text, "one\ntwo\nthree");
    }

    #[test]
    fn the_title_falls_back_to_the_shell_and_folder() {
        let session = Session::blank(20, 3);
        assert!(session.title().contains("test"));
        {
            let mut terminal = session.screen.lock();
            terminal.feed(b"\x1b]2;my shell\x07");
        }
        assert_eq!(session.title(), "my shell");
    }
}
