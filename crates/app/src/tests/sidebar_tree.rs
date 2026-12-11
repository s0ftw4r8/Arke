//! GPUI tests for the folder tree in the sidebar (`workspace/sidebar.rs`): double-clicking a row
//! expands it, as in File Explorer's navigation pane; the tree follows the current folder (#241);
//! This PC collapses to its heading.

use std::sync::Arc;

use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};

use super::*;
use crate::settings::SettingsStore;
use crate::shell::{Place, PlaceKind};

/// The file system the tree is drawn from: `C:\` with `music` and `work\reports\2026`.
fn fs() -> Arc<FakeFs> {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\", vec![dir("music"), dir("work")]);
    fs.insert_dir(r"C:\work", vec![dir("reports"), file("a.txt", 1)]);
    fs.insert_dir(r"C:\work\reports", vec![dir("2026")]);
    fs.insert_dir(r"C:\work\reports\2026", vec![file("q4.pdf", 1)]);
    fs.insert_dir(r"C:\music", Vec::new());
    fs
}

/// A window on `start`, with the drive `C:` under This PC and the tree following the folder
/// (off by default since #416, these tests are about it).
fn window_at<'a>(
    cx: &'a mut TestAppContext,
    fs: Arc<FakeFs>,
    start: &str,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    window_following(cx, fs, start, true)
}

/// A window on `start`, with the drive `C:` under This PC, with the tree following the folder or
/// not from the first frame.
fn window_following<'a>(
    cx: &'a mut TestAppContext,
    fs: Arc<FakeFs>,
    start: &str,
    follow: bool,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.sidebar_follow = follow, cx));
    });
    let shell = Arc::new(FakeShell::default());
    shell.extra_places.lock().push(Place {
        label: "Local Disk (C:)".into(),
        path: PathBuf::from(r"C:\"),
        kind: PlaceKind::Drive {
            remote: false,
            space: None,
        },
    });
    let (ws, cx) = setup_workspace_with(cx, fs, shell, start);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", |v| {
        loaded(start)(v) && v.places.len() > 1
    });
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(900.)));
    refresh(cx);
    (ws, cx)
}

/// A window on `C:\work`.
fn window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    window_at(cx, fs(), r"C:\work")
}

fn refresh(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
}

/// Draws frames until `done`: the tree follows the folder after a frame and lists folders in the
/// background.
fn settle(
    cx: &mut VisualTestContext,
    what: &str,
    mut done: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(cx) {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        refresh(cx);
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Where the sidebar draws the row with this label.
fn row(cx: &mut VisualTestContext, label: &str) -> gpui::Point<gpui::Pixels> {
    refresh(cx);
    let id: &'static str = Box::leak(format!("sidebar {label}").into_boxed_str());
    cx.debug_bounds(id)
        .unwrap_or_else(|| panic!("no sidebar row {label}"))
        .center()
}

/// The sidebar draws a row with this label.
fn shows(cx: &mut VisualTestContext, label: &str) -> bool {
    let id: &'static str = Box::leak(format!("sidebar {label}").into_boxed_str());
    cx.debug_bounds(id).is_some()
}

/// The rows the sidebar marks as the current folder ("selected" for a screen reader).
fn marked(cx: &mut VisualTestContext) -> Vec<String> {
    screen::connect(cx);
    screen::Screen::read(cx)
        .with_role("TreeItem")
        .filter(|n| n.selected() == Some(true))
        .map(|n| n.label().to_owned())
        .collect()
}

/// A click on the chevron drawn as `selector` (`chev-<depth>-<path>`, `fchev-` under the
/// favorites list), once the row is drawn.
fn click_chevron(cx: &mut VisualTestContext, selector: &str) {
    let selector: &'static str = selector.to_owned().leak();
    settle(cx, selector, |cx| cx.debug_bounds(selector).is_some());
    click_drawn(cx, selector);
}

fn expanded(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: &str) -> bool {
    ws.update(cx, |ws, cx| {
        ws.sidebar().read(cx).tree().is_open(Path::new(path), false)
    })
}

/// Opens `path` in the active pane, as going there in any way does.
fn open(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: &str) {
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    view.update(cx, |v, cx| {
        v.navigate(PathBuf::from(path), NavKind::New, cx);
    });
    wait_until(cx, &view, path, loaded(path));
}

fn click(cx: &mut VisualTestContext, at: gpui::Point<gpui::Pixels>, click_count: usize) {
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: Modifiers::none(),
        click_count,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: Modifiers::none(),
        click_count,
    });
    cx.run_until_parked();
}

fn double_click(cx: &mut VisualTestContext, at: gpui::Point<gpui::Pixels>) {
    click(cx, at, 1);
    click(cx, at, 2);
}

fn this_pc_collapsed(cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| {
        SettingsStore::global(cx)
            .read(cx)
            .settings
            .is_collapsed(crate::settings::SidebarSection::ThisPc)
    })
}

/// #242: a double-click on a tree row expands it (and a second one collapses it); the first click
/// still opens the folder, and a single click doesn't expand anything.
#[gpui::test]
fn double_clicking_a_tree_row_expands_it(cx: &mut TestAppContext) {
    // On the drive itself, so following the folder (#241) has nothing to open.
    let (ws, cx) = window_at(cx, fs(), r"C:\music");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    let drive = PathBuf::from(r"C:\");

    // Following `C:\music` opened the drive; the drive itself needs nothing open.
    let at = row(cx, "Local Disk (C:)");
    click(cx, at, 1);
    wait_until(cx, &view, "the drive opens", loaded(r"C:\"));
    settle(cx, "the drive closes again", |cx| {
        !expanded(&ws, cx, r"C:\")
    });
    refresh(cx);
    assert!(
        !expanded(&ws, cx, r"C:\"),
        "a single click only opens the drive"
    );

    let at = row(cx, "Local Disk (C:)");
    double_click(cx, at);
    refresh(cx);
    assert!(expanded(&ws, cx, r"C:\"), "a double-click expands it");
    let deadline = Instant::now() + Duration::from_secs(20);
    while ws
        .update(cx, |ws, cx| {
            ws.sidebar()
                .read(cx)
                .tree()
                .children(&drive)
                .cloned()
                .flatten()
        })
        .is_none()
    {
        assert!(Instant::now() < deadline, "subfolders not listed");
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    // Its subfolders are rows now.
    let _ = row(cx, "work");

    let at = row(cx, "Local Disk (C:)");
    double_click(cx, at);
    refresh(cx);
    assert!(
        !expanded(&ws, cx, r"C:\"),
        "another double-click collapses it"
    );
}

/// #241: the tree opens down to the folder the active pane shows and marks it; what it opened
/// closes again once the folder is elsewhere, while folders the user opened stay open.
#[gpui::test]
fn the_tree_follows_the_current_folder(cx: &mut TestAppContext) {
    // `music` has a subfolder, so its row has a chevron to open it with.
    let fs = fs();
    fs.insert_dir(r"C:\music\jazz", Vec::new());
    let (ws, cx) = window_at(cx, fs, r"C:\work");
    settle(cx, "the drive opens to work", |cx| {
        expanded(&ws, cx, r"C:\") && shows(cx, "work")
    });
    assert!(
        !expanded(&ws, cx, r"C:\work"),
        "the current folder itself stays closed"
    );
    assert_eq!(marked(cx), ["work"], "and is the one marked");

    open(&ws, cx, r"C:\work\reports\2026");
    settle(cx, "the tree opens down to 2026", |cx| {
        expanded(&ws, cx, r"C:\work") && expanded(&ws, cx, r"C:\work\reports") && shows(cx, "2026")
    });

    // A folder the user opens is theirs.
    click_chevron(cx, r"chev-1-C:\music");
    assert!(expanded(&ws, cx, r"C:\music"));

    // Back on a folder right under the drive: what the tree opened for 2026 closes.
    open(&ws, cx, r"C:\music");
    settle(cx, "the folders opened for 2026 close", |cx| {
        !expanded(&ws, cx, r"C:\work")
    });
    assert!(!expanded(&ws, cx, r"C:\work\reports"));
    assert!(expanded(&ws, cx, r"C:\"), "music is under the drive");
    assert!(
        expanded(&ws, cx, r"C:\music"),
        "the user's folder stays open"
    );
    refresh(cx);
    assert!(!shows(cx, "2026"));
}

/// A branch the tree opened by itself and the user then closed stays closed while the folder
/// doesn't change, and is the user's from then on.
#[gpui::test]
fn closing_a_followed_branch_is_left_alone(cx: &mut TestAppContext) {
    let (ws, cx) = window(cx);
    settle(cx, "the drive opens", |cx| expanded(&ws, cx, r"C:\"));
    click_chevron(cx, r"chev-0-C:\");
    for _ in 0..5 {
        refresh(cx);
    }
    assert!(
        !expanded(&ws, cx, r"C:\"),
        "not opened again behind the user"
    );
}

/// The This PC heading collapses the section (remembered); while it is collapsed the tree doesn't
/// follow, and expanded again it catches up.
#[gpui::test]
fn this_pc_collapses_and_stops_following(cx: &mut TestAppContext) {
    let (ws, cx) = window(cx);
    settle(cx, "the drive opens", |cx| expanded(&ws, cx, r"C:\"));
    assert!(shows(cx, "Local Disk (C:)"));

    let header = cx
        .debug_bounds("this-pc-header")
        .expect("This PC has a heading")
        .center();
    click(cx, header, 1);
    refresh(cx);
    assert!(this_pc_collapsed(cx), "kept in the settings");
    assert!(!shows(cx, "Local Disk (C:)"), "the drives are hidden");

    open(&ws, cx, r"C:\work\reports");
    for _ in 0..5 {
        refresh(cx);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        !expanded(&ws, cx, r"C:\work"),
        "nothing is opened while This PC is collapsed"
    );

    let header = cx.debug_bounds("this-pc-header").unwrap().center();
    click(cx, header, 1);
    assert!(!this_pc_collapsed(cx));
    settle(cx, "the tree catches up with reports", |cx| {
        expanded(&ws, cx, r"C:\work") && shows(cx, "reports")
    });
    assert!(shows(cx, "Local Disk (C:)"));
}

/// The row of a folder deep in a long list is scrolled into view when the tree opens to it.
#[gpui::test]
fn the_current_folder_is_scrolled_into_view(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\", vec![dir("work")]);
    let mut many: Vec<Entry> = (1..=40).map(|i| dir(&format!("d{i:02}"))).collect();
    many.push(dir("zeta"));
    fs.insert_dir(r"C:\work", many);
    fs.insert_dir(r"C:\work\zeta", vec![dir("deep")]);
    fs.insert_dir(r"C:\work\zeta\deep", Vec::new());
    let (ws, cx) = window_at(cx, fs, r"C:\");
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(480.)));
    refresh(cx);

    open(&ws, cx, r"C:\work\zeta\deep");
    settle(cx, "the row of deep is in view", |cx| {
        let (Some(frame), Some(row)) = (
            cx.debug_bounds("sidebar-places-frame"),
            cx.debug_bounds("sidebar deep"),
        ) else {
            return false;
        };
        row.top() >= frame.top() - gpui::px(1.) && row.bottom() <= frame.bottom() + gpui::px(1.)
    });
    assert!(
        ws.update(cx, |ws, cx| ws.sidebar().read(cx).places_overflow()) > gpui::px(0.),
        "the places had to scroll"
    );
}

/// A long `C:\work` with `zeta\deep` at its end, the window short: following `deep` has to scroll.
fn deep_window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\", vec![dir("work")]);
    let mut many: Vec<Entry> = (1..=40).map(|i| dir(&format!("d{i:02}"))).collect();
    many.push(dir("zeta"));
    fs.insert_dir(r"C:\work", many);
    fs.insert_dir(r"C:\work\zeta", vec![dir("deep")]);
    fs.insert_dir(r"C:\work\zeta\deep", Vec::new());
    let (ws, cx) = window_at(cx, fs, r"C:\");
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(480.)));
    refresh(cx);
    (ws, cx)
}

fn change(cx: &mut VisualTestContext, f: impl FnOnce(&mut crate::settings::Settings) + 'static) {
    cx.update(|_, cx| SettingsStore::global(cx).update(cx, |s, cx| s.update(f, cx)));
    cx.run_until_parked();
}

/// #424 (it was #307: stay on the favorite): working in a folder inside a favorite, the tree
/// opens under This PC and the sidebar scrolls to the folder's row there, as File Explorer does.
#[gpui::test]
fn inside_a_favorite_the_sidebar_scrolls_to_the_folder(cx: &mut TestAppContext) {
    let (ws, cx) = deep_window(cx);
    change(cx, |st| {
        st.favorites = Some(vec![PathBuf::from(r"C:\work")]);
    });
    open(&ws, cx, r"C:\work\zeta\deep");
    settle(cx, "the tree opens to deep", |cx| {
        expanded(&ws, cx, r"C:\work\zeta")
    });
    for _ in 0..5 {
        refresh(cx);
    }
    assert!(
        ws.update(cx, |ws, cx| ws.sidebar().read(cx).places_overflow()) > gpui::px(0.),
        "the places overflow"
    );
    assert!(
        ws.update(cx, |ws, cx| ws.sidebar().read(cx).places_offset()) < gpui::px(0.),
        "the sidebar scrolled"
    );
    settle(cx, "deep is in view", |cx| {
        let frame = cx.debug_bounds("sidebar-places-frame");
        let deep = cx.debug_bounds("sidebar deep");
        matches!(
            (frame, deep),
            (Some(f), Some(d)) if d.top() >= f.top() && d.bottom() <= f.bottom()
        )
    });
}

/// #299: following the folder turned off, the tree opens only where the user opens it.
#[gpui::test]
fn following_the_folder_can_be_turned_off(cx: &mut TestAppContext) {
    let (ws, cx) = window(cx);
    settle(cx, "the drive opens to work", |cx| {
        expanded(&ws, cx, r"C:\")
    });
    change(cx, |st| st.sidebar_follow = false);
    open(&ws, cx, r"C:\work\reports\2026");
    for _ in 0..5 {
        refresh(cx);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!expanded(&ws, cx, r"C:\work"), "nothing more is opened");
    assert!(expanded(&ws, cx, r"C:\"), "what was open stays open");
}

/// The favorite tiles are drawn whole under Home while the tree opens to the current folder on
/// start: following the folder doesn't scroll them away or leave them cut.
#[gpui::test]
fn the_tiles_stay_in_view_while_the_tree_follows(cx: &mut TestAppContext) {
    let (_ws, cx) = window_at(cx, fs(), r"C:\work\reports\2026");
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    st.favorites =
                        Some(vec![PathBuf::from(r"C:\music"), PathBuf::from(r"C:\work")]);
                },
                cx,
            );
        });
    });
    settle(cx, "the tree opened to 2026", |cx| shows(cx, "2026"));
    refresh(cx);
    let frame = cx
        .debug_bounds("sidebar-places-frame")
        .expect("the places are drawn");
    let tiles = cx.debug_bounds("pin-tiles").expect("the tiles are drawn");
    assert!(tiles.size.height > gpui::px(40.), "{tiles:?}");
    for slot in ["tile-slot-0", "tile-slot-1"] {
        let tile = cx.debug_bounds(slot).expect("a tile");
        assert!(
            tile.top() >= frame.top() - gpui::px(1.)
                && tile.bottom() <= frame.bottom() + gpui::px(1.),
            "{slot} {tile:?} in {frame:?}"
        );
    }
}

fn right_click(cx: &mut VisualTestContext, at: gpui::Point<gpui::Pixels>) {
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
}

/// Opens the menu of the sidebar's empty space, as a right click below the tabs does.
fn open_space_menu(cx: &mut VisualTestContext) {
    refresh(cx);
    let at = cx
        .debug_bounds("tab-list-end")
        .expect("the end of the tab list is drawn")
        .center();
    right_click(cx, at);
}

/// The open menu's row for "Expand to open folder": its place and whether it is checked.
fn follow_row(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> (usize, bool) {
    let label = t!("sidebar.follow_folder").into_owned();
    let labels = ws
        .update(cx, |ws, _| ws.menu_labels())
        .expect("a menu is open");
    let ix = labels
        .iter()
        .position(|l| *l == label)
        .unwrap_or_else(|| panic!("no {label:?} in {labels:?}"));
    let checks = ws
        .update(cx, |ws, _| ws.menu_checks())
        .expect("a menu is open");
    (ix, checks[ix])
}

fn follow_setting(cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| SettingsStore::global(cx).read(cx).settings.sidebar_follow)
}

/// #416: a new install doesn't open the tree to the current folder; the menu of the sidebar's
/// empty space has the item, unchecked, and choosing it turns following on, opens the tree to
/// the folder and saves the setting.
#[gpui::test]
fn the_tree_does_not_follow_until_the_menu_turns_it_on(cx: &mut TestAppContext) {
    let (ws, cx) = window_following(cx, fs(), r"C:\work\reports\2026", false);
    for _ in 0..5 {
        refresh(cx);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!expanded(&ws, cx, r"C:\work"), "nothing opened by itself");
    assert!(!follow_setting(cx));

    open_space_menu(cx);
    let (ix, checked) = follow_row(&ws, cx);
    assert!(!checked, "off, so no check");
    side_menus::pick_row(cx, ix);
    settle(cx, "the tree opens to 2026", |cx| {
        expanded(&ws, cx, r"C:\work\reports")
    });
    assert!(follow_setting(cx));
    assert!(expanded(&ws, cx, r"C:\"), "the drive is open too");
    // What is written is what is read back.
    let saved = cx.update(|_, cx| SettingsStore::global(cx).read(cx).settings.clone());
    let bytes = serde_json::to_vec(&saved).expect("settings serialize");
    let back: crate::settings::Settings = serde_json::from_slice(&bytes).expect("settings read");
    assert!(back.sidebar_follow);

    open_space_menu(cx);
    assert!(follow_row(&ws, cx).1, "on, so checked");
}

/// #416: turned off from the menu, the tree stays as it is: nothing closes.
#[gpui::test]
fn turning_following_off_from_the_menu_leaves_the_tree(cx: &mut TestAppContext) {
    let (ws, cx) = window_at(cx, fs(), r"C:\work\reports\2026");
    settle(cx, "the tree opens to 2026", |cx| {
        expanded(&ws, cx, r"C:\work\reports")
    });
    open_space_menu(cx);
    let (ix, checked) = follow_row(&ws, cx);
    assert!(checked, "on, so checked");
    side_menus::pick_row(cx, ix);
    refresh(cx);
    assert!(!follow_setting(cx));
    assert!(expanded(&ws, cx, r"C:\work") && expanded(&ws, cx, r"C:\work\reports"));
    assert!(expanded(&ws, cx, r"C:\"));

    open_space_menu(cx);
    assert!(!follow_row(&ws, cx).1, "off, so no check");
}

fn favorite_expanded(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: &str) -> bool {
    ws.update(cx, |ws, cx| {
        ws.sidebar().read(cx).tree().is_open(Path::new(path), true)
    })
}

/// #424: following the folder opens the tree under This PC only. A favorite that holds the
/// current folder stays closed, as the user left it.
#[gpui::test]
fn following_a_folder_in_a_favorite_leaves_the_favorite_closed(cx: &mut TestAppContext) {
    let (ws, cx) = window_at(cx, fs(), r"C:\work");
    change(cx, |st| st.pinned = vec![PathBuf::from(r"C:\work")]);
    open(&ws, cx, r"C:\work\reports\2026");
    settle(cx, "the tree opens to 2026", |cx| {
        expanded(&ws, cx, r"C:\work\reports")
    });
    assert!(expanded(&ws, cx, r"C:\work"), "This PC's row opened");
    assert!(
        !favorite_expanded(&ws, cx, r"C:\work"),
        "the favorite's row stays closed"
    );
    assert!(!favorite_expanded(&ws, cx, r"C:\work\reports"));
}

/// #424: the current folder is a favorite: its own row is the selected one and nothing opens
/// for it, neither under the favorite nor under This PC.
#[gpui::test]
fn a_favorite_that_is_the_current_folder_is_selected_as_it_is(cx: &mut TestAppContext) {
    // Following is off while the window goes to the favorite, so the tree is still closed.
    let (ws, cx) = window_following(cx, fs(), r"C:\music", false);
    change(cx, |st| st.pinned = vec![PathBuf::from(r"C:\work\reports")]);
    open(&ws, cx, r"C:\work\reports");
    refresh(cx);
    change(cx, |st| st.sidebar_follow = true);
    for _ in 0..5 {
        refresh(cx);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!expanded(&ws, cx, r"C:\"), "nothing opened under This PC");
    assert!(!expanded(&ws, cx, r"C:\work"));
    assert!(!favorite_expanded(&ws, cx, r"C:\work\reports"));
    assert!(
        ws.update(cx, |ws, cx| ws.sidebar().read(cx).favorite_selected()),
        "the favorite's row is the selected one"
    );
}

/// #424: the favorite that was the current folder is unpinned: the tree opens to the folder, as
/// it does for any folder.
#[gpui::test]
fn unpinning_the_current_folder_follows_it(cx: &mut TestAppContext) {
    let (ws, cx) = window_following(cx, fs(), r"C:\music", false);
    change(cx, |st| st.pinned = vec![PathBuf::from(r"C:\work\reports")]);
    open(&ws, cx, r"C:\work\reports");
    refresh(cx);
    change(cx, |st| st.sidebar_follow = true);
    for _ in 0..5 {
        refresh(cx);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!expanded(&ws, cx, r"C:\work"), "a favorite: nothing opens");
    // Frames at a favorite schedule nothing: there is nothing to follow.
    let scheduled = ws.update(cx, |ws, cx| ws.sidebar().read(cx).follows_scheduled());
    for _ in 0..5 {
        refresh(cx);
    }
    assert_eq!(
        ws.update(cx, |ws, cx| ws.sidebar().read(cx).follows_scheduled()),
        scheduled
    );

    change(cx, |st| st.pinned = Vec::new());
    settle(cx, "the tree opens to reports", |cx| {
        expanded(&ws, cx, r"C:\work")
    });
    assert!(expanded(&ws, cx, r"C:\"));
}

/// #424: a favorite's row and the row of the same folder under This PC open and close on their
/// own, whichever is clicked.
#[gpui::test]
fn a_favorite_and_its_twin_under_this_pc_open_on_their_own(cx: &mut TestAppContext) {
    let (ws, cx) = window_following(cx, fs(), r"C:\music", false);
    change(cx, |st| st.pinned = vec![PathBuf::from(r"C:\work")]);
    refresh(cx);
    // The drive open, so This PC draws a row for `work` too.
    if !expanded(&ws, cx, r"C:\") {
        click_chevron(cx, r"chev-0-C:\");
    }
    click_chevron(cx, r"fchev-0-C:\work");
    assert!(favorite_expanded(&ws, cx, r"C:\work"));
    assert!(!expanded(&ws, cx, r"C:\work"), "This PC's row stays closed");

    click_chevron(cx, r"chev-1-C:\work");
    assert!(favorite_expanded(&ws, cx, r"C:\work") && expanded(&ws, cx, r"C:\work"));

    click_chevron(cx, r"fchev-0-C:\work");
    assert!(!favorite_expanded(&ws, cx, r"C:\work"));
    assert!(
        expanded(&ws, cx, r"C:\work"),
        "closing one leaves the other"
    );
}

/// #673: a drive's usage bar stays inside its row at every density. A compact row was shorter
/// than the line, the gap and the bar, so the bar hung below the row and the last drive's was cut
/// off where the places end.
#[gpui::test]
fn a_drives_usage_bar_stays_inside_its_row(cx: &mut TestAppContext) {
    use crate::settings::Density;
    let shell = Arc::new(FakeShell::default());
    shell.extra_places.lock().push(Place {
        label: "Local Disk (C:)".into(),
        path: PathBuf::from(r"C:\"),
        kind: PlaceKind::Drive {
            remote: false,
            space: Some((40, 100)),
        },
    });
    let (ws, cx) = setup_workspace_with(cx, fs(), shell, r"C:\work");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", |v| {
        loaded(r"C:\work")(v) && v.places.len() > 1
    });
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(900.)));
    for density in [Density::Compact, Density::Standard, Density::Comfortable] {
        cx.update(|_, cx| {
            SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.density = density, cx));
        });
        refresh(cx);
        let row = cx
            .debug_bounds("sidebar Local Disk (C:)")
            .expect("the drive's row is drawn");
        let bar = cx
            .debug_bounds("drive usage bar")
            .expect("the drive's usage bar is drawn");
        assert!(
            bar.top() > row.top() && bar.bottom() <= row.bottom(),
            "{density:?}: the bar {bar:?} is inside its row {row:?}"
        );
    }
}

/// Opens `work` and, under it, `reports` in the tree (`reports` has `2026` in it).
fn open_work_and_reports(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    settle(cx, "the drive opens to work", |cx| {
        expanded(ws, cx, r"C:\") && shows(cx, "work")
    });
    click_chevron(cx, r"chev-1-C:\work");
    settle(cx, "work lists reports", |cx| shows(cx, "reports"));
    click_chevron(cx, r"chev-2-C:\work\reports");
    settle(cx, "reports lists 2026", |cx| shows(cx, "2026"));
}

/// The subfolders the tree has listed for `dir`.
fn listed(ws: &Entity<Workspace>, cx: &mut VisualTestContext, dir: &str) -> Option<Vec<PathBuf>> {
    ws.update(cx, |ws, cx| {
        ws.sidebar()
            .read(cx)
            .tree()
            .children(Path::new(dir))
            .cloned()
            .flatten()
            .map(|list| list.to_vec())
    })
}

/// #914: a folder deleted with Arke, with things in it, leaves the tree at once, with what the
/// tree had open under it.
#[gpui::test]
fn a_folder_deleted_in_arke_leaves_the_tree(cx: &mut TestAppContext) {
    let (ws, cx) = window(cx);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    open_work_and_reports(&ws, cx);
    assert!(expanded(&ws, cx, r"C:\work\reports"));

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.delete_dropped(vec![PathBuf::from(r"C:\work\reports")], true, window, cx);
        });
    });
    settle(cx, "reports leaves the tree", |cx| !shows(cx, "reports"));
    assert!(!shows(cx, "2026"), "nor does what was under it");
    assert!(!expanded(&ws, cx, r"C:\work\reports"));
    assert_eq!(listed(&ws, cx, r"C:\work\reports"), None);
    assert_eq!(listed(&ws, cx, r"C:\work"), Some(Vec::new()));
    assert!(expanded(&ws, cx, r"C:\work"), "its parent stays open");
}

/// #914: a folder another program deletes or makes leaves or joins the tree as the watcher
/// reports it, the new one in its place in the order.
#[gpui::test]
fn folders_made_and_deleted_outside_arke_follow_in_the_tree(cx: &mut TestAppContext) {
    let fs = fs();
    let (ws, cx) = window_at(cx, Arc::clone(&fs), r"C:\work");
    open_work_and_reports(&ws, cx);

    fs.add_entry(Path::new(r"C:\work"), dir("alpha"));
    fs.emit_changed(Path::new(r"C:\work"), &["alpha"]);
    settle(cx, "alpha joins the tree", |cx| shows(cx, "alpha"));
    assert_eq!(
        listed(&ws, cx, r"C:\work"),
        Some(vec![
            PathBuf::from(r"C:\work\alpha"),
            PathBuf::from(r"C:\work\reports")
        ])
    );

    fs.remove_dir(Path::new(r"C:\work\reports"));
    fs.emit_changed(Path::new(r"C:\work"), &["reports"]);
    settle(cx, "reports leaves the tree", |cx| !shows(cx, "reports"));
    assert!(!shows(cx, "2026"));
    assert!(!expanded(&ws, cx, r"C:\work\reports"));
    assert_eq!(
        listed(&ws, cx, r"C:\work"),
        Some(vec![PathBuf::from(r"C:\work\alpha")])
    );
}

/// #914: the watcher lost changes (the list reads the folder again): so does the tree.
#[gpui::test]
fn a_rescan_reads_the_folder_in_the_tree_again(cx: &mut TestAppContext) {
    let fs = fs();
    let (ws, cx) = window_at(cx, Arc::clone(&fs), r"C:\work");
    open_work_and_reports(&ws, cx);

    fs.remove_dir(Path::new(r"C:\work\reports"));
    fs.emit(Path::new(r"C:\work"), &arke_core::fs::WatchEvent::Rescan);
    settle(cx, "reports leaves the tree", |cx| !shows(cx, "reports"));
    assert_eq!(listed(&ws, cx, r"C:\work"), Some(Vec::new()));
}

// ---- Network section: saved locations in folders ----

use crate::settings::RemotePlace;

/// A saved SFTP location in the Network section, in `folder` or at the top.
fn saved_remote(url: &str, folder: Option<&str>) -> RemotePlace {
    RemotePlace {
        url: PathBuf::from(url),
        key_file: None,
        folder: folder.map(str::to_owned),
        other: serde_json::Map::new(),
    }
}

/// The window on `C:\work` whose Network section holds `places`.
fn network_window(
    cx: &mut TestAppContext,
    places: Vec<RemotePlace>,
) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (ws, cx) = window(cx);
    change(cx, move |st| st.remote_places = places);
    refresh(cx);
    (ws, cx)
}

/// The row of the Network section's folder `folder`, as the sidebar draws it.
fn folder_row(folder: &str) -> &'static str {
    let id = format!("remote-folder-0-{folder}");
    Box::leak(id.into_boxed_str())
}

fn remote_folder_open(ws: &Entity<Workspace>, cx: &mut VisualTestContext, folder: &str) -> bool {
    ws.update(cx, |ws, cx| {
        ws.sidebar().read(cx).tree().remote_folder_open(folder)
    })
}

/// Drags from `from` to `to`, as a left-button drag with the pointer passing the drag threshold.
fn drag_rows(
    cx: &mut VisualTestContext,
    from: gpui::Point<gpui::Pixels>,
    to: gpui::Point<gpui::Pixels>,
) {
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        from + gpui::point(gpui::px(8.), gpui::px(4.)),
        Some(MouseButton::Left),
        Modifiers::none(),
    );
    cx.run_until_parked();
    cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
}

/// The saved locations' folders, as the Network section lists them.
fn remote_folders(cx: &mut VisualTestContext) -> Vec<String> {
    settings(cx).remote_folders()
}

/// A folder of saved locations starts collapsed, opens when its row is clicked and collapses again
/// on another click.
#[gpui::test]
fn a_network_folder_collapses_and_opens_again(cx: &mut TestAppContext) {
    let (ws, cx) = network_window(
        cx,
        vec![
            saved_remote("sftp://alice@nas", Some("Work")),
            saved_remote("sftp://bob@other", Some("Work")),
            saved_remote("sftp://carol@top", None),
        ],
    );
    settle(cx, "the folder and the top location draw", |cx| {
        cx.debug_bounds(folder_row("Work")).is_some() && shows(cx, "top")
    });
    assert!(
        !remote_folder_open(&ws, cx, "Work"),
        "folders start collapsed"
    );
    assert!(!shows(cx, "nas"), "the folder's locations are hidden");
    assert!(!shows(cx, "other"));

    click_drawn(cx, folder_row("Work"));
    refresh(cx);
    assert!(remote_folder_open(&ws, cx, "Work"));
    assert!(shows(cx, "nas") && shows(cx, "other"));
    assert!(shows(cx, "top"), "a location at the top stays");

    click_drawn(cx, folder_row("Work"));
    refresh(cx);
    assert!(!remote_folder_open(&ws, cx, "Work"));
    assert!(!shows(cx, "nas") && !shows(cx, "other"));
}

/// A saved location dragged onto a folder row goes into that folder, and the folder's row hides it
/// while closed and shows it again when opened.
#[gpui::test]
fn dragging_a_location_onto_a_folder_puts_it_there(cx: &mut TestAppContext) {
    let (_ws, cx) = network_window(
        cx,
        vec![
            saved_remote("sftp://bob@other", Some("Work")),
            saved_remote("sftp://carol@top", None),
        ],
    );
    settle(cx, "both rows draw", |cx| {
        shows(cx, "top") && cx.debug_bounds(folder_row("Work")).is_some()
    });
    let from = row(cx, "top");
    let to = cx.debug_bounds(folder_row("Work")).unwrap().center();
    drag_rows(cx, from, to);
    refresh(cx);
    let settings = settings(cx);
    let moved = settings
        .remote_places
        .iter()
        .find(|p| p.url == Path::new("sftp://carol@top"))
        .expect("the location is saved");
    assert_eq!(moved.folder.as_deref(), Some("Work"));
    assert!(!shows(cx, "top"), "closed, so the location is hidden");
    click_drawn(cx, folder_row("Work"));
    refresh(cx);
    assert!(shows(cx, "other"), "the folder shows its locations");
    assert!(shows(cx, "top"));
}

/// The folders and the locations in them are ordered with drag and drop: a folder above another
/// folder, and a location above another in the same folder.
#[gpui::test]
fn folders_and_locations_reorder_with_drag_and_drop(cx: &mut TestAppContext) {
    let (_ws, cx) = network_window(
        cx,
        vec![
            saved_remote("sftp://alice@nas", Some("Work")),
            saved_remote("sftp://bob@other", Some("Home")),
            saved_remote("sftp://carol@top", None),
            saved_remote("sftp://dave@second", None),
        ],
    );
    settle(cx, "the folders draw", |cx| {
        cx.debug_bounds(folder_row("Work")).is_some()
            && cx.debug_bounds(folder_row("Home")).is_some()
            && shows(cx, "second")
    });
    assert_eq!(remote_folders(cx), ["Home", "Work"]);

    // Work above Home.
    let home = cx.debug_bounds(folder_row("Home")).unwrap();
    let work = cx.debug_bounds(folder_row("Work")).unwrap();
    drag_rows(
        cx,
        work.center(),
        home.center() - gpui::point(gpui::px(0.), home.size.height / 3.),
    );
    refresh(cx);
    assert_eq!(remote_folders(cx), ["Work", "Home"]);

    // Dropped on Home's lower half, Work goes below it again.
    let work = cx.debug_bounds(folder_row("Work")).unwrap();
    let home = cx.debug_bounds(folder_row("Home")).unwrap();
    drag_rows(
        cx,
        work.center(),
        home.center() + gpui::point(gpui::px(0.), home.size.height / 3.),
    );
    refresh(cx);
    assert_eq!(remote_folders(cx), ["Home", "Work"]);

    // `second` above `top`: both at the top of the section.
    let top = row(cx, "top");
    let second = row(cx, "second");
    let top_row = cx.debug_bounds("sidebar top").unwrap();
    drag_rows(
        cx,
        second,
        top - gpui::point(gpui::px(0.), top_row.size.height / 3.),
    );
    refresh(cx);
    let at_top: Vec<PathBuf> = settings(cx)
        .remote_places
        .iter()
        .filter(|p| p.folder.is_none())
        .map(|p| p.url.clone())
        .collect();
    assert_eq!(
        at_top,
        [
            PathBuf::from("sftp://dave@second"),
            PathBuf::from("sftp://carol@top")
        ]
    );
}

/// Where the saved location `url` sits in the Network section: its folder, and its place in the
/// list of saved locations.
fn saved_folder(cx: &mut VisualTestContext, url: &str) -> Option<String> {
    settings(cx)
        .remote_places
        .iter()
        .find(|p| p.url == Path::new(url))
        .and_then(|p| p.folder.clone())
}

/// Drops a location onto a closed folder: it goes in, and the folder shows it on opening.
#[gpui::test]
fn a_location_drops_into_a_closed_folder(cx: &mut TestAppContext) {
    let (ws, cx) = network_window(
        cx,
        vec![
            saved_remote("sftp://bob@other", Some("Work")),
            saved_remote("sftp://carol@top", None),
        ],
    );
    settle(cx, "the folder draws", |cx| {
        cx.debug_bounds(folder_row("Work")).is_some()
    });
    assert!(
        !remote_folder_open(&ws, cx, "Work"),
        "the folder starts closed"
    );
    assert!(!shows(cx, "other"), "the folder is closed");
    let from = row(cx, "top");
    let to = cx.debug_bounds(folder_row("Work")).unwrap().center();
    drag_rows(cx, from, to);
    refresh(cx);
    assert_eq!(
        saved_folder(cx, "sftp://carol@top").as_deref(),
        Some("Work")
    );
    assert!(!shows(cx, "top"), "closed, so the location is hidden");
    click_drawn(cx, folder_row("Work"));
    refresh(cx);
    assert!(shows(cx, "top"), "opened, the location is there");
}

/// A location dragged from one folder to another changes folder, and one dragged onto the Network
/// heading goes back to the top of the section.
#[gpui::test]
fn a_location_moves_between_folders_and_back_to_the_top(cx: &mut TestAppContext) {
    let (_ws, cx) = network_window(
        cx,
        vec![
            saved_remote("sftp://alice@nas", Some("Work")),
            saved_remote("sftp://bob@other", Some("Home")),
        ],
    );
    settle(cx, "both folders draw", |cx| {
        cx.debug_bounds(folder_row("Work")).is_some()
            && cx.debug_bounds(folder_row("Home")).is_some()
    });
    click_drawn(cx, folder_row("Work"));
    refresh(cx);
    assert!(shows(cx, "nas"), "Work is open");
    // Work's location into Home.
    let from = row(cx, "nas");
    let to = cx.debug_bounds(folder_row("Home")).unwrap().center();
    drag_rows(cx, from, to);
    refresh(cx);
    assert_eq!(
        saved_folder(cx, "sftp://alice@nas").as_deref(),
        Some("Home")
    );

    // Home's location onto the heading: back to the top.
    click_drawn(cx, folder_row("Home"));
    refresh(cx);
    let from = row(cx, "nas");
    let heading = cx.debug_bounds("network-header").unwrap().center();
    drag_rows(cx, from, heading);
    refresh(cx);
    assert_eq!(saved_folder(cx, "sftp://alice@nas"), None);
    assert!(shows(cx, "nas"), "drawn at the top");
}

/// Locations in one folder reorder by dragging one above the other.
#[gpui::test]
fn locations_in_a_folder_reorder(cx: &mut TestAppContext) {
    let (_ws, cx) = network_window(
        cx,
        vec![
            saved_remote("sftp://alice@nas", Some("Work")),
            saved_remote("sftp://bob@other", Some("Work")),
        ],
    );
    settle(cx, "the folder draws", |cx| {
        cx.debug_bounds(folder_row("Work")).is_some()
    });
    click_drawn(cx, folder_row("Work"));
    refresh(cx);
    assert!(
        shows(cx, "nas") && shows(cx, "other"),
        "both locations draw"
    );
    let order = |cx: &mut VisualTestContext| -> Vec<String> {
        settings(cx)
            .remote_places
            .iter()
            .map(|p| p.url.display().to_string())
            .collect()
    };
    let before = order(cx);
    let nas = row(cx, "nas");
    let other = cx.debug_bounds("sidebar other").unwrap();
    drag_rows(
        cx,
        other.center(),
        nas - gpui::point(gpui::px(0.), other.size.height / 3.),
    );
    refresh(cx);
    let after = order(cx);
    assert_ne!(before, after, "the order changed");
    assert_eq!(
        after,
        ["sftp://bob@other".to_owned(), "sftp://alice@nas".to_owned()]
    );

    // Dropped on the lower half, a location goes below that row, not above it.
    let nas = row(cx, "nas");
    let other = cx.debug_bounds("sidebar other").unwrap();
    drag_rows(
        cx,
        other.center(),
        nas + gpui::point(gpui::px(0.), other.size.height / 3.),
    );
    refresh(cx);
    assert_eq!(
        order(cx),
        ["sftp://alice@nas".to_owned(), "sftp://bob@other".to_owned()]
    );
}

/// A folder nested in another one opens and collapses on its own, leaving its parent open.
#[gpui::test]
fn a_nested_folder_collapses_on_its_own(cx: &mut TestAppContext) {
    let (ws, cx) = network_window(
        cx,
        vec![
            saved_remote("sftp://alice@nas", Some("Work")),
            saved_remote("sftp://bob@other", Some("Work/Europe")),
        ],
    );
    let nested: &'static str = "remote-folder-1-Work/Europe";
    settle(cx, "the folder draws", |cx| {
        cx.debug_bounds(folder_row("Work")).is_some()
    });
    click_drawn(cx, folder_row("Work"));
    refresh(cx);
    settle(cx, "the nested folder draws", |cx| {
        cx.debug_bounds(nested).is_some()
    });
    assert!(
        !remote_folder_open(&ws, cx, "Work/Europe"),
        "folders start collapsed"
    );
    click_drawn(cx, nested);
    refresh(cx);
    assert!(remote_folder_open(&ws, cx, "Work/Europe"));
    assert!(remote_folder_open(&ws, cx, "Work"), "the parent stays open");
    assert!(shows(cx, "other"));
    assert!(shows(cx, "nas"));
    click_drawn(cx, nested);
    refresh(cx);
    assert!(!remote_folder_open(&ws, cx, "Work/Europe"));
    assert!(remote_folder_open(&ws, cx, "Work"), "the parent stays open");
    assert!(!shows(cx, "other"));
    assert!(shows(cx, "nas"));
}

/// "Move to folder…" on a saved location: the box starts empty, and the folder typed there puts
/// the location in the Network section's tree, nested as typed.
#[gpui::test]
fn move_to_folder_creates_the_folder(cx: &mut TestAppContext) {
    let (ws, cx) = network_window(cx, vec![saved_remote("sftp://alice@nas", None)]);
    settle(cx, "the location draws", |cx| shows(cx, "nas"));
    side_menus::right_click(cx, "sidebar nas");
    let move_to_folder = t!("sidebar.move_to_folder").into_owned();
    assert!(
        side_menus::labels(cx)
            .expect("the location's menu opens")
            .contains(&move_to_folder),
        "the menu offers it"
    );
    side_menus::pick(cx, &move_to_folder);
    let input = ws
        .update(cx, |ws, cx| {
            ws.sidebar()
                .read(cx)
                .place_rename_input(Path::new("sftp://alice@nas"))
        })
        .expect("the folder box is open");
    input.update(cx, |input, cx| input.set_text("Work/Europe", cx));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    assert_eq!(
        saved_folder(cx, "sftp://alice@nas").as_deref(),
        Some("Work/Europe")
    );
    assert_eq!(remote_folders(cx), ["Work", "Work/Europe"]);
    refresh(cx);
    assert!(
        cx.debug_bounds(folder_row("Work")).is_some(),
        "the folder is drawn"
    );
    assert!(
        saved_folder(cx, "sftp://alice@nas").is_some(),
        "the location is in it"
    );
}

/// A screen reader reads a Network folder as a closed tree item and opens it with Expand (and
/// closes it again with Collapse), without a mouse.
#[gpui::test]
fn a_screen_reader_collapses_a_network_folder(cx: &mut TestAppContext) {
    let (ws, cx) = network_window(cx, vec![saved_remote("sftp://alice@nas", Some("Work"))]);
    settle(cx, "the folder draws", |cx| {
        cx.debug_bounds(folder_row("Work")).is_some()
    });
    screen::connect(cx);
    let id = {
        let screen = screen::Screen::read(cx);
        let folder = screen
            .with_role("TreeItem")
            .find(|n| n.label() == "Work")
            .expect("the folder is read as a tree item");
        assert_eq!(folder.expanded(), Some(false), "it starts collapsed");
        folder.id()
    };
    cx.simulate_a11y_action(id, gpui::AccessibleAction::Expand);
    cx.run_until_parked();
    assert!(remote_folder_open(&ws, cx, "Work"));
    assert!(shows(cx, "nas"), "its location is shown");
    let id = screen::Screen::read(cx)
        .with_role("TreeItem")
        .find(|n| n.label() == "Work")
        .expect("the opened folder is read")
        .id();
    cx.simulate_a11y_action(id, gpui::AccessibleAction::Collapse);
    cx.run_until_parked();
    assert!(!remote_folder_open(&ws, cx, "Work"));
    assert!(!shows(cx, "nas"), "its location is hidden");
}

/// The insertion line shows where a dragged location would land: above or below a location's
/// row, and not between rows when it goes into a folder; off the rows it goes away.
#[gpui::test]
fn the_insertion_mark_shows_only_where_a_location_lands(cx: &mut TestAppContext) {
    let (_ws, cx) = network_window(
        cx,
        vec![
            saved_remote("sftp://alice@nas", Some("Work")),
            saved_remote("sftp://bob@other", Some("Work")),
            saved_remote("sftp://carol@top", None),
        ],
    );
    settle(cx, "the rows draw", |cx| {
        shows(cx, "top") && cx.debug_bounds(folder_row("Work")).is_some()
    });
    click_drawn(cx, folder_row("Work"));
    refresh(cx);
    assert!(
        shows(cx, "nas") && shows(cx, "other"),
        "the folder's locations draw"
    );
    let mark = |cx: &mut VisualTestContext| cx.debug_bounds("pin-insertion-mark").is_some();
    let from = row(cx, "top");
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        from + gpui::point(gpui::px(8.), gpui::px(4.)),
        Some(MouseButton::Left),
        Modifiers::none(),
    );
    cx.run_until_parked();

    // Over a location: the line shows above it.
    let other = cx.debug_bounds("sidebar other").unwrap();
    cx.simulate_mouse_move(
        other.center() - gpui::point(gpui::px(0.), other.size.height / 3.),
        Some(MouseButton::Left),
        Modifiers::none(),
    );
    cx.run_until_parked();
    assert!(mark(cx), "a line over the row it would land above");

    // Over the folder: it goes inside, so no line between rows.
    let folder = cx.debug_bounds(folder_row("Work")).unwrap().center();
    cx.simulate_mouse_move(folder, Some(MouseButton::Left), Modifiers::none());
    cx.run_until_parked();
    assert!(!mark(cx), "no line when the location goes into the folder");

    // Over the Network heading: off the rows, no mark stays behind.
    let from = row(cx, "top");
    let heading = cx.debug_bounds("network-header").unwrap().center();
    cx.simulate_mouse_move(from, Some(MouseButton::Left), Modifiers::none());
    cx.run_until_parked();
    assert!(mark(cx));
    cx.simulate_mouse_move(heading, Some(MouseButton::Left), Modifiers::none());
    cx.run_until_parked();
    assert!(!mark(cx), "the heading is not a row to insert between");
    cx.simulate_mouse_up(heading, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
}

/// "Move to folder…" on a saved location works while Home is the page shown, too: the folder box
/// is drawn in the sidebar row where the location is, not left invisible behind Home.
#[gpui::test]
fn move_to_folder_with_home_open_shows_the_box_in_the_sidebar(cx: &mut TestAppContext) {
    let (ws, cx) = network_window(cx, vec![saved_remote("sftp://alice@nas", None)]);
    settle(cx, "the location draws", |cx| shows(cx, "nas"));
    open_home(cx, false);
    refresh(cx);
    assert!(
        shows(cx, "nas"),
        "the Network section is still in the sidebar"
    );
    side_menus::right_click(cx, "sidebar nas");
    side_menus::pick(cx, &t!("sidebar.move_to_folder"));
    refresh(cx);
    assert!(
        cx.debug_bounds("place-rename-box").is_some(),
        "the folder box is drawn in the sidebar"
    );
    let input = ws
        .update(cx, |ws, cx| {
            ws.sidebar()
                .read(cx)
                .place_rename_input(Path::new("sftp://alice@nas"))
        })
        .expect("the folder box is open");
    input.update(cx, |input, cx| input.set_text("Work", cx));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        saved_folder(cx, "sftp://alice@nas").as_deref(),
        Some("Work")
    );
}
