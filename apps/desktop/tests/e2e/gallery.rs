//! UI gallery screenshots for visual comparison, written when `XADE_SHOT_DIR` is set.
//!
//! Run by hand:
//! `XADE_SHOT_DIR=/tmp/shots cargo test -p xade --test e2e --locked -- --ignored ui_gallery_screenshot`

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use egui::{Key, Modifiers};
use egui_kittest::kittest::Queryable;
use time::OffsetDateTime;
use xade::i18n::Locale;
use xade::icons;
use xade_core::{Message, Role, SessionId};

use crate::support::Xade;

const SIZE: [f32; 2] = [1400.0, 900.0];
const SHOT_WAIT: Duration = Duration::from_secs(60);

fn files() -> Vec<(&'static str, &'static str)> {
    vec![
        ("README.md", "# Gallery\n\nA small workspace for visual checks.\n"),
        (
            "Cargo.toml",
            "[package]\nname = \"gallery\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "src/main.rs",
            "fn main() {\n    println!(\"hello\");\n}\n",
        ),
        (
            "src/lib.rs",
            "pub fn greet(name: &str) -> String {\n    format!(\"Hello, {name}!\")\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn greets() {\n        assert_eq!(greet(\"Xade\"), \"Hello, Xade!\");\n    }\n}\n",
        ),
        (
            "src/chat.rs",
            "pub struct Message {\n    pub role: Role,\n    pub text: String,\n}\n\nimpl Message {\n    pub fn user(text: impl Into<String>) -> Self {\n        Self {\n            role: Role::User,\n            text: text.into(),\n        }\n    }\n}\n",
        ),
        (
            "docs/guide.md",
            "# Guide\n\n1. Open a workspace.\n2. Ask a question.\n3. Review the changes.\n",
        ),
        (
            "scripts/build.sh",
            "#!/bin/sh\nset -eu\ncargo build --locked\ncargo test --locked\n",
        ),
        (
            "assets/logo.svg",
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 64 64\"><rect width=\"64\" height=\"64\" rx=\"14\" fill=\"#3b82f6\"/><text x=\"32\" y=\"42\" text-anchor=\"middle\" font-size=\"28\" fill=\"white\">X</text></svg>\n",
        ),
    ]
}

fn message(
    session_id: SessionId,
    seq: i64,
    role: Role,
    text: &str,
    tool: Option<(&str, &str)>,
    payload: Option<&str>,
    at: OffsetDateTime,
) -> Message {
    Message {
        id: uuid::Uuid::new_v4(),
        session_id,
        seq,
        role,
        content_text: text.into(),
        thinking_text: None,
        tool_name: tool.map(|t| t.0.to_string()),
        tool_use_id: tool.map(|t| t.1.to_string()),
        tool_payload_json: payload.map(str::to_string),
        is_error: false,
        created_at: at,
        provider_id: None,
        sender_handle: None,
        starts_turn: false,
    }
}

fn chat_a_messages(session_id: SessionId, workspace: &Path) -> Vec<Message> {
    let now = OffsetDateTime::now_utc();
    let source = workspace.join("src/main.rs");
    let edit = serde_json::json!({
        "file_path": source,
        "old_string": "fn main() {\n    println!(\"hello\");\n}",
        "new_string": "fn main() {\n    println!(\"hello, gallery\");\n}",
    })
    .to_string();
    let bash = serde_json::json!({ "command": "cargo test --quiet" }).to_string();
    let rich = r##"Here is a preview of the rich chat layout.

# Heading one

## Heading two

Inline code that wraps: `a_very_long_identifier_that_must_wrap_inside_the_message_box_without_pushing_the_row_wider_cargo-test--workspace` beside **bold text** and a [link](https://example.com/docs).

- Nested list
  - child item with `inline code`
  - another child
    1. numbered step
    2. second step

| Name | Status | Notes |
|---|---|---|
| Build | PASS | Pipeline is green |
| Tests | PASS | 214 passed |

```rust
fn main() {
    let greeting = "Hello from a wide code block that should scroll sideways rather than stretching the chat column beyond its bounds";
    println!("{greeting}");
}
```

```svg
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 520 180">
  <defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#3b82f6"/><stop offset="1" stop-color="#8b5cf6"/></linearGradient></defs>
  <rect width="520" height="180" rx="18" fill="url(#g)"/>
  <circle cx="80" cy="90" r="40" fill="#ffffff" fill-opacity="0.25"/>
  <text x="140" y="82" fill="#ffffff" font-size="28" font-family="sans-serif" font-weight="700">Xade Gallery</text>
  <text x="140" y="116" fill="#ffffff" font-size="16" font-family="sans-serif">SVG text renders in chat</text>
</svg>
```

中文与日本語の行、以及 emoji 🚀 ✨ 🎨"##;
    vec![
        message(
            session_id,
            1,
            Role::User,
            "Refactor the greeting and run the tests.",
            None,
            None,
            now,
        ),
        message(
            session_id,
            2,
            Role::ToolCall,
            "",
            Some(("Bash", "bash-1")),
            Some(&bash),
            now,
        ),
        message(
            session_id,
            3,
            Role::ToolResult,
            "test result: ok. 3 passed; 0 failed",
            Some(("Bash", "bash-1")),
            None,
            now,
        ),
        message(
            session_id,
            4,
            Role::ToolCall,
            "",
            Some(("Edit", "edit-1")),
            Some(&edit),
            now,
        ),
        message(
            session_id,
            5,
            Role::ToolResult,
            "Edit applied",
            Some(("Edit", "edit-1")),
            Some("{}"),
            now,
        ),
        message(
            session_id,
            6,
            Role::Assistant,
            "Updated `src/main.rs` and ran the tests.\n\n```checks\npass | tests | Test suite | cargo test --quiet\n```",
            None,
            None,
            now,
        ),
        message(
            session_id,
            7,
            Role::User,
            "Show the format preview.",
            None,
            None,
            now,
        ),
        message(session_id, 8, Role::Assistant, rich, None, None, now),
    ]
}

fn chat_b_messages(session_id: SessionId) -> Vec<Message> {
    let now = OffsetDateTime::now_utc();
    let path = format!("file:///{}", "very-long-folder/".repeat(12));
    let long = format!("- **Pasted build log from the server:** see {path}");
    vec![
        message(session_id, 1, Role::User, &long, None, None, now),
        message(
            session_id,
            2,
            Role::Assistant,
            "I received the pasted log and will inspect the path.",
            None,
            None,
            now,
        ),
    ]
}

fn set_chat(x: &mut Xade, messages: Vec<Message>) {
    let vm = x.ui.state_mut().sessions.values_mut().next().unwrap();
    vm.messages = messages;
    vm.live_text.clear();
    vm.scroll_to_end = false;
    vm.diff = None;
}

fn shot(x: &mut Xade, path: &Path) {
    x.ui.remove_cursor();
    for _ in 0..3 {
        x.ui.step();
    }
    let image = x.ui.render().expect("render the window");
    image.save(path).unwrap();
}

fn wait_frames(x: &mut Xade, frames: usize) {
    for _ in 0..frames {
        std::thread::sleep(Duration::from_millis(50));
        x.ui.step();
    }
}

/// Loads the installed CJK font through the app's own locale path, then returns the interface
/// to English while keeping the font installed in the context.
fn ensure_cjk_font(x: &mut Xade, name: &str) {
    x.write_data(
        "settings.json",
        &format!(r#"{{"theme_mode":"{name}","language":"zh-TW","terminal_shell":"/bin/sh"}}"#),
    );
    x.wait_up_to(Duration::from_secs(10), "the CJK locale reload", |ui| {
        ui.state().config.language == Some(Locale::ZhTw)
    });
    wait_frames(x, 60);
    x.ui.state_mut().config.language = Some(Locale::En);
    xade::i18n::set_locale(Locale::En);
    wait_frames(x, 4);
}

fn capture_theme(dir: &Path, name: &str, theme: egui::Theme) {
    let en = xade::i18n::EN;
    let history: &[(&str, &[(Role, &str)])] = &[
        (
            "Fix the login bug",
            &[
                (Role::User, "why is login failing"),
                (Role::Assistant, "The token expires too early."),
            ],
        ),
        (
            "Add request logging",
            &[
                (Role::User, "log requests"),
                (
                    Role::Assistant,
                    "Added a logging middleware with request ids.",
                ),
            ],
        ),
        (
            "Explain the cache miss",
            &[
                (Role::User, "why is the cache missing?"),
                (Role::Assistant, "The key ignored the lockfile hash."),
            ],
        ),
    ];
    let settings = format!(r#"{{"theme_mode":"{name}","terminal_shell":"/bin/sh"}}"#);
    let mut x =
        Xade::start_prepared_rendered_with_history(&files(), SIZE, history, theme, &settings);
    let workspace = x.ui.state().sessions.values().next().unwrap().cwd.clone();
    let session_id = x.ui.state().sessions.values().next().unwrap().session.id;

    ensure_cjk_font(&mut x, name);

    // Chat A: rich markdown, tool card, result card, SVG with text, CJK and emoji.
    x.ui.set_size(egui::vec2(1400.0, 1900.0));
    wait_frames(&mut x, 3);
    set_chat(&mut x, chat_a_messages(session_id, &workspace));
    x.wait_up_to(SHOT_WAIT, "the gallery SVG to draw", |ui| {
        ui.query_all_by_label(en.chat.rich_zoom).count() >= 1
    });
    wait_frames(&mut x, 5);
    shot(&mut x, &dir.join(format!("{name}_chat_a.png")));

    // Chat B: overflow message and reply at each regression width.
    set_chat(&mut x, chat_b_messages(session_id));
    x.ui.set_size(egui::vec2(1400.0, 900.0));
    x.ui.state_mut().sidebar_visible = false;
    x.settle();
    for width in [500.0, 560.0, 640.0, 700.0, 760.0] {
        x.ui.set_size(egui::vec2(width, 720.0));
        x.settle();
        shot(
            &mut x,
            &dir.join(format!("{name}_chat_b_{}.png", width as u32)),
        );
    }
    x.ui.set_size(egui::vec2(SIZE[0], SIZE[1]));
    x.ui.state_mut().sidebar_visible = true;
    x.settle();

    // Workspace with the file tree and empty composer, then a multi-line draft.
    set_chat(&mut x, Vec::new());
    if let Some(vm) = x.ui.state_mut().sessions.values_mut().next() {
        vm.input.clear();
    }
    x.open_files();
    x.wait_for("the workspace tree folders", |ui| {
        ui.query_by_role_and_label(egui::accesskit::Role::TreeItem, "src")
            .is_some()
    });
    x.ui.get_by_role_and_label(egui::accesskit::Role::TreeItem, "src")
        .click();
    x.settle();
    x.wait_for("the workspace tree files", |ui| {
        ui.query_by_role_and_label(egui::accesskit::Role::TreeItem, "main.rs")
            .is_some()
    });
    shot(&mut x, &dir.join(format!("{name}_workspace_empty.png")));

    x.write("Review the parser changes:\n- check the error path\n- run the gallery tests\n- keep the changelog short");
    x.settle();
    shot(&mut x, &dir.join(format!("{name}_workspace_typed.png")));
    if let Some(vm) = x.ui.state_mut().sessions.values_mut().next() {
        vm.input.clear();
    }
    x.settle();

    // Home.
    x.ui.get_by_label(&icons::with(icons::HOME, en.windows.top_home))
        .click();
    x.settle();
    x.wait_for("the home session cards", |ui| {
        ui.query_by_label_contains("The token expires too early.")
            .is_some()
    });
    shot(&mut x, &dir.join(format!("{name}_home.png")));
    x.ui.get_by_label(&icons::with(icons::WORKSPACE, en.windows.top_workspace))
        .click();
    x.settle();

    // Settings dialog.
    x.ui.state_mut().open_settings();
    x.settle();
    x.wait_for("the settings dialog", |ui| {
        ui.query_by_label(en.settings.sm_save).is_some()
    });
    shot(&mut x, &dir.join(format!("{name}_settings.png")));
    x.ui.get_by_label(en.settings.sm_cancel).click();
    x.settle();

    // Model picker.
    let combo = egui::accesskit::Role::ComboBox;
    let has_trigger =
        x.ui.query_all_by_role_and_label(combo, "Fake model")
            .next()
            .is_some();
    if has_trigger {
        x.ui.get_by_role_and_label(combo, "Fake model").click();
        x.settle();
        x.wait_for("the model picker", |ui| {
            ui.query_all_by_label("Fake thinker").count() >= 1
        });
        shot(&mut x, &dir.join(format!("{name}_model_picker.png")));
        x.press(Modifiers::NONE, Key::Escape);
        x.settle();
    }

    // Teams dialog, with a new team open.
    let teams_new = icons::with(icons::PLUS, en.agents.teams_new);
    x.ui.get_by_label(icons::MENU).click();
    x.settle();
    x.ui.get_by_label(&icons::with(icons::MULTI, en.windows.menu_teams))
        .click();
    x.settle();
    x.wait_for("the teams dialog", |ui| {
        ui.query_by_label(&teams_new).is_some()
    });
    x.ui.get_by_label(&teams_new).click();
    x.settle();
    shot(&mut x, &dir.join(format!("{name}_teams.png")));
    if let Some(close) = x.ui.query_by_label(en.app.dialog_close) {
        close.click();
        x.settle();
    } else {
        x.press(Modifiers::NONE, Key::Escape);
        x.settle();
    }

    // About and Status dialogs.
    x.ui.state_mut().about_open = true;
    x.settle();
    shot(&mut x, &dir.join(format!("{name}_about.png")));
    x.ui.state_mut().about_open = false;
    x.ui.state_mut().status_open = true;
    x.settle();
    shot(&mut x, &dir.join(format!("{name}_status.png")));
    x.ui.state_mut().status_open = false;
    x.settle();

    // An open file context menu in the sidebar tree.
    let readme =
        x.ui.query_all_by_role_and_label(egui::accesskit::Role::TreeItem, "README.md")
            .next()
            .map(|row| row.rect().center());
    if let Some(at) = readme {
        x.right_click(at);
        let rename = icons::with(icons::RENAME, en.workspace.tree_rename);
        x.wait_for("the tree context menu", |ui| {
            ui.query_by_label(&rename).is_some()
        });
        shot(&mut x, &dir.join(format!("{name}_context_menu.png")));
        x.press(Modifiers::NONE, Key::Escape);
        x.settle();
    }

    // File editor with highlighted Rust.
    x.ui.state_mut().open_path(workspace.join("src/main.rs"));
    x.wait_for("the Rust editor", |ui| {
        ui.query_all_by_label("main.rs").count() >= 2
    });
    wait_frames(&mut x, 6);
    shot(&mut x, &dir.join(format!("{name}_editor.png")));
    x.press(Modifiers::COMMAND, Key::W);
    x.settle();

    // Diff window for the Edit tool call.
    set_chat(&mut x, chat_a_messages(session_id, &workspace));
    wait_frames(&mut x, 4);
    if let Some(vm) = x.ui.state_mut().sessions.values_mut().next() {
        vm.open_diff("edit-1");
    }
    x.wait_for("the diff modal", |ui| {
        ui.query_by_label_contains("Review File Changes").is_some()
    });
    wait_frames(&mut x, 3);
    shot(&mut x, &dir.join(format!("{name}_diff.png")));
    set_chat(&mut x, Vec::new());
    x.ui.state_mut().sessions.values_mut().next().unwrap().diff = None;
    x.settle();

    // Terminal window.
    x.ui.state_mut().open_terminal();
    x.wait_until("the terminal prompt", |x| {
        x.ui.state()
            .terminal_screens()
            .iter()
            .any(|(pid, screen)| pid.is_some() && !screen.is_empty())
    });
    x.type_text("printf 'Xade gallery terminal\\n'\n");
    x.wait_until("the terminal output", |x| {
        x.ui.state()
            .terminal_screens()
            .iter()
            .any(|(_, screen)| screen.contains("Xade gallery terminal"))
    });
    x.settle();
    shot(&mut x, &dir.join(format!("{name}_terminal.png")));
}

fn capture_hidpi(dir: &Path) {
    let en = xade::i18n::EN;
    let mut x = Xade::start_prepared_rendered_at_scale(
        &files(),
        [900.0, 1100.0],
        egui::Theme::Dark,
        r#"{"theme_mode":"dark","terminal_shell":"/bin/sh"}"#,
        2.0,
    );
    let workspace = x.ui.state().sessions.values().next().unwrap().cwd.clone();
    let session_id = x.ui.state().sessions.values().next().unwrap().session.id;
    ensure_cjk_font(&mut x, "dark");
    wait_frames(&mut x, 3);
    set_chat(&mut x, chat_a_messages(session_id, &workspace));
    x.wait_up_to(SHOT_WAIT, "the HiDPI gallery SVG to draw", |ui| {
        ui.query_all_by_label(en.chat.rich_zoom).count() >= 1
    });
    wait_frames(&mut x, 5);
    shot(&mut x, &dir.join("hidpi_chat.png"));
}

/// Writes the visual gallery screenshots described in `XADE_SHOT_DIR`; run by hand:
/// `XADE_SHOT_DIR=/tmp/shots cargo test -p xade --test e2e --locked -- --ignored ui_gallery_screenshot`
#[test]
#[ignore = "writes screenshots for a person to look at"]
fn ui_gallery_screenshot() {
    let Some(dir) = std::env::var_os("XADE_SHOT_DIR").map(PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    capture_theme(&dir, "dark", egui::Theme::Dark);
    capture_theme(&dir, "light", egui::Theme::Light);
    capture_hidpi(&dir);
}
