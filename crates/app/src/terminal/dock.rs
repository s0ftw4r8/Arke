//! The terminal dock: whether it is open, its tabs and the one in front, and the height it was
//! dragged to. Drawing it and starting shells is the window's (`workspace/terminal.rs`), which
//! owns the settings and the folder a new terminal starts in.

use gpui::Entity;

use super::view::TerminalView;

/// How tall the dock starts, at 100%; dragging the line above it changes it.
pub(crate) const DEFAULT_HEIGHT: f32 = 280.;
/// The least room a drag leaves it (a header, one line, the status row).
pub(crate) const MIN_HEIGHT: f32 = 96.;
/// The most it may take on its own (a drag may still go further).
pub(crate) const MAX_SHARE: f32 = 0.6;

/// The terminal's place in a window.
#[derive(Default)]
pub(crate) struct Dock {
    open: bool,
    tabs: Vec<Entity<TerminalView>>,
    active: usize,
    /// Shells being started right now.
    pub(crate) pending: usize,
}

impl Dock {
    pub(crate) const fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) fn open(&mut self) {
        self.open = true;
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
    }

    pub(crate) fn tabs(&self) -> &[Entity<TerminalView>] {
        &self.tabs
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    pub(crate) fn active(&self) -> usize {
        self.active
    }

    pub(crate) fn active_view(&self) -> Option<&Entity<TerminalView>> {
        self.tabs.get(self.active)
    }

    pub(crate) fn add(&mut self, view: Entity<TerminalView>) {
        self.tabs.push(view);
        self.active = self.tabs.len() - 1;
    }

    /// Puts `view` back in front of the tabs (a terminal moved back from its own window).
    pub(crate) fn adopt(&mut self, view: Entity<TerminalView>) {
        self.add(view);
    }

    pub(crate) fn select(&mut self, ix: usize) -> bool {
        if ix >= self.tabs.len() || ix == self.active {
            return false;
        }
        self.active = ix;
        true
    }

    pub(crate) fn close_tab(&mut self, ix: usize) -> bool {
        if ix >= self.tabs.len() {
            return false;
        }
        self.tabs.remove(ix);
        if ix < self.active {
            self.active -= 1;
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }
        if self.tabs.is_empty() {
            self.open = false;
        }
        true
    }

    /// Takes the terminal in front out of the dock, for a window of its own.
    pub(crate) fn take_active(&mut self) -> Option<Entity<TerminalView>> {
        if self.tabs.is_empty() {
            return None;
        }
        let ix = self.active.min(self.tabs.len() - 1);
        let view = self.tabs.remove(ix);
        if ix < self.active {
            self.active -= 1;
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }
        if self.tabs.is_empty() {
            self.open = false;
        }
        Some(view)
    }
}
