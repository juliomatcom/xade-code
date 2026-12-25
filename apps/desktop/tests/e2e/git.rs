//! The Git window: repositories found in the background, and their changes.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::time::Duration;

use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use xade_store::WriteOp;

use crate::support::Xade;

/// Runs `git` in `dir`; panics when it fails or is not installed.
fn git(dir: &Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "git {args:?} in {dir:?} (git is needed for this flow)");
}

/// A repository at `dir` with `file` committed, then changed.
fn dirty_repo(dir: &Path, file: &str) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q"]);
    std::fs::write(dir.join(file), "one\n").unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "init"]);
    std::fs::write(dir.join(file), "one\nchanged\n").unwrap();
}

/// A workspace holding a repository with a nested one, and a symlink to a repository outside it.
fn seed(workspace: &Path) {
    dirty_repo(&workspace.join("proj"), "a.txt");
    // A second change, so a click on it is told apart from the dialog's own first pick.
    std::fs::write(workspace.join("proj/z.txt"), "new\n").unwrap();
    dirty_repo(&workspace.join("proj/vendor/inner"), "b.txt");
    let outside = workspace.parent().unwrap().join("outside");
    dirty_repo(&outside, "c.txt");
    std::os::unix::fs::symlink(&outside, workspace.join("ext")).unwrap();
}

fn button<'a>(
    ui: &'a egui_kittest::Harness<'static, xade::App>,
    label: &'a str,
) -> Option<egui_kittest::Node<'a>> {
    ui.query_by_role_and_label(Role::Button, label)
}

/// Opens the Git window from the menu.
fn open_git_window(x: &mut Xade) {
    let w = &xade::i18n::EN.windows;
    x.ui.get_by_label(xade::icons::MENU).click();
    x.settle();
    x.ui.get_by_label(&xade::icons::with(xade::icons::GIT_BRANCH, w.menu_git))
        .click();
    x.settle();
}

/// With no click anywhere, the selected workspace is searched for repositories once the app has
/// started; the menu's Git entry opens a window listing them (the nested one under its
/// parent) and a note for the symlink that leaves the workspace, which is not followed. A click
/// on a repository opens its changes, and on a changed file opens them with that file selected.
#[test]
fn the_git_window_lists_the_repos_found_at_start_and_opens_their_changes() {
    let mut x = Xade::start_prepared(&[("readme.txt", "hi")], [1280.0, 800.0], seed);
    let w = &xade::i18n::EN.windows;
    open_git_window(&mut x);
    x.wait_up_to(Duration::from_secs(30), "the repos found at start", |ui| {
        button(ui, "proj").is_some() && button(ui, "vendor/inner").is_some()
    });
    x.wait_for("the note on the symlink that leaves the workspace", |ui| {
        ui.query_by_label_contains(w.gw_external_link).is_some()
    });
    // The repository behind that symlink is not part of the list.
    assert!(button(&x.ui, "ext").is_none() && button(&x.ui, "outside").is_none());
    // Both statuses are read, one after the other, in the background.
    x.wait_until("the statuses", |x| {
        let git = &x.ui.state().git;
        git.iter()
            .filter(|(dir, _)| dir.ends_with("proj") || dir.ends_with("inner"))
            .count()
            == 2
    });

    // A repository row opens its changes.
    button(&x.ui, "proj").unwrap().click();
    x.wait_for("the git dialog of the repository", |ui| {
        ui.state().git_modal.is_some()
    });
    let modal = x.ui.state().git_modal.as_ref().unwrap();
    assert!(modal.dir.ends_with("proj"), "{:?}", modal.dir);
    x.press(egui::Modifiers::NONE, egui::Key::Escape);
    x.wait_for("the dialog to close", |ui| ui.state().git_modal.is_none());

    // Its changed files are listed under the chevron; one opens with itself selected.
    button(&x.ui, &format!("{} proj", xade::icons::COLLAPSED))
        .expect("the chevron of the dirty repository")
        .click();
    x.wait_for("the changed file", |ui| button(ui, "z.txt").is_some());
    button(&x.ui, "z.txt").unwrap().click();
    x.wait_for("the git dialog with the file", |ui| {
        ui.state().git_modal.is_some()
    });
    let modal = x.ui.state().git_modal.as_ref().unwrap();
    assert!(modal.dir.ends_with("proj"), "{:?}", modal.dir);
    assert_eq!(modal.selected.as_deref(), Some("z.txt"));
}

/// Another open workspace is listed grey and unscanned; a click on it scans it and lists its repos.
#[test]
fn an_unselected_workspace_is_scanned_when_it_is_clicked() {
    let mut x = Xade::start_prepared(&[("readme.txt", "hi")], [1280.0, 800.0], seed);
    let other = x.ui.state().home.workspaces[0]
        .root_path
        .parent()
        .unwrap()
        .join("second");
    dirty_repo(&other.join("lib"), "d.txt");
    x.ui.state()
        .writer
        .send(WriteOp::UpsertWorkspace(xade_core::Workspace {
            id: xade_core::WorkspaceId::new(),
            root_path: other,
            display_name: "second".into(),
            last_opened_at: time::OffsetDateTime::now_utc(),
            is_open: true,
        }))
        .unwrap();
    // The write is queued behind the writer thread, so read again until it shows.
    x.wait_for("the second workspace", |ui| {
        ui.state().refresh_workspaces();
        ui.state().home.workspaces.len() == 2
    });
    open_git_window(&mut x);
    x.wait_up_to(
        Duration::from_secs(30),
        "the selected workspace's repos",
        |ui| button(ui, "proj").is_some(),
    );
    let second =
        x.ui.state()
            .home
            .workspaces
            .iter()
            .find(|w| w.display_name == "second")
            .unwrap()
            .id;
    x.wait_for("the second one in the list", |ui| {
        button(ui, "second").is_some()
    });
    assert!(
        !x.ui.state().git_scans.contains_key(&second),
        "only the selected one is scanned"
    );
    assert!(button(&x.ui, "lib").is_none());

    button(&x.ui, "second").unwrap().click();
    x.wait_for("the second workspace's repo", |ui| {
        button(ui, "lib").is_some()
    });
    assert!(x.ui.state().git_scans.contains_key(&second));
    x.wait_until("its status", |x| {
        x.ui.state()
            .git
            .iter()
            .any(|(dir, _)| dir.ends_with("second/lib"))
    });
}

/// A file committed in the workspace's repo opens in the editor; typing at the end of its last
/// line marks that line, and only it, as changed since the last commit (the model the gutter
/// paints from, worked out off the UI thread after the typing pauses).
#[test]
fn an_edited_line_of_a_committed_file_is_marked_in_the_gutter() {
    let mut x = Xade::start_prepared(&[("notes.txt", "one\ntwo\nthree")], [1280.0, 800.0], |ws| {
        git(ws, &["init", "-q"]);
        git(ws, &["add", "-A"]);
        git(ws, &["commit", "-q", "-m", "init"]);
    });
    x.press(egui::Modifiers::COMMAND, egui::Key::P);
    x.type_text("notes");
    x.wait_for("the picker to list notes.txt", |ui| {
        ui.query_by_label_contains("notes.txt").is_some()
    });
    x.press(egui::Modifiers::NONE, egui::Key::Enter);
    let editor_box = |ui: &egui_kittest::Harness<'static, xade::App>| {
        ui.query_all_by_role(Role::MultilineTextInput)
            .find(|n| {
                n.accesskit_node()
                    .value()
                    .is_some_and(|v| v.starts_with("one\ntwo"))
            })
            .map(|n| n.rect())
    };
    x.wait_up_to(Duration::from_secs(30), "the file window", |ui| {
        editor_box(ui).is_some()
    });
    // `(first line, end line, kind)`, 0-based and end-exclusive.
    let marks = |x: &Xade| -> Vec<(usize, usize, String)> {
        x.ui.state()
            .editors
            .map
            .values()
            .flat_map(|vm| vm.marks.marks().to_vec())
            .map(|m| (m.start, m.end, format!("{:?}", m.kind)))
            .collect()
    };
    assert!(marks(&x).is_empty(), "nothing changed yet");

    // Below the text, so the caret lands at the end of the last line.
    let at = editor_box(&x.ui).unwrap().center();
    x.click_at(at);
    x.type_text("!");
    x.wait_until("the edit", |x| {
        x.ui.state()
            .editors
            .map
            .values()
            .any(|vm| vm.text == "one\ntwo\nthree!")
    });
    x.wait_until("the changed line's mark", |x| {
        marks(x) == [(2, 3, "Modified".to_string())]
    });
}
