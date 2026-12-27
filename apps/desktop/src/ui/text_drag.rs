//! Lets a drag beside chat text select it. egui selects only while the pointer is exactly on the
//! letters: a drag begun in the margin did nothing, and one that left a line stopped short of its
//! end. Pointer input is moved to the nearest text before egui sees it.

use egui::text_selection::LabelSelectionState;
use egui::{Event, Id, LayerId, Modifiers, PointerButton, Pos2, Rect, Sense};

/// The areas of selectable text drawn in the last pass.
const AREAS: &str = "xade_text_drag_areas";

#[derive(Clone)]
struct Area {
    layer: LayerId,
    rect: Rect,
    /// The visible lines of selectable labels, one rect per label; read while the button is down.
    rows: Vec<Rect>,
}

/// Selectable labels were drawn at `rect`: a drag in its blank space selects the nearest ones.
pub fn area(ui: &egui::Ui, rect: Rect) {
    let layer = ui.layer_id();
    let rows = if ui.input(|i| i.pointer.primary_down()) {
        rows(ui, rect)
    } else {
        Vec::new()
    };
    ui.data_mut(|d| {
        d.get_temp_mut_or_default::<Vec<Area>>(Id::unique(AREAS))
            .push(Area { layer, rect, rows });
    });
}

/// Whether a label on the ui's layer shows highlighted text. egui also reports a selection that
/// holds nothing, and copies the whole label for it.
pub fn shows_selection(ui: &egui::Ui) -> bool {
    let highlight = ui.visuals().selection.bg_fill;
    ui.ctx().graphics(|g| {
        g.get(ui.layer_id()).is_some_and(|list| {
            list.all_entries().any(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => text.galley.rows.iter().any(|row| {
                    // egui adds the highlight's four corners last.
                    let corners = &row.visuals.mesh.vertices;
                    corners.last().is_some_and(|v| v.color == highlight)
                }),
                _ => false,
            })
        })
    })
}

/// Whether `id` is a text box: it selects its own text.
pub(crate) fn is_text_box(ctx: &egui::Context, id: Id) -> bool {
    egui::TextEdit::load_state(ctx, id).is_some()
}

/// The rects of selectable label widgets on `layer`, leaving out `TextEdit`s (text boxes and
/// code blocks), which select their own text.
pub(crate) fn selectable_labels(ctx: &egui::Context, layer: LayerId) -> Vec<Rect> {
    let mut labels: Vec<(Id, Rect)> = ctx.viewport(|v| {
        v.this_pass
            .widgets
            .get_layer(layer)
            .filter(|w| w.sense.contains(Sense::CLICK | Sense::DRAG))
            .filter(|w| w.interact_rect.is_positive())
            .map(|w| (w.id, w.interact_rect))
            .collect()
    });
    labels.retain(|(id, _)| !is_text_box(ctx, *id));
    labels.into_iter().map(|(_, rect)| rect).collect()
}

/// Whether `shape` is text drawn by one of the selectable labels at `labels`.
pub(crate) fn is_selectable_label(shape: &egui::Shape, labels: &[Rect]) -> bool {
    let egui::Shape::Text(text) = shape else {
        return false;
    };
    text.galley
        .rows
        .iter()
        .filter(|r| !r.glyphs.is_empty())
        .map(|row| {
            row.rect_without_leading_space()
                .translate(text.pos.to_vec2())
        })
        .any(|row| row.is_positive() && labels.iter().any(|l| l.contains(row.center())))
}

/// Every line of text drawn inside `rect` that belongs to a selectable label.
fn rows(ui: &egui::Ui, rect: Rect) -> Vec<Rect> {
    let ctx = ui.ctx();
    let layer = ui.layer_id();
    let labels = selectable_labels(ctx, layer);
    if labels.is_empty() {
        return Vec::new();
    }
    let mut rows = Vec::new();
    ctx.graphics(|g| {
        let Some(list) = g.get(layer) else {
            return;
        };
        for clipped in list.all_entries() {
            let egui::Shape::Text(text) = &clipped.shape else {
                continue;
            };
            for row in text.galley.rows.iter().filter(|r| !r.glyphs.is_empty()) {
                let row = row
                    .rect_without_leading_space()
                    .translate(text.pos.to_vec2())
                    .intersect(clipped.clip_rect)
                    .intersect(rect);
                if row.is_positive() && labels.iter().any(|l| l.contains(row.center())) {
                    rows.push(row);
                }
            }
        }
    });
    rows
}

/// The point on text nearest to `pos`: on the nearest line, then along it.
fn nearest(rows: &[Rect], pos: Pos2) -> Option<Pos2> {
    let away = |range: egui::Rangef, at: f32| (range.min - at).max(at - range.max).max(0.0);
    let closest = |rows: &mut dyn Iterator<Item = &Rect>, by: &dyn Fn(&Rect) -> f32| {
        rows.min_by(|a, b| by(a).total_cmp(&by(b))).copied()
    };
    let line = closest(&mut rows.iter(), &|r| away(r.y_range(), pos.y))?
        .center()
        .y;
    let row = closest(
        &mut rows.iter().filter(|r| r.y_range().contains(line)),
        &|r| away(r.x_range(), pos.x),
    )?;
    // Just inside, so egui finds the label there.
    let inside = row.shrink2((row.size() / 2.0).min(egui::vec2(0.5, 0.5)));
    Some(inside.clamp(pos))
}

#[derive(Clone, Copy)]
enum Stage {
    /// The button went down here, on nothing: still a plain click until it moves.
    Blank(Pos2),
    /// Text is being selected. `moved_press`: the press egui knows of is not where it happened.
    Selecting { moved_press: bool },
}

#[derive(Default)]
pub struct TextDrag {
    /// The drag under way, in the area (layer and rect) it began in.
    drag: Option<(LayerId, Rect, Stage)>,
    /// Pointer events held back: egui needs a pass with the pointer at the start of the selection.
    held: Vec<Event>,
}

impl TextDrag {
    /// What a press at `pos` begins.
    fn begin(
        ctx: &egui::Context,
        areas: &[Area],
        pos: Pos2,
        modifiers: Modifiers,
    ) -> Option<(LayerId, Rect, Stage)> {
        let layer = ctx.layer_id_at(pos)?;
        let area = areas
            .iter()
            .find(|a| a.layer == layer && a.rect.contains(pos))?;
        // What the press would land on; the window around the area senses clicks too.
        let under = ctx.viewport(|v| {
            v.this_pass
                .widgets
                .get_layer(layer)
                .filter(|w| w.sense.interactive() && w.interact_rect.contains(pos))
                .filter(|w| !w.interact_rect.contains_rect(area.rect))
                .last()
                .map(|w| (w.id, w.sense))
        });
        let stage = match under {
            None if modifiers.shift => return None,
            None => Stage::Blank(pos),
            Some((id, sense))
                if sense.contains(Sense::CLICK | Sense::DRAG) && !is_text_box(ctx, id) =>
            {
                Stage::Selecting { moved_press: false }
            }
            Some(_) => return None,
        };
        Some((layer, area.rect, stage))
    }
}

impl egui::Plugin for TextDrag {
    fn debug_name(&self) -> &'static str {
        "XadeTextDrag"
    }

    fn input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        let areas = ctx
            .data_mut(|d| d.remove_temp::<Vec<Area>>(Id::unique(AREAS)))
            .unwrap_or_default();
        let held = std::mem::take(&mut self.held);
        if held.is_empty() && input.events.is_empty() {
            return;
        }
        let slop = ctx.options(|o| o.input_options.max_click_dist);
        let selecting = ctx.plugin::<LabelSelectionState>().lock().has_selection();
        // The place on text `pos` stands for. Above and below the area egui scrolls by itself.
        let snap = |layer: LayerId, rect: Rect, pos: Pos2| {
            let area = areas.iter().find(|a| a.layer == layer && a.rect == rect);
            area.filter(|_| selecting && rect.y_range().contains(pos.y))
                .and_then(|a| nearest(&a.rows, pos))
                .unwrap_or(pos)
        };
        let events = std::mem::take(&mut input.events);
        for event in held.into_iter().chain(events) {
            if !self.held.is_empty()
                && matches!(event, Event::PointerMoved(_) | Event::PointerButton { .. })
            {
                self.held.push(event);
                continue;
            }
            match event {
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers,
                } => {
                    self.drag = Self::begin(ctx, &areas, pos, modifiers);
                    input.events.push(event);
                }
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers,
                } => {
                    let mut pos = pos;
                    if let Some((layer, rect, Stage::Selecting { moved_press })) = self.drag.take()
                    {
                        pos = snap(layer, rect, pos);
                        if moved_press {
                            // Never a click on what the press was moved to, such as a link.
                            let far = pos + egui::Vec2::splat(slop * 100.0);
                            input.events.push(Event::PointerMoved(far));
                            input.events.push(Event::PointerMoved(pos));
                        }
                    }
                    input.events.push(Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: false,
                        modifiers,
                    });
                }
                Event::PointerMoved(pos) => match self.drag {
                    Some((layer, rect, Stage::Blank(from))) if from.distance(pos) > slop => {
                        let start = areas
                            .iter()
                            .find(|a| a.layer == layer && a.rect == rect)
                            .and_then(|a| nearest(&a.rows, from))
                            .filter(|_| ctx.dragged_id().is_none());
                        let Some(start) = start else {
                            self.drag = None;
                            input.events.push(event);
                            continue;
                        };
                        self.drag = Some((layer, rect, Stage::Selecting { moved_press: true }));
                        self.held.push(event);
                        input.events.push(Event::PointerButton {
                            pos: start,
                            button: PointerButton::Primary,
                            pressed: true,
                            modifiers: Modifiers::NONE,
                        });
                        ctx.request_repaint();
                    }
                    Some((layer, rect, Stage::Selecting { .. })) => {
                        input
                            .events
                            .push(Event::PointerMoved(snap(layer, rect, pos)));
                    }
                    _ => input.events.push(event),
                },
                event => input.events.push(event),
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::chat::rich::markdown::{markdown, new_cache};
    use egui::{pos2, vec2, OutputCommand};

    const TEXT: &str = "First line here\n\n[linked](https://x.y) words\n\n- an item\n\nLast one";

    struct Chat {
        ctx: egui::Context,
        cache: egui_commonmark::CommonMarkCache,
        commands: Vec<OutputCommand>,
        lines: Vec<(String, Rect)>,
        text: String,
        show_button: bool,
        focus_button: bool,
    }

    impl Chat {
        fn new() -> Self {
            Self::with_text(TEXT)
        }

        fn with_text(text: &str) -> Self {
            let ctx = egui::Context::default();
            crate::settings::theme::apply(&ctx);
            ctx.add_plugin(TextDrag::default());
            ctx.add_plugin(crate::ui::selection_menu::SelectionWatcher::default());
            let mut chat = Self {
                ctx,
                cache: new_cache(),
                commands: Vec::new(),
                lines: Vec::new(),
                text: text.into(),
                show_button: false,
                focus_button: false,
            };
            chat.frame(vec![]);
            chat.frame(vec![]);
            chat
        }

        /// One frame of a window whose text has a 60 point margin.
        fn frame(&mut self, events: Vec<Event>) {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(700.0, 500.0))),
                events,
                ..Default::default()
            };
            let cache = &mut self.cache;
            let text = self.text.as_str();
            let show_button = self.show_button;
            let focus_button = std::mem::take(&mut self.focus_button);
            let mut out = self.ctx.run_ui(input, |ui| {
                egui::Window::new("chat")
                    .title_bar(false)
                    .movable(false)
                    .fade_in(false)
                    .fixed_rect(Rect::from_min_size(pos2(20.0, 20.0), vec2(600.0, 400.0)))
                    .show(ui.ctx(), |ui| {
                        let rect = ui.max_rect();
                        egui::Frame::new()
                            .inner_margin(60)
                            .show(ui, |ui| markdown(ui, cache, 1, text));
                        if show_button {
                            let response = ui.button("focusable button");
                            if focus_button {
                                response.request_focus();
                            }
                        }
                        ui.allocate_space(ui.available_size());
                        crate::ui::selection_menu::transcript(ui, rect);
                    });
            });
            self.lines = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) if !t.galley.text().trim().is_empty() => Some((
                        t.galley.text().to_owned(),
                        t.galley.rows[0]
                            .rect_without_leading_space()
                            .translate(t.pos.to_vec2()),
                    )),
                    _ => None,
                })
                .collect();
            self.commands.append(&mut out.platform_output.commands);
            out.drop_without_applying_deltas();
        }

        fn line(&self, text: &str) -> Rect {
            self.lines.iter().find(|l| l.0.contains(text)).unwrap().1
        }

        fn button(&mut self, pos: Pos2, pressed: bool) {
            self.frame(vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }

        /// What is copied after dragging from `from` to `to`.
        fn drag(&mut self, from: Pos2, to: Pos2) -> Option<String> {
            self.frame(vec![Event::PointerMoved(from)]);
            self.button(from, true);
            for step in 1..=8 {
                let at = from + (to - from) * (step as f32 / 8.0);
                self.frame(vec![Event::PointerMoved(at)]);
            }
            self.button(to, false);
            self.commands.clear();
            self.frame(vec![Event::Copy]);
            self.copied()
        }

        fn copied(&self) -> Option<String> {
            self.commands.iter().find_map(|c| match c {
                OutputCommand::CopyText(text) => Some(text.clone()),
                _ => None,
            })
        }

        fn opened_a_link(&self) -> bool {
            self.commands
                .iter()
                .any(|c| matches!(c, OutputCommand::OpenUrl(_)))
        }
    }

    #[test]
    fn a_drag_from_the_margin_starts_at_the_first_letter() {
        let mut chat = Chat::new();
        let line = chat.line("First");
        for margin in [2.0, 8.0, 40.0] {
            let from = line.left_center() - vec2(margin, 0.0);
            let copied = chat.drag(from, line.center()).unwrap();
            assert!(
                copied.starts_with("First") && copied.len() < "First line here".len(),
                "{copied:?} from {margin} away"
            );
        }
    }

    #[test]
    fn a_drag_past_the_end_of_a_line_takes_its_last_letter() {
        let mut chat = Chat::new();
        let line = chat.line("First");
        let past = line.right_center() + vec2(80.0, 0.0);
        let copied = chat.drag(line.center(), past).unwrap();
        assert!(
            copied.ends_with("here") && !copied.starts_with("First"),
            "{copied:?}"
        );
        // And backwards, begun in the blank after the line.
        let copied = chat.drag(past, line.center()).unwrap();
        assert!(
            copied.ends_with("here") && !copied.starts_with("First"),
            "{copied:?}"
        );
        // From margin to margin: all of it.
        let from = line.left_center() - vec2(30.0, 0.0);
        assert_eq!(chat.drag(from, past).unwrap(), "First line here");
    }

    #[test]
    fn a_drag_between_margins_takes_every_line_on_the_way() {
        let mut chat = Chat::new();
        let from = chat.line("First").left_center() - vec2(30.0, 0.0);
        let to = chat.line("Last").right_center() + vec2(90.0, 0.0);
        for (from, to) in [(from, to), (to, from)] {
            let copied = chat.drag(from, to).unwrap();
            assert!(copied.starts_with("First line here"), "{copied:?}");
            assert!(
                copied.contains("linked") && copied.contains("an item"),
                "{copied:?}"
            );
            assert!(copied.trim_end().ends_with("Last one"), "{copied:?}");
        }
    }

    #[test]
    fn a_release_in_the_same_frame_as_the_first_move_still_selects() {
        let mut chat = Chat::new();
        let line = chat.line("First");
        let from = line.left_center() - vec2(30.0, 0.0);
        let to = line.right_center() + vec2(30.0, 0.0);
        chat.frame(vec![Event::PointerMoved(from)]);
        chat.button(from, true);
        chat.frame(vec![
            Event::PointerMoved(to),
            Event::PointerButton {
                pos: to,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ]);
        chat.frame(vec![]);
        assert!(!chat.ctx.input(|i| i.pointer.any_down()));
        chat.frame(vec![Event::Copy]);
        assert_eq!(chat.copied().as_deref(), Some("First line here"));
    }

    #[test]
    fn a_press_beside_a_link_never_opens_it() {
        let mut chat = Chat::new();
        let link = chat.line("linked");
        let beside = link.left_center() - vec2(20.0, 0.0);
        chat.commands.clear();
        chat.frame(vec![Event::PointerMoved(beside)]);
        chat.button(beside, true);
        chat.button(beside, false);
        assert!(!chat.opened_a_link(), "a click beside it");
        let selection = chat.ctx.plugin::<LabelSelectionState>();
        assert!(!selection.lock().has_selection(), "a click selects nothing");

        chat.button(beside, true);
        for x in [9.0, 12.0] {
            chat.frame(vec![Event::PointerMoved(beside + vec2(x, 0.0))]);
        }
        chat.button(beside + vec2(12.0, 0.0), false);
        assert!(!chat.opened_a_link(), "a short drag that ends beside it");

        // The link itself still opens.
        chat.frame(vec![Event::PointerMoved(link.center())]);
        chat.button(link.center(), true);
        chat.button(link.center(), false);
        assert!(chat.opened_a_link());
    }

    #[test]
    fn the_nearest_text_is_on_the_nearest_line() {
        let row = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(pos2(x, y), vec2(w, h));
        // A taller piece (inline code) in the first line must not win below the line's end.
        let rows = [
            row(0.0, 0.0, 50.0, 16.0),
            row(50.0, 0.0, 20.0, 18.0),
            row(70.0, 0.0, 50.0, 16.0),
            row(0.0, 40.0, 30.0, 16.0),
        ];
        assert_eq!(nearest(&rows, pos2(300.0, 20.0)), Some(pos2(119.5, 15.5)));
        assert_eq!(nearest(&rows, pos2(-9.0, 8.0)), Some(pos2(0.5, 8.0)));
        assert_eq!(nearest(&rows, pos2(300.0, 45.0)), Some(pos2(29.5, 45.0)));
        assert_eq!(nearest(&[], pos2(0.0, 0.0)), None);
    }
    impl Chat {
        fn drag_all(&mut self) -> Option<String> {
            let first = self.lines.first().unwrap().1;
            let last = self.lines.last().unwrap().1;
            let from = first.left_center() - vec2(30.0, 0.0);
            let to = last.right_center() + vec2(30.0, 0.0);
            self.drag(from, to)
        }
    }

    #[test]
    fn a_drag_ending_at_a_bold_labels_first_edge_leaves_it_out() {
        let mut chat = Chat::with_text("alpha **beta** gamma");
        let alpha = chat.line("alpha");
        let beta = chat.line("beta");
        let y = alpha.center().y;
        let start = pos2(alpha.left() + 2.0, y);
        let edge = pos2(beta.left(), y);
        for (from, to) in [(start, edge), (edge, start)] {
            let copied = chat.drag(from, to).unwrap();
            assert!(copied.contains("alpha"), "{copied:?}");
            assert!(!copied.contains("beta"), "{copied:?}");
        }
    }

    #[test]
    fn a_drag_starting_at_the_previous_labels_last_edge_leaves_it_out() {
        let mut chat = Chat::with_text("alpha **beta** gamma");
        let alpha = chat.line("alpha");
        let beta = chat.line("beta");
        let y = alpha.center().y;
        let edge = pos2(alpha.right(), y);
        let end = pos2(beta.right(), y);
        for (from, to) in [(edge, end), (end, edge)] {
            let copied = chat.drag(from, to).unwrap();
            assert!(!copied.contains("alpha"), "{copied:?}");
            assert!(copied.contains("beta"), "{copied:?}");
        }
    }

    #[test]
    fn copying_inline_markdown_joins_spans_without_spurious_spaces() {
        let mut chat = Chat::with_text("call (`run`) on foo**bar**baz/`x`");
        assert_eq!(
            chat.drag_all().as_deref(),
            Some("call (run) on foobarbaz/x")
        );
    }

    #[test]
    fn a_wrapped_bold_span_adds_no_newline_or_space() {
        let text = "intro **this bold phrase is long enough to wrap onto the next line of the window and keep going even further across it** outro";
        let mut chat = Chat::with_text(text);
        let expected = "intro this bold phrase is long enough to wrap onto the next line of the window and keep going even further across it outro";
        assert_eq!(chat.drag_all().as_deref(), Some(expected));
    }

    #[test]
    fn copying_a_multi_block_message_keeps_blocks_and_table_cells() {
        let text = "First paragraph here.\n\nSecond paragraph with **bold** text.\n\n- item one\n- item two\n- list item with quote\n\n  > quoted line\n\n| A | B |\n|---|---|\n| one | two |";
        let mut chat = Chat::with_text(text);
        let expected = "First paragraph here.\n\nSecond paragraph with bold text.\n\nitem one\nitem two\nlist item with quote\nquoted line\n\nA B\n\none two";
        assert_eq!(chat.drag_all().as_deref(), Some(expected));
    }

    #[test]
    fn accents_emoji_and_combining_marks_copy_exactly() {
        for (text, expected) in [
            ("Café **naïve** 🚀 résumé", "Café naïve 🚀 résumé"),
            ("e\u{301} **a\u{301}b** x", "e\u{301} a\u{301}b x"),
        ] {
            let mut chat = Chat::with_text(text);
            assert_eq!(chat.drag_all().as_deref(), Some(expected), "{text}");
        }
        let mut chat = Chat::with_text("Café **naïve** 🚀 résumé");
        let cafe = chat.line("Café");
        let naive = chat.line("naïve");
        let from = cafe.left_center() - vec2(30.0, 0.0);
        let to = pos2(naive.right(), cafe.center().y);
        assert_eq!(chat.drag(from, to).as_deref(), Some("Café naïve"));

        let mut chat = Chat::with_text("e\u{301} **a\u{301}b** x");
        let bold = chat.line("a\u{301}b");
        let from = pos2(bold.left(), bold.center().y);
        let to = pos2(bold.right(), bold.center().y);
        assert_eq!(chat.drag(from, to).as_deref(), Some("a\u{301}b"));
    }

    #[test]
    fn a_plain_click_then_copy_copies_nothing() {
        let mut chat = Chat::with_text("alpha **beta** gamma");
        let line = chat.line("alpha");
        chat.frame(vec![Event::PointerMoved(line.center())]);
        chat.button(line.center(), true);
        chat.button(line.center(), false);
        chat.commands.clear();
        chat.frame(vec![Event::Copy]);
        assert_eq!(chat.copied(), None);
    }

    #[test]
    fn a_focused_button_does_not_keep_the_plain_click_copy() {
        let mut chat = Chat::with_text("alpha **beta** gamma");
        let line = chat.line("alpha");
        chat.frame(vec![Event::PointerMoved(line.center())]);
        chat.button(line.center(), true);
        chat.button(line.center(), false);
        chat.show_button = true;
        chat.focus_button = true;
        chat.frame(vec![]);
        assert!(chat.ctx.memory(|m| m.focused()).is_some());
        chat.commands.clear();
        chat.frame(vec![Event::Copy]);
        assert_eq!(chat.copied(), None);
    }

    #[test]
    fn code_block_copy_is_unchanged() {
        let mut chat = Chat::with_text("before\n\n```rust\nlet x = 1;\nlet y = 2;\n```\n\nafter");
        let code = chat.line("let x = 1;");
        let copied = chat.drag(
            code.left_center(),
            pos2(code.right() + 20.0, code.center().y),
        );
        assert_eq!(copied.as_deref(), Some("let x = 1;"));
    }

    #[test]
    fn right_click_after_a_drag_asks_about_the_exact_copy() {
        let mut chat = Chat::with_text("call (`run`) on foo**bar**baz/`x`");
        let first = chat.lines.first().unwrap().1;
        let last = chat.lines.last().unwrap().1;
        let from = first.left_center() - vec2(30.0, 0.0);
        let to = last.right_center() + vec2(30.0, 0.0);
        chat.frame(vec![Event::PointerMoved(from)]);
        chat.button(from, true);
        for step in 1..=8 {
            let at = from + (to - from) * (step as f32 / 8.0);
            chat.frame(vec![Event::PointerMoved(at)]);
        }
        chat.button(to, false);
        let at = chat.line("call (").center();
        chat.frame(vec![Event::PointerButton {
            pos: at,
            button: PointerButton::Secondary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }]);
        assert_eq!(
            crate::ui::selection_menu::asked_text(&chat.ctx).as_deref(),
            Some("call (run) on foobarbaz/x")
        );
    }
}
