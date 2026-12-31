//! Opening a file and working with it.

use std::time::Duration;

use egui::{Key, Modifiers};
use egui_kittest::kittest::{NodeT, Queryable};

use xade::icons;

use crate::support::{wide_table, Xade};

/// Open a markdown file from the keyboard, preview it in a narrow window, then Cmd+F for a word
/// that is only inside the table: the table wraps inside the window, and the bar finds it.
#[test]
fn a_markdown_file_opens_previews_wrapped_and_is_searchable() {
    let mut x = Xade::start(&[("notes.md", &wide_table())], [1280.0, 800.0]);

    x.press(Modifiers::COMMAND, Key::P);
    x.type_text("notes");
    x.wait_for("the picker to list notes.md", |ui| {
        ui.query_by_label_contains("notes.md").is_some()
    });
    x.press(Modifiers::NONE, Key::Enter);
    // The first markdown file highlights off-thread and compiles two-face's markdown grammar
    // (slow in unoptimized debug builds under parallel CI load).
    x.wait_up_to(Duration::from_secs(30), "the file window", |ui| {
        ui.query_by_label(xade::i18n::EN.workspace.editor_preview)
            .is_some()
    });

    x.ui.get_by_label(xade::i18n::EN.workspace.editor_preview)
        .click();
    x.settle();
    let cells: Vec<_> =
        x.ui.get_all_by_label_contains("a sentence that is long")
            .map(|n| n.rect())
            .collect();
    assert!(!cells.is_empty(), "the table is not on screen");
    for r in &cells {
        assert!(r.right() <= 1280.0, "a cell runs off the window: {r:?}");
        assert!(r.height() > 60.0, "a cell did not wrap: {r:?}");
    }

    x.press(Modifiers::COMMAND, Key::F);
    x.type_text("completed");
    assert!(
        x.ui.query_by_label("1 / 1").is_some(),
        "the bar did not find the match in the table"
    );
    x.press(Modifiers::NONE, Key::Escape);
    assert!(x.ui.query_by_label("1 / 1").is_none(), "Esc closes the bar");
}

/// Clicking an image file in the workspace opens it in a file window with its dimensions and
/// 1:1 toggle instead of failing as non-UTF-8 text.
#[test]
fn an_image_file_opens_in_a_file_window() {
    let x_img = image::RgbaImage::from_pixel(120, 80, image::Rgba([20, 140, 220, 255]));
    let mut png = Vec::new();
    x_img
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();

    let mut x = Xade::start(&[], [1280.0, 800.0]);
    x.write_file("shot.png", &png);

    x.open_files();
    x.wait_for("shot.png in the sidebar", |ui| {
        ui.query_by_label("shot.png").is_some()
    });
    x.ui.get_by_label("shot.png").click();
    x.wait_for("the image file window", |ui| {
        ui.query_by_label("120 \u{00D7} 80").is_some() && ui.query_by_label("1:1").is_some()
    });

    x.ui.get_by_label("1:1").click();
    x.settle();
    assert!(x
        .ui
        .query_by_label(xade::i18n::EN.app.err_open_file)
        .is_none());
}

/// Right-click a file in the sidebar tree: Attach mentions it in the session; Rename renames it on disk and in its open window;
/// Delete asks first, and Cancel keeps the file.
#[test]
fn the_tree_menu_renames_a_file_and_asks_before_deleting() {
    let mut x = Xade::start(&[("old.txt", "text")], [1280.0, 800.0]);
    let t = &xade::i18n::EN.workspace;

    x.open_files();
    x.wait_for("the file's row", |ui| {
        ui.query_by_label("old.txt").is_some()
    });
    x.open_in_new_window("old.txt");
    x.wait_for("the file window", |ui| {
        ui.query_all_by_role(egui::accesskit::Role::MultilineTextInput)
            .count()
            == 2
    });

    // With the file window focused, attaching still goes to the session.
    let row =
        x.ui.get_by_role_and_label(egui::accesskit::Role::TreeItem, "old.txt");
    let at = row.rect().center();
    x.right_click(at);
    x.ui.get_by_label(&icons::with(icons::ATTACH, t.tree_attach))
        .click();
    x.wait_for("the mention", |ui| {
        ui.query_all_by_role(egui::accesskit::Role::MultilineTextInput)
            .any(|n| {
                n.accesskit_node()
                    .value()
                    .is_some_and(|v| v.contains("#old.txt"))
            })
    });

    let row =
        x.ui.get_by_role_and_label(egui::accesskit::Role::TreeItem, "old.txt");
    let at = row.rect().center();
    x.right_click(at);
    x.ui.get_by_label(&icons::with(icons::RENAME, t.tree_rename))
        .click();
    x.settle();
    // The name is edited in the row, its extension left out of the selection.
    x.type_text("new");
    x.press(Modifiers::NONE, Key::Enter);
    x.wait_for("the renamed row and window", |ui| {
        ui.query_by_role_and_label(egui::accesskit::Role::TreeItem, "new.txt")
            .is_some()
            && ui.query_by_label_contains("old.txt").is_none()
    });
    assert_eq!(x.read_file("new.txt").as_deref(), Some("text"));
    assert_eq!(x.read_file("old.txt"), None);

    let row =
        x.ui.get_by_role_and_label(egui::accesskit::Role::TreeItem, "new.txt");
    let at = row.rect().center();
    x.right_click(at);
    x.ui.get_by_label(&icons::with(icons::TRASH, t.tree_delete))
        .click();
    x.settle();
    x.ui.get_by_label(xade::i18n::EN.app.dialog_cancel).click();
    x.settle();
    assert_eq!(x.read_file("new.txt").as_deref(), Some("text"));
}

/// F2 (and on macOS Enter or a double click) edits the name in the row: Esc and an unchanged name
/// leave the file alone, a taken name is refused, and folders are renamed the same way.
#[test]
fn a_tree_row_is_renamed_in_place() {
    let mut x = Xade::start(
        &[
            ("old.txt", "text"),
            ("taken.txt", "other"),
            ("dir/a.txt", "a"),
        ],
        [1280.0, 800.0],
    );
    let tree_item = egui::accesskit::Role::TreeItem;
    let field = egui::accesskit::Role::TextInput;
    let mac = cfg!(target_os = "macos");
    x.open_files();
    x.wait_for("the file's row", |ui| {
        ui.query_by_role_and_label(tree_item, "old.txt").is_some()
    });
    let fields = x.ui.query_all_by_role(field).count();
    let editing = move |ui: &egui_kittest::Harness<'static, xade::App>| {
        ui.query_all_by_role(field).count() == fields + 1
    };
    let at = |x: &Xade, name: &str| {
        let row = x.ui.get_by_role_and_label(tree_item, name);
        row.rect().center()
    };

    // One click opens the file and leaves the keyboard on its row.
    let row = at(&x, "old.txt");
    x.click_at(row);
    x.settle();
    x.press(Modifiers::NONE, Key::F2);
    x.wait_for("the name field", editing);
    x.type_text("dropped");
    x.press(Modifiers::NONE, Key::Escape);
    x.settle();
    assert!(!editing(&x.ui));
    assert_eq!(x.read_file("old.txt").as_deref(), Some("text"));

    // A taken name is refused.
    let row = at(&x, "old.txt");
    x.click_at(row);
    x.settle();
    x.press(Modifiers::NONE, if mac { Key::Enter } else { Key::F2 });
    x.wait_for("the name field", editing);
    x.type_text("taken");
    x.press(Modifiers::NONE, Key::Enter);
    x.wait_for("the error", |ui| {
        ui.query_by_label_contains(xade::i18n::EN.workspace.file_rename_failed)
            .is_some()
    });
    assert_eq!(x.read_file("old.txt").as_deref(), Some("text"));
    assert_eq!(x.read_file("taken.txt").as_deref(), Some("other"));
    x.press(Modifiers::NONE, Key::Escape);
    x.settle();

    // A folder, confirmed by clicking elsewhere.
    let row = at(&x, "dir");
    x.click_at(row);
    x.settle();
    x.press(Modifiers::NONE, Key::F2);
    x.wait_for("the name field", editing);
    x.type_text("moved");
    let elsewhere = at(&x, "taken.txt");
    x.click_at(elsewhere);
    x.wait_for("the renamed folder", |ui| {
        ui.query_by_role_and_label(tree_item, "moved").is_some()
    });
    assert_eq!(x.read_file("moved/a.txt").as_deref(), Some("a"));

    if mac {
        let row = at(&x, "old.txt");
        x.double_click(row);
        x.wait_for("the name field", editing);
        x.type_text("new");
        x.press(Modifiers::NONE, Key::Enter);
        x.wait_for("the renamed row", |ui| {
            ui.query_by_role_and_label(tree_item, "new.txt").is_some()
        });
        assert_eq!(x.read_file("new.txt").as_deref(), Some("text"));
        assert_eq!(x.read_file("old.txt"), None);
    }
}

/// New file and New folder from the tree: a file row creates beside itself and the new file opens;
/// a workspace row creates in the root.
#[test]
fn the_tree_menu_creates_a_file_and_a_folder() {
    let mut x = Xade::start(&[("old.txt", "text")], [1280.0, 800.0]);
    let t = &xade::i18n::EN.workspace;

    x.open_files();
    x.wait_for("the file's row", |ui| {
        ui.query_by_label("old.txt").is_some()
    });
    let at = x.ui.get_by_label("old.txt").rect().center();
    x.right_click(at);
    x.ui.get_by_label(&icons::with(icons::NEW_FILE, t.tree_new_file))
        .click();
    x.settle();
    x.type_text("made.txt");
    x.press(Modifiers::NONE, Key::Enter);
    // The new file is a tab of the session's window: its text is all that shows.
    x.wait_for("the new file's row and window", |ui| {
        ui.query_by_role_and_label(egui::accesskit::Role::TreeItem, "made.txt")
            .is_some()
            && ui
                .query_all_by_role(egui::accesskit::Role::MultilineTextInput)
                .count()
                == 1
    });
    assert_eq!(x.read_file("made.txt").as_deref(), Some(""));

    let at = x.ui.get_by_label_contains("workspace  (").rect().center();
    x.right_click(at);
    x.ui.get_by_label(&icons::with(icons::ADD_DIR, t.tree_new_folder))
        .click();
    x.settle();
    x.type_text("made-dir");
    x.press(Modifiers::NONE, Key::Enter);
    x.wait_for("the new folder's row", |ui| {
        ui.query_by_role_and_label(egui::accesskit::Role::TreeItem, "made-dir")
            .is_some()
    });
}

/// Right-click selected text in a file window or a markdown preview: Copy, Find selected text
/// and Quote are all there, and each works on what was selected.
#[test]
fn right_click_in_a_file_offers_copy_find_and_quote() {
    let mut x = Xade::start(
        &[
            ("note.txt", "needle"),
            ("doc.md", "# Title\n\nneedle in text"),
        ],
        [1280.0, 800.0],
    );
    let t = &xade::i18n::EN.ui;
    let copy = icons::with(icons::COPY, t.selection_copy);
    let find = icons::with(icons::SEARCH, t.selection_find);
    let quote = icons::with(icons::QUOTE, t.selection_quote);

    x.open_files();
    x.wait_for("the file rows", |ui| {
        ui.query_by_label("note.txt").is_some() && ui.query_by_label("doc.md").is_some()
    });
    x.open_in_new_window("note.txt");
    x.wait_for("the file window", |ui| {
        ui.query_all_by_role(egui::accesskit::Role::MultilineTextInput)
            .count()
            == 2
    });

    // Select the file's text, then right-click it.
    let file_text = |x: &Xade| {
        x.ui.get_all_by_role(egui::accesskit::Role::MultilineTextInput)
            .find(|n| n.accesskit_node().value().as_deref() == Some("needle"))
            .expect("the file's text")
            .rect()
    };
    let at = file_text(&x).left_top() + egui::vec2(10.0, 8.0);
    x.ui.event(egui::Event::PointerMoved(at));
    x.settle();
    x.ui.get_all_by_role(egui::accesskit::Role::MultilineTextInput)
        .find(|n| n.accesskit_node().value().as_deref() == Some("needle"))
        .expect("the file's text")
        .click();
    x.settle();
    x.press(Modifiers::COMMAND, Key::A);
    x.right_click(at);
    let cut = xade::i18n::EN.ui.selection_cut;
    for label in [cut, &copy, &find, &quote] {
        let button = x.ui.get_by_label_contains(label);
        assert!(!button.accesskit_node().is_disabled(), "{label}");
    }
    assert_eq!(x.click_copying(&copy).as_deref(), Some("needle"));

    // Find selected text opens the bar on it.
    let at = file_text(&x).left_top() + egui::vec2(10.0, 8.0);
    x.ui.get_all_by_role(egui::accesskit::Role::MultilineTextInput)
        .find(|n| n.accesskit_node().value().as_deref() == Some("needle"))
        .expect("the file's text")
        .click();
    x.settle();
    x.press(Modifiers::COMMAND, Key::A);
    x.right_click(at);
    x.ui.get_by_label_contains(&find).click();
    x.settle();
    x.wait_for("the find bar's match", |ui| {
        ui.query_by_label("1 / 1").is_some()
    });
    x.press(Modifiers::NONE, Key::Escape);

    // Quote writes into the session's chat box, though a file is focused.
    x.ui.get_all_by_role(egui::accesskit::Role::MultilineTextInput)
        .find(|n| n.accesskit_node().value().as_deref() == Some("needle"))
        .expect("the file's text")
        .click();
    x.settle();
    x.press(Modifiers::COMMAND, Key::A);
    x.right_click(at);
    x.ui.get_by_label_contains(&quote).click();
    x.settle();
    assert!(
        x.ui.get_all_by_role(egui::accesskit::Role::MultilineTextInput)
            .any(|n| n
                .accesskit_node()
                .value()
                .is_some_and(|v| v.starts_with("> needle"))),
        "the quote is in the chat box"
    );

    // Cut removes the selected text from the editable file and copies it.
    x.ui.get_all_by_role(egui::accesskit::Role::MultilineTextInput)
        .find(|n| n.accesskit_node().value().as_deref() == Some("needle"))
        .expect("the file's text")
        .click();
    x.settle();
    x.press(Modifiers::COMMAND, Key::A);
    x.right_click(at);
    assert_eq!(x.click_copying(cut).as_deref(), Some("needle"));
    x.settle();
    assert!(
        !x.ui
            .get_all_by_role(egui::accesskit::Role::MultilineTextInput)
            .any(|n| n.accesskit_node().value().as_deref() == Some("needle")),
        "the cut text is removed from the file"
    );

    // The same menu in a markdown preview, over text selected by dragging (without Cut).
    x.ui.get_by_role_and_label(egui::accesskit::Role::TreeItem, "doc.md")
        .click();
    x.wait_up_to(Duration::from_secs(30), "the markdown window", |ui| {
        ui.query_by_label(xade::i18n::EN.workspace.editor_preview)
            .is_some()
    });
    x.ui.get_by_label(xade::i18n::EN.workspace.editor_preview)
        .click();
    x.wait_up_to(Duration::from_secs(30), "the preview", |ui| {
        ui.query_by_label("needle in text").is_some()
    });
    x.settle();
    let rect = x.ui.get_by_label("needle in text").rect();
    let from = rect.left_center() + egui::vec2(2.0, 0.0);
    x.drag(from, from + egui::vec2(40.0, 0.0));
    x.right_click(from + egui::vec2(20.0, 0.0));
    assert!(
        x.ui.query_by_label_contains(cut).is_none(),
        "Cut is not offered in markdown preview"
    );
    for label in [&copy, &find, &quote] {
        let button = x.ui.get_by_label_contains(label);
        assert!(!button.accesskit_node().is_disabled(), "{label}");
    }
    let copied = x.click_copying(&copy).expect("something copied");
    assert!("needle in text".starts_with(&copied) && !copied.is_empty());
}

/// A `file:line` in the model's reply opens the file scrolled to that line, not at its top.
#[test]
fn a_file_link_with_a_line_opens_the_file_at_that_line() {
    let lines: String = (1..=300).map(|n| format!("line {n}\n")).collect();
    let mut x = Xade::start(&[("long.txt", &lines)], [1280.0, 800.0]);

    x.write("look at long.txt:250");
    x.press(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the reply with the link", |ui| {
        ui.query_all_by_label_contains("long.txt:250").count() >= 2
    });
    // The user's message and the reply both carry it; either opens the file.
    let link =
        x.ui.query_all_by_label_contains("long.txt:250")
            .last()
            .expect("the link");
    link.click();
    // The composer is a text input too: the file's is the one that holds its lines.
    let in_file = |n: &egui_kittest::Node<'_>| {
        n.accesskit_node()
            .value()
            .is_some_and(|v| v.contains("line 250"))
    };
    x.wait_up_to(Duration::from_secs(10), "the file window", |ui| {
        ui.query_all_by_role(egui::accesskit::Role::MultilineTextInput)
            .any(|n| in_file(&n))
    });
    x.settle();
    // The text starts far above the window: line 250 is the one in view.
    let top =
        x.ui.query_all_by_role(egui::accesskit::Role::MultilineTextInput)
            .find(|n| in_file(n))
            .expect("the file's text")
            .rect()
            .top();
    assert!(
        (-6000.0..-1500.0).contains(&top),
        "the text was not scrolled to line 250: its top is at {top}"
    );
}

/// A file with a git conflict block shows Accept buttons on it: Accept incoming keeps that side in
/// the buffer (unsaved, the file on disk untouched), and Cmd+Z brings the block back.
#[test]
fn a_conflict_block_resolves_with_one_click_and_undoes() {
    let conflict = "a\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> topic\nb\n";
    let mut x = Xade::start(&[("merge.txt", conflict)], [1280.0, 800.0]);
    let t = &xade::i18n::EN.workspace;

    x.open_files();
    x.wait_for("the file's row", |ui| {
        ui.query_by_role_and_label(egui::accesskit::Role::TreeItem, "merge.txt")
            .is_some()
    });
    x.ui.get_by_role_and_label(egui::accesskit::Role::TreeItem, "merge.txt")
        .click();
    x.wait_for("the conflict buttons", |ui| {
        ui.query_by_label(t.editor_accept_incoming).is_some()
    });
    assert!(x.ui.query_by_label(&(t.editor_conflicts)(1)).is_some());
    let file_text = |x: &Xade| {
        x.ui.get_all_by_role(egui::accesskit::Role::MultilineTextInput)
            .filter_map(|n| n.accesskit_node().value())
            .find(|v| v.starts_with("a\n"))
            .expect("the file's text")
    };

    x.ui.get_by_label(t.editor_accept_incoming).click();
    x.settle();
    assert_eq!(file_text(&x), "a\ntheirs\nb\n");
    assert!(
        x.ui.query_by_label("merge.txt \u{25CF}").is_some(),
        "the file is not marked unsaved"
    );
    assert!(x.ui.query_by_label(t.editor_accept_incoming).is_none());
    assert_eq!(x.read_file("merge.txt").as_deref(), Some(conflict));

    x.press(Modifiers::COMMAND, Key::Z);
    assert_eq!(file_text(&x), conflict);
    assert!(x.ui.query_by_label(t.editor_accept_incoming).is_some());
}

/// An unformatted Markdown file opened in a file window: Format rewrites the buffer, marks it
/// unsaved without writing disk, and one undo restores the text.
#[test]
fn formatting_a_markdown_file_marks_it_dirty_and_undoes_with_one_step() {
    let unformatted = "#  Title\n\nIntro    text here\n";
    let formatted = "# Title\n\nIntro text here\n";
    let mut x = Xade::start(&[("notes.md", unformatted)], [1280.0, 800.0]);
    let t = &xade::i18n::EN.workspace;

    x.open_files();
    x.wait_for("the markdown file's row", |ui| {
        ui.query_by_role_and_label(egui::accesskit::Role::TreeItem, "notes.md")
            .is_some()
    });
    x.ui.get_by_role_and_label(egui::accesskit::Role::TreeItem, "notes.md")
        .click();
    // The first markdown file compiles two-face's grammar off-thread.
    x.wait_up_to(
        Duration::from_secs(30),
        "the editor with the file's text",
        |ui| {
            ui.query_by_value(unformatted).is_some() && ui.query_by_label(t.editor_format).is_some()
        },
    );
    assert!(
        x.ui.query_by_label("notes.md \u{25CF}").is_none(),
        "a fresh file is clean"
    );

    x.ui.get_by_label(t.editor_format).click();
    x.wait_for("the formatted text marked unsaved", |ui| {
        ui.query_by_value(formatted).is_some() && ui.query_by_label("notes.md \u{25CF}").is_some()
    });
    assert_eq!(
        x.read_file("notes.md").as_deref(),
        Some(unformatted),
        "Format never saves the file"
    );

    x.press(Modifiers::COMMAND, Key::Z);
    x.wait_for("one undo restores the previous text", |ui| {
        ui.query_by_value(unformatted).is_some()
    });
    assert_eq!(x.read_file("notes.md").as_deref(), Some(unformatted));
}

/// Saving formats the lines typed and no others; with the setting off the text stays as typed.
#[test]
fn saving_markdown_formats_the_lines_typed_unless_turned_off() {
    let before = "#  Title\n\nOld    line\n";
    for (settings, last) in [
        ("{}", "New words"),
        (
            r#"{"editor":{"format_markdown_on_save":false}}"#,
            "New    words",
        ),
    ] {
        let mut x = Xade::start_with_settings([1280.0, 800.0], settings);
        let t = &xade::i18n::EN.workspace;
        x.write_file("notes.md", before.as_bytes());
        x.open_files();
        x.wait_for("the markdown file's row", |ui| {
            ui.query_by_role_and_label(egui::accesskit::Role::TreeItem, "notes.md")
                .is_some()
        });
        x.ui.get_by_role_and_label(egui::accesskit::Role::TreeItem, "notes.md")
            .click();
        x.wait_up_to(
            Duration::from_secs(30),
            "the editor with the file's text",
            |ui| {
                ui.query_by_value(before).is_some() && ui.query_by_label(t.editor_format).is_some()
            },
        );
        x.ui.get_by_value(before).click();
        x.settle();
        x.press(Modifiers::COMMAND, Key::End);
        x.type_text("\nNew    words");
        x.settle();
        x.press(Modifiers::COMMAND, Key::S);
        let end = if last == "New words" { "\n" } else { "" };
        let saved = format!("{before}\n{last}{end}");
        x.wait_until("the saved file", |x| {
            x.read_file("notes.md").as_deref() == Some(saved.as_str())
        });
        x.wait_for("the editor clean with the same text", |ui| {
            ui.query_by_value(&saved).is_some() && ui.query_by_label("notes.md \u{25CF}").is_none()
        });
    }
}
