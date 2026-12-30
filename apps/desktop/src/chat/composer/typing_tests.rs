//! Typing several lines into the composer, frame by frame, as the session window lays it out:
//! in a bottom panel.

use super::test_support::vm;
use super::*;

/// What one frame drew for the input.
#[derive(Debug, Clone)]
struct Seen {
    /// Top of the input's text.
    text_top: f32,
    rows: usize,
}

fn type_lines(width: f32, lines: &[String]) -> Vec<Seen> {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let env = Env {
        presnap: None,
        member_checks: None,
        workspace_last_edit: None,
        app_started_at: time::OffsetDateTime::UNIX_EPOCH,
        checks_loading: false,
        bridge: &crate::app::Bridge::for_test(),
        take_local_prints: false,
        cmd_tx: &tx,
        providers: &[],
        fork_targets: &[],
        send_mode: crate::settings::config::SendMode::Queue,
        send_on_enter: false,
        break_all: true,
        ide_context: None,
        focused: true,
        media: &Default::default(),
    };
    let mut v = vm(String::new());
    v.focus_input = true;
    let mut seen = Vec::new();
    let mut time = 0.0;
    let mut frame = |v: &mut SessionVm, events: Vec<egui::Event>| {
        time += 1.0 / 60.0;
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 600.0),
            )),
            time: Some(time),
            events,
            ..Default::default()
        };
        let mut panel_h = 0.0;
        let out = ctx.run_ui(raw, |ui| {
            let r = egui::Panel::bottom("composer")
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::new().inner_margin(egui::Margin::same(8)))
                .show(ui, |ui| {
                    show(ui, v, &env);
                });
            panel_h = r.response.rect.height();
            let text = v.input.clone();
            let mut found = None;
            ui.ctx().graphics(|g| {
                if let Some(list) = g.get(ui.layer_id()) {
                    for c in list.all_entries() {
                        if let egui::Shape::Text(t) = &c.shape {
                            if t.galley.text() == text && !text.is_empty() {
                                found = Some((t.pos.y, t.galley.rows.len()));
                            }
                        }
                    }
                }
            });
            if let Some((top, rows)) = found.filter(|_| !ui.ctx().will_discard()) {
                seen.push(Seen {
                    text_top: top,
                    rows,
                });
            }
        });
        out.drop_without_applying_deltas();
    };
    for _ in 0..4 {
        frame(&mut v, vec![]);
    }
    for (i, line) in lines.iter().enumerate() {
        let mut chars: Vec<egui::Event> = line
            .chars()
            .map(|c| egui::Event::Text(c.to_string()))
            .collect();
        if i + 1 < lines.len() {
            chars.push(egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
        for event in chars {
            frame(&mut v, vec![event]);
            // The frame egui asks for after an edit.
            frame(&mut v, vec![]);
            frame(&mut v, vec![]);
        }
    }
    seen
}

/// Typing 12 lines, some wrapping, grows the box from 2 rows to its 10-row limit and then
/// scrolls inside it. No frame of that may differ from the one before it, as the first line
/// jumped for a frame whenever a row was added.
#[test]
fn typing_many_lines_never_moves_the_box_between_frames() {
    let lengths = [3usize, 40, 70, 90, 110, 5, 80, 85, 95, 60, 100, 30];
    for width in [500.0, 700.0, 900.0] {
        let lines: Vec<String> = lengths
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let word = ["alpha", "bravo", "charlie", "delta"][i % 4];
                word.repeat(*n / word.len() + 1).chars().take(*n).collect()
            })
            .collect();
        let seen = type_lines(width, &lines);
        assert!(seen.iter().any(|s| s.rows > 10), "never scrolled");
        let moves: Vec<_> = seen
            .windows(2)
            .filter(|p| (p[0].text_top - p[1].text_top).abs() > 0.5 && p[0].rows == p[1].rows)
            .collect();
        assert!(moves.is_empty(), "width {width}: {moves:?}");
    }
}
