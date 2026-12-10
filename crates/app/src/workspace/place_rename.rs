//! Renaming a mapped network drive, network place or saved remote location in place, in the
//! sidebar or on Home. The name is kept in Arke's settings (`place_names.rs`) and nothing in
//! Windows changes.

use std::path::{Path, PathBuf};

use gpui::{AppContext as _, Context, Entity, Focusable as _, Subscription, Window};
use rust_i18n::t;

use super::Workspace;
use crate::settings::SettingsStore;
use crate::text_input::{InputEvent, TextInput};

/// What the box in a place's row edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PlaceRenameKind {
    /// The place's name.
    Name,
    /// The folder of a saved remote location in the Network section.
    RemoteFolder,
}

/// The place being renamed and the box it is typed in.
pub(super) struct PlaceRename {
    pub(super) path: PathBuf,
    pub(super) kind: PlaceRenameKind,
    /// The name without a custom one; typing it (or nothing) brings it back.
    default: String,
    pub(super) input: Entity<TextInput>,
    _subscriptions: [Subscription; 2],
}

impl Workspace {
    /// Starts renaming `path` if it is a place that can be (mapped drive, network place, saved
    /// remote location); anything else is left alone.
    pub(super) fn start_place_rename(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let settings = &SettingsStore::global(cx).read(cx).settings;
        // The box is drawn in the sidebar or on Home, so one of them has to show.
        if settings.sidebar_collapsed && !self.home_open() {
            return;
        }
        let places = std::sync::Arc::clone(&self.active_view().read(cx).places);
        let Some(default) = super::sidebar::place_default_name(settings, &places, path) else {
            return;
        };
        let text = settings
            .place_name(path)
            .map_or_else(|| default.clone(), str::to_owned);
        let input = cx.new(|cx| {
            let mut input = TextInput::new("", cx);
            input.set_text(text, cx);
            input.select_all_text(cx);
            input
        });
        let focus = input.read(cx).focus_handle(cx);
        let subscriptions =
            [
                cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                    match event {
                        InputEvent::Confirm => this.commit_place_rename(window, cx),
                        InputEvent::Cancel => this.cancel_place_rename(window, cx),
                        InputEvent::Changed => {}
                    }
                }),
                // Clicking elsewhere keeps what was typed, like renaming a file.
                cx.on_blur(&focus, window, |this, window, cx| {
                    this.commit_place_rename(window, cx);
                }),
            ];
        self.sidebar.update(cx, |s, _| {
            s.place_rename = Some(PlaceRename {
                path: path.to_path_buf(),
                kind: PlaceRenameKind::Name,
                default,
                input,
                _subscriptions: subscriptions,
            });
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Starts editing the folder of the saved remote location `url` in place: type `Work/Europe`
    /// to nest it, or nothing to keep it at the top of the Network section.
    pub(super) fn start_remote_folder_edit(
        &mut self,
        url: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let settings = &SettingsStore::global(cx).read(cx).settings;
        if settings.sidebar_collapsed && !self.home_open() {
            return;
        }
        let Some(place) = settings.remote_places.iter().find(|p| p.url == url) else {
            return;
        };
        let text = place.folder.clone().unwrap_or_default();
        let input = cx.new(|cx| {
            let mut input = TextInput::new(t!("sidebar.folder_placeholder").into_owned(), cx);
            input.set_text(text, cx);
            input.select_all_text(cx);
            input
        });
        let focus = input.read(cx).focus_handle(cx);
        let subscriptions =
            [
                cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                    match event {
                        InputEvent::Confirm => this.commit_place_rename(window, cx),
                        InputEvent::Cancel => this.cancel_place_rename(window, cx),
                        InputEvent::Changed => {}
                    }
                }),
                cx.on_blur(&focus, window, |this, window, cx| {
                    this.commit_place_rename(window, cx);
                }),
            ];
        self.sidebar.update(cx, |s, _| {
            s.place_rename = Some(PlaceRename {
                path: url.to_path_buf(),
                kind: PlaceRenameKind::RemoteFolder,
                default: String::new(),
                input,
                _subscriptions: subscriptions,
            });
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    fn commit_place_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rename) = self.sidebar.update(cx, |s, _| s.place_rename.take()) else {
            return;
        };
        let typed = rename.input.read(cx).committed_text();
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| match rename.kind {
                    PlaceRenameKind::Name => {
                        st.rename_place(&rename.path, &typed, &rename.default);
                    }
                    PlaceRenameKind::RemoteFolder => st.set_remote_folder(&rename.path, &typed),
                },
                cx,
            );
        });
        self.focus_active(window, cx);
        cx.notify();
    }

    fn cancel_place_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .sidebar
            .update(cx, |s, _| s.place_rename.take().is_some())
        {
            self.focus_active(window, cx);
            cx.notify();
        }
    }
}
