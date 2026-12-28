//! The `#` file-mention popup and inserting `#path` mentions into the input.

use std::path::{Path, PathBuf};

use super::notes::set_attach_note;
use super::ComposerOut;
use crate::app::SessionVm;
use crate::chat::{attach, mention};
use crate::settings::theme;
use egui::{Key, Modifiers, RichText};

/// A `#` mention being typed at the cursor, while the popup is showing.
pub(crate) struct Typing {
    start: usize,
    cursor: usize,
}

/// Decides whether the `#` popup is open this frame and handles its keys (Up/Down, Enter or
/// Tab to pick, Esc to dismiss) before the text box sees them.
pub(super) fn mention_popup_start(
    ui: &egui::Ui,
    vm: &mut SessionVm,
    input_id: egui::Id,
    focused: bool,
    out: &mut ComposerOut,
) -> Option<Typing> {
    start_for(
        ui,
        &mut vm.input,
        &mut vm.mention,
        input_id,
        focused,
        &mut out.index,
    )
}

pub(crate) fn start_for(
    ui: &egui::Ui,
    input: &mut String,
    mention: &mut mention::MentionState,
    input_id: egui::Id,
    focused: bool,
    needs_index: &mut bool,
) -> Option<Typing> {
    let ctx = ui.ctx();
    let input_changed = mention
        .last_input
        .as_deref()
        .is_some_and(|prev| prev != input.as_str());
    mention.last_input = Some(input.clone());
    let cursor = egui::TextEdit::load_state(ctx, input_id)
        .and_then(|s| s.cursor.char_range())
        .map(|r| r.primary.index.0);
    let pointer = ui.input(|i| i.pointer.latest_pos());
    let on_popup = mention
        .popup_rect
        .zip(pointer)
        .is_some_and(|(r, p)| r.contains(p));
    let found = cursor
        .filter(|_| focused || on_popup)
        .and_then(|c| mention::active(input, c).map(|a| (a, c)));
    let Some((active, cursor)) = found else {
        mention.dismissed = None;
        mention.popup_rect = None;
        mention.open_start = None;
        return None;
    };
    if mention.dismissed == Some(active.start) {
        mention.popup_rect = None;
        mention.open_start = None;
        return None;
    }
    if !input_changed && mention.open_start != Some(active.start) {
        mention.popup_rect = None;
        mention.open_start = None;
        return None;
    }
    if mention.needs_index() {
        *needs_index = true;
    }
    mention.update(&active.query);
    let (esc, up, down, accept) = ui.input_mut(|i| {
        let none = Modifiers::NONE;
        let esc = i.consume_key(none, Key::Escape);
        let has = !mention.matches.is_empty();
        (
            esc,
            has && i.consume_key(none, Key::ArrowUp),
            has && i.consume_key(none, Key::ArrowDown),
            has && (i.consume_key(none, Key::Enter) || i.consume_key(none, Key::Tab)),
        )
    });
    if esc {
        mention.dismissed = Some(active.start);
        mention.popup_rect = None;
        mention.open_start = None;
        return None;
    }
    if up {
        mention.step(false);
    }
    if down {
        mention.step(true);
    }
    let typing = Typing {
        start: active.start,
        cursor,
    };
    if accept {
        let picked = mention.selected;
        accept_mention_for(ctx, input, mention, input_id, &typing, picked);
        mention.popup_rect = None;
        mention.open_start = None;
        return None;
    }
    mention.open_start = Some(active.start);
    Some(typing)
}

/// Replaces the typed `#query` with the `idx`-th match and puts the cursor after it.
fn accept_mention_for(
    ctx: &egui::Context,
    input: &mut String,
    mention: &mention::MentionState,
    input_id: egui::Id,
    typing: &Typing,
    idx: usize,
) {
    let Some(path) = mention.matches.get(idx).cloned() else {
        return;
    };
    let (text, cursor) = mention::apply(input, typing.start, typing.cursor, &path);
    *input = text;
    let mut state = egui::TextEdit::load_state(ctx, input_id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new(cursor),
        )));
    state.store(ctx, input_id);
    ctx.memory_mut(|m| m.request_focus(input_id));
}

/// Draws the popup above the input box; a click picks a row.
pub(super) fn mention_popup_show(
    ui: &egui::Ui,
    vm: &mut SessionVm,
    input_id: egui::Id,
    input_box: egui::Rect,
    typing: Option<Typing>,
) {
    show_for(
        ui,
        egui::Id::unique(("mention_popup", vm.session.id)),
        &mut vm.input,
        &mut vm.mention,
        input_id,
        input_box,
        typing,
    );
}

pub(crate) fn show_for(
    ui: &egui::Ui,
    popup_id: egui::Id,
    input: &mut String,
    mention: &mut mention::MentionState,
    input_id: egui::Id,
    input_box: egui::Rect,
    typing: Option<Typing>,
) {
    let Some(typing) = typing else {
        return;
    };
    let ctx = ui.ctx().clone();
    let width = input_box.width().min(560.0);
    let mut clicked = None;
    let area = egui::Area::new(popup_id)
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::LEFT_BOTTOM)
        .fixed_pos(input_box.left_top() - egui::vec2(0.0, 4.0))
        .show(&ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(width - 16.0);
                if mention.matches.is_empty() {
                    let msg = if matches!(mention.files, mention::Files::Ready { .. }) {
                        crate::i18n::t().chat.mention_none
                    } else {
                        crate::i18n::t().chat.mention_listing
                    };
                    ui.label(RichText::new(msg).small().color(theme::text_muted()));
                }
                for (i, path) in mention.matches.iter().enumerate() {
                    let row = egui::Button::selectable(i == mention.selected, path)
                        .truncate()
                        .min_size(egui::vec2(ui.available_width(), 0.0));
                    if ui.add(row).clicked() {
                        clicked = Some(i);
                    }
                }
            });
        });
    mention.popup_rect = Some(area.response.rect);
    if let Some(i) = clicked {
        accept_mention_for(&ctx, input, mention, input_id, &typing, i);
        mention.popup_rect = None;
    }
}

/// `#path` in the input (converted to `@path` for the provider prompt): relative to the session
/// folder when inside it, quoted when the path has whitespace.
fn mention(cwd: &Path, path: &Path) -> String {
    mention::token(&path.strip_prefix(cwd).unwrap_or(path).to_string_lossy())
}

/// Appends a mention per path to `input`, separated by spaces. Returns a notice naming the paths
/// that could not be found.
pub fn append_mentions(input: &mut String, cwd: &Path, paths: &[PathBuf]) -> Option<String> {
    let mut rejected = Vec::new();
    for path in paths {
        // Only a look at its metadata: the CLI does any reading.
        if std::fs::metadata(path).is_err() {
            rejected.push(path.clone());
            continue;
        }
        if !input.is_empty() && !input.ends_with(char::is_whitespace) {
            input.push(' ');
        }
        input.push_str(&mention(cwd, path));
        input.push(' ');
    }
    (!rejected.is_empty()).then(|| attach::rejected_message(&rejected))
}

/// `append_mentions` on a session's input, with the notice shown above it.
pub fn insert_mentions(vm: &mut SessionVm, paths: &[PathBuf]) {
    if let Some(msg) = append_mentions(&mut vm.input, &vm.cwd, paths) {
        set_attach_note(vm, msg);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::chat::composer::test_support::{frame, press, vm};

    #[test]
    fn mentions_are_relative_inside_the_folder_and_quoted_with_spaces() {
        let cwd = Path::new("/p");
        assert_eq!(mention(cwd, Path::new("/p/src/a.rs")), "#src/a.rs");
        assert_eq!(
            mention(cwd, Path::new("/elsewhere/b.txt")),
            "#/elsewhere/b.txt"
        );
        assert_eq!(
            mention(cwd, Path::new("/p/my notes.txt")),
            "#\"my notes.txt\""
        );
    }

    #[test]
    fn inserted_mentions_are_space_separated_and_keep_the_typed_text() {
        let dir = std::env::temp_dir().join(format!("xade-ins-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["a.rs", "b c.rs", "d.rs"] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        let mut v = vm("look at".into());
        v.cwd = dir.clone();
        insert_mentions(&mut v, &[dir.join("a.rs"), dir.join("b c.rs")]);
        assert!(v.attach_note.is_none());
        assert_eq!(v.input, "look at #a.rs #\"b c.rs\" ");
        insert_mentions(&mut v, &[dir.join("d.rs")]);
        assert_eq!(v.input, "look at #a.rs #\"b c.rs\" #d.rs ");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn any_size_and_type_attaches_and_only_missing_files_are_refused() {
        let dir = std::env::temp_dir().join(format!("xade-ins-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // Sparse: 200 MB of zeros that takes no disk space.
        std::fs::File::create(dir.join("clip.mov"))
            .and_then(|f| f.set_len(200 * 1024 * 1024))
            .unwrap();
        let mut v = vm(String::new());
        v.cwd = dir.clone();
        insert_mentions(&mut v, &[dir.join("clip.mov"), dir.join("gone.txt")]);
        assert_eq!(v.input, "#clip.mov ");
        let (note, _) = v.attach_note.clone().unwrap();
        assert!(note.ends_with("gone.txt"), "{note}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn typing_at_opens_the_popup_and_enter_inserts_the_file() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut v = vm(String::new());
        v.mention
            .set_files(vec!["README.md".into(), "src/main.rs".into()]);
        frame(&ctx, &mut v, vec![], true);
        frame(&ctx, &mut v, vec![egui::Event::Text("#ma".into())], false);
        let out = frame(&ctx, &mut v, vec![], false);
        assert!(!out.index, "the list is already loaded");
        assert_eq!(v.input, "#ma");
        assert_eq!(v.mention.matches, ["src/main.rs"]);
        assert!(v.mention.popup_rect.is_some(), "popup drawn");

        // Enter picks the row and does not add a newline.
        frame(&ctx, &mut v, vec![press(egui::Key::Enter)], false);
        assert_eq!(v.input, "#src/main.rs ");
        assert!(v.mention.popup_rect.is_none());

        // Typing on continues after the inserted mention.
        frame(&ctx, &mut v, vec![egui::Event::Text("ok".into())], false);
        assert_eq!(v.input, "#src/main.rs ok");
    }

    #[test]
    fn escape_dismisses_the_popup_until_a_new_mention_starts() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut v = vm(String::new());
        v.mention.set_files(vec!["src/main.rs".into()]);
        frame(&ctx, &mut v, vec![], true);
        frame(&ctx, &mut v, vec![egui::Event::Text("#m".into())], false);
        frame(&ctx, &mut v, vec![], false);
        assert!(v.mention.popup_rect.is_some());
        frame(&ctx, &mut v, vec![press(egui::Key::Escape)], false);
        frame(&ctx, &mut v, vec![], false);
        assert!(v.mention.popup_rect.is_none());
        assert_eq!(v.input, "#m");
    }

    #[test]
    fn moving_the_cursor_into_an_existing_mention_does_not_open_the_popup() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut v = vm("see #src/main.rs ok".into());
        v.mention.set_files(vec!["src/main.rs".into()]);
        frame(&ctx, &mut v, vec![], true);
        frame(&ctx, &mut v, vec![press(egui::Key::End)], false);
        // Move left over " ok" so the cursor sits at the end of the `#path` token.
        for _ in 0..3 {
            frame(&ctx, &mut v, vec![press(egui::Key::ArrowLeft)], false);
        }
        let out = frame(&ctx, &mut v, vec![], false);
        assert!(
            v.mention.popup_rect.is_none(),
            "cursor move opened the popup"
        );
        assert!(!out.index);
        assert_eq!(v.input, "see #src/main.rs ok");
    }

    #[test]
    fn typing_an_at_query_opens_the_popup() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut v = vm(String::new());
        v.mention.set_files(vec!["ab.rs".into()]);
        frame(&ctx, &mut v, vec![], true);
        frame(&ctx, &mut v, vec![egui::Event::Text("#ab".into())], false);
        frame(&ctx, &mut v, vec![], false);
        assert!(v.mention.popup_rect.is_some());
        assert_eq!(v.mention.matches, ["ab.rs"]);
    }

    #[test]
    fn an_unloaded_list_is_requested_when_the_popup_opens() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut v = vm(String::new());
        frame(&ctx, &mut v, vec![], true);
        frame(&ctx, &mut v, vec![egui::Event::Text("#".into())], false);
        let out = frame(&ctx, &mut v, vec![], false);
        assert!(out.index);
    }
}
