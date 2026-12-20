//! Opening a workspace and the files inside it.

use std::time::Duration;

use egui_kittest::kittest::{NodeT, Queryable};

use crate::support::Xade;

/// `xade <folder>` opens the folder as a workspace with a session; its files are in the
/// sidebar, and a click on one opens it in an editor window with its text.
#[test]
fn a_workspace_opens_and_a_file_inside_it_opens_in_an_editor() {
    let mut x = Xade::start(
        &[
            ("README.md", "# Project notes\n\nFirst line."),
            ("todo.txt", "ship it"),
        ],
        [1280.0, 800.0],
    );
    // Expanding the workspace lists its files.
    x.open_files();
    x.wait_for("the files of the workspace", |ui| {
        ui.query_by_label("README.md").is_some() && ui.query_by_label("todo.txt").is_some()
    });

    x.ui.get_by_label("README.md").click();
    // The editor's text box holds exactly the file; the first markdown file compiles two-face's
    // grammar off-thread (slow in unoptimized debug builds on CI).
    x.wait_up_to(
        Duration::from_secs(30),
        "the editor window with the file's text",
        |ui| {
            ui.query_by_value("# Project notes\n\nFirst line.")
                .is_some()
        },
    );
}

/// Opening a nested file via Cmd+P, revealing it in the sidebar with Cmd+Shift+R expands every
/// parent folder down to the file, and clicking the collapse button closes the tree again.
#[test]
fn revealing_a_nested_file_expands_the_tree_and_collapse_button_closes_it() {
    let mut x = Xade::start(
        &[("src/nested/deep.txt", "deep line 1\ndeep line 2")],
        [1280.0, 800.0],
    );
    // Open the nested file via Cmd+P while the sidebar tree is collapsed.
    x.press(egui::Modifiers::COMMAND, egui::Key::P);
    x.wait_for("deep.txt in quick open", |ui| {
        ui.query_by_label_contains("deep.txt").is_some()
    });
    x.type_text("deep.txt");
    x.press(egui::Modifiers::NONE, egui::Key::Enter);
    x.wait_for("the nested file editor", |ui| {
        ui.query_by_value("deep line 1\ndeep line 2").is_some()
    });
    let has_tree_item = |ui: &egui_kittest::Harness<'static, xade::App>, name: &str| {
        ui.query_by(|n| {
            n.role() == egui::accesskit::Role::TreeItem && n.label().as_deref() == Some(name)
        })
        .is_some()
    };
    assert!(!has_tree_item(&x.ui, "deep.txt"));

    // Cmd+Shift+R recursively expands workspace -> src -> nested -> deep.txt.
    x.press(
        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        egui::Key::R,
    );
    x.wait_for("deep.txt revealed in the sidebar", |ui| {
        has_tree_item(ui, "src") && has_tree_item(ui, "nested") && has_tree_item(ui, "deep.txt")
    });

    // Clicking the sidebar's collapse button closes all expanded folders.
    x.ui.get_by_label("Collapse file tree").click();
    x.settle();
    assert!(!has_tree_item(&x.ui, "deep.txt"));
    assert!(!has_tree_item(&x.ui, "src"));
}

/// A file opens as a tab beside the session's: a click on a tab shows it, and the tab's menu
/// moves it into a window of its own (both visible) or closes it.
#[test]
fn a_file_opens_as_a_tab_and_its_menu_moves_or_closes_it() {
    use egui::accesskit::Role;
    let mut x = Xade::start(&[("a.txt", "text")], [1280.0, 800.0]);
    let w = &xade::i18n::EN.windows;
    let inputs = |x: &Xade| {
        x.ui.query_all_by_role(Role::MultilineTextInput)
            .map(|n| n.accesskit_node().value().unwrap_or_default().to_string())
            .collect::<Vec<_>>()
    };

    x.open_files();
    x.wait_for("the file's row", |ui| ui.query_by_label("a.txt").is_some());
    x.ui.get_by_label("a.txt").click();
    x.wait_for("the file's tab", |ui| {
        ui.query_by_role_and_label(Role::Tab, "a.txt").is_some()
    });
    x.settle();
    assert_eq!(inputs(&x), ["text"], "only the file's tab is shown");

    // Back to the session's tab.
    let session_tab =
        x.ui.query_all_by_role(Role::Tab)
            .find(|n| n.accesskit_node().label().as_deref() != Some("a.txt"))
            .expect("the session's tab")
            .rect()
            .center();
    x.click_at(session_tab);
    x.settle();
    assert!(
        inputs(&x).iter().all(|v| v != "text") && inputs(&x).len() == 1,
        "{:?}",
        inputs(&x)
    );

    // The file's tab menu: its own window, beside the session.
    let file_tab =
        x.ui.get_by_role_and_label(Role::Tab, "a.txt")
            .rect()
            .center();
    x.right_click(file_tab);
    x.ui.get_by_label(w.tab_move_new_window).click();
    x.settle();
    let both = inputs(&x);
    assert!(
        both.len() == 2 && both.iter().any(|v| v == "text"),
        "both windows are shown: {both:?}"
    );

    // Alone in its window, its tab cannot move again but closes the window.
    let file_tab =
        x.ui.get_by_role_and_label(Role::Tab, "a.txt")
            .rect()
            .center();
    x.right_click(file_tab);
    x.ui.get_by_label(w.tab_close).click();
    x.settle();
    assert_eq!(inputs(&x).len(), 1);
    assert!(x.ui.query_by_role_and_label(Role::Tab, "a.txt").is_none());
}

/// "Open in new window" in a file's menu shows it beside the session instead of as a tab.
#[test]
fn a_files_menu_opens_it_in_a_window_of_its_own() {
    use egui::accesskit::Role;
    let mut x = Xade::start(&[("a.txt", "text")], [1280.0, 800.0]);
    x.open_files();
    x.wait_for("the file's row", |ui| ui.query_by_label("a.txt").is_some());
    x.open_in_new_window("a.txt");
    x.wait_for("both windows", |ui| {
        ui.query_all_by_role(Role::MultilineTextInput).count() == 2
    });
}

/// Tile keeps where windows sit: a session placed along the bottom and two files above it stay
/// that way, instead of going back to the order they were opened in.
#[test]
fn tile_keeps_the_arrangement_the_windows_were_moved_to() {
    use egui::{pos2, Key, Modifiers, Rect};
    let mut x = Xade::start(&[("a.txt", "one"), ("b.txt", "two")], [1280.0, 800.0]);
    x.open_files();
    x.wait_for("the file rows", |ui| {
        ui.query_by_label("a.txt").is_some() && ui.query_by_label("b.txt").is_some()
    });
    x.open_in_new_window("a.txt");
    x.open_in_new_window("b.txt");
    x.settle();
    let rects = |x: &Xade| -> Vec<Rect> {
        x.ui.state()
            .layout
            .panes
            .iter()
            .map(|p| p.window_rect.expect("drawn"))
            .collect()
    };
    let before = rects(&x);
    assert_eq!(before.len(), 3, "the session and two files");
    let area = before.iter().fold(Rect::NOTHING, |a, r| a.union(*r));

    // Windows moved by hand: the session (opened first) along the bottom, a.txt and b.txt on top.
    let split = area.top() + area.height() * 0.55;
    let place = [
        Rect::from_min_max(pos2(area.left(), split + 4.0), area.max),
        Rect::from_min_max(area.min, pos2(area.center().x - 4.0, split)),
        Rect::from_min_max(
            pos2(area.center().x + 4.0, area.top()),
            pos2(area.right(), split),
        ),
    ];
    {
        let app = x.ui.state_mut();
        app.tiling.auto = false;
        for (pane, rect) in app.layout.panes.iter_mut().zip(place) {
            pane.apply_rect = Some(rect);
        }
    }
    x.settle();
    x.press(Modifiers::COMMAND, Key::R);
    x.settle();
    assert!(x.ui.state().tiling.auto, "Tile turns tiling on");
    let after = rects(&x);
    let (bottom, top_left, top_right) = (after[0], after[1], after[2]);
    assert!(
        bottom.top() >= top_left.bottom() - 1.0 && bottom.top() >= top_right.bottom() - 1.0,
        "the session stays below the files: {after:?}"
    );
    assert!(
        (bottom.width() - area.width()).abs() < 6.0,
        "and spans the width: {bottom:?} in {area:?}"
    );
    assert!(
        top_left.right() <= top_right.left() + 1.0,
        "a.txt left of b.txt: {after:?}"
    );
    assert!((top_left.top() - area.top()).abs() < 6.0);
}

/// Cmd+T opens a session as a tab of the focused window and Cmd+W closes only that tab.
#[test]
fn a_new_session_is_a_tab_and_close_takes_only_that_tab() {
    use egui::{accesskit::Role, Key, Modifiers};
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    let tabs = |x: &Xade| x.ui.query_all_by_role(Role::Tab).count();
    assert_eq!(tabs(&x), 1);
    let first = x.ui.state().layout.panes[0].tabs[0];
    x.press(Modifiers::COMMAND, Key::T);
    x.wait_for("the new session's tab", |ui| {
        ui.query_all_by_role(Role::Tab).count() == 2
    });
    assert_eq!(x.ui.state().layout.panes.len(), 1, "one window, two tabs");
    assert_eq!(x.ui.state().layout.panes[0].tabs.len(), 2);
    assert_ne!(x.ui.state().layout.panes[0].tabs[1], first);
    x.press(Modifiers::COMMAND, Key::W);
    x.settle();
    assert_eq!(tabs(&x), 1);
    assert_eq!(x.ui.state().layout.panes.len(), 1, "the window stays");
    assert_eq!(x.ui.state().layout.panes[0].tabs, vec![first]);
}
