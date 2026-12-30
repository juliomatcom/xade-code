//! Copy / Quote / Search for chat text, from a right click.
//!
//! The selected text is asked of egui at the moment of the click: egui would drop the selection
//! on that click, so it is kept from egui and a copy is requested instead. The menu then offers
//! exactly what Cmd+C would, with nothing remembered from earlier.

use egui::epaint::TextShape;
use egui::text_selection::LabelSelectionState;
use egui::{Color32, Event, Id, Key, LayerId, OutputCommand, PointerButton, Pos2, Rect, Shape};

use crate::app::{App, View};
use crate::settings::keymap::Action;
use crate::ui::icons;
use crate::workspace::{pane_win_id, WindowKind};

/// Where chat transcripts were drawn in the last frame.
const CHATS: &str = "xade_chat_areas";
/// The layer whose code block or text box holds selected text.
const CODE_SELECTION: &str = "xade_code_selection";
/// The last frame a drag was selecting in a code block.
const CODE_DRAG: &str = "xade_code_block_drag";
/// Where the right click being answered with egui's copy landed.
const READING: &str = "xade_reading_selection";
/// The button came up from a label selection that holds text.
const SELECTED: &str = "xade_label_selected";
/// A right click waiting for its menu.
const ASKED: &str = "xade_message_menu";
/// The web address under the right click of this frame, found by the view that drew it.
const LINK: &str = "xade_link_under_click";

/// The right-click menu while it is open.
pub struct Pending {
    /// The selected text; `None` greys the actions out.
    text: Option<String>,
    pos: Pos2,
    /// The menu's rect from the last frame it was drawn.
    rect: Option<Rect>,
    /// The chat Quote writes into.
    chat: Option<WindowKind>,
    /// The window the click landed in: what Find selected text searches.
    source: Option<WindowKind>,
    /// Text currently on the system clipboard when right-clicking an editable file.
    paste: Option<String>,
    /// The web address "Open link in browser" opens: the selection when it is one, else the link
    /// under the click. Never a file or a script.
    link: Option<String>,
}

#[derive(Clone, Default)]
struct Asked {
    text: Option<String>,
    pos: Pos2,
    /// The web link under the click, when nothing was selected.
    link: Option<String>,
}

fn has_label_selection(ctx: &egui::Context) -> bool {
    ctx.plugin::<LabelSelectionState>().lock().has_selection()
}

struct HighlightRow {
    row: usize,
    left: f32,
    right: f32,
}

struct LabelPiece {
    text: String,
    first_row: Rect,
    last_row: Rect,
    row_height: f32,
}

fn estimate_row_height(galley: &egui::Galley) -> f32 {
    galley
        .rows
        .first()
        .map_or(galley.size().y, |row| row.height())
}

fn row_rect(shape: &TextShape, row: &egui::epaint::text::PlacedRow) -> Rect {
    row.rect_without_leading_space()
        .translate(shape.pos.to_vec2())
}

fn highlighted_rows(galley: &egui::Galley, highlight: Color32) -> Vec<HighlightRow> {
    galley
        .rows
        .iter()
        .enumerate()
        .filter_map(|(row, placed)| {
            let vertices = &placed.visuals.mesh.vertices;
            if vertices.len() < 4 {
                return None;
            }
            let corners = &vertices[vertices.len() - 4..];
            if !corners.iter().all(|v| v.color == highlight) {
                return None;
            }
            let left = corners
                .iter()
                .map(|v| v.pos.x)
                .fold(f32::INFINITY, f32::min);
            let right = corners
                .iter()
                .map(|v| v.pos.x)
                .fold(f32::NEG_INFINITY, f32::max);
            Some(HighlightRow { row, left, right })
        })
        .collect()
}

fn highlighted_piece(shape: &TextShape, highlight: Color32) -> Option<LabelPiece> {
    let highlighted = highlighted_rows(&shape.galley, highlight);
    let first = highlighted.first()?;
    let last = highlighted.last()?;
    let first_row = shape.galley.rows.get(first.row)?;
    let last_row = shape.galley.rows.get(last.row)?;
    let start_col = first_row
        .glyphs
        .iter()
        .position(|g| g.pos.x >= first.left - 0.5)
        .unwrap_or(first_row.glyphs.len());
    let mut end_col = last_row
        .glyphs
        .iter()
        .filter(|g| g.pos.x < last.right - 0.5)
        .count();
    while let Some(g) = last_row.glyphs.get(end_col) {
        if g.advance_width == 0.0 {
            end_col += 1;
        } else {
            break;
        }
    }
    let before = |row: usize| -> usize {
        shape.galley.rows[..row]
            .iter()
            .map(|r| r.char_count_including_newline().0)
            .sum()
    };
    let start = before(first.row) + start_col;
    let mut end = before(last.row) + end_col;
    if last_row.ends_with_newline && last.right > last_row.size.x + 0.1 {
        let newline_at = before(last.row) + last_row.glyphs.len();
        if end < newline_at + 1 {
            end = newline_at + 1;
        }
    }
    let chars: Vec<char> = shape.galley.text().chars().collect();
    let visible_chars: usize = shape
        .galley
        .rows
        .iter()
        .map(|r| r.char_count_including_newline().0)
        .sum();
    let starts_at_begin = first.row == 0 && start_col == 0;
    let ends_at_end = last.row + 1 == shape.galley.rows.len() && end_col >= last_row.glyphs.len();
    let text = if (start == 0 && end >= visible_chars) || (starts_at_begin && ends_at_end) {
        shape.galley.text().to_owned()
    } else {
        let end = end.min(chars.len());
        chars
            .get(start.min(end)..end)
            .unwrap_or_default()
            .iter()
            .collect()
    };
    Some(LabelPiece {
        text,
        first_row: row_rect(shape, first_row),
        last_row: row_rect(shape, last_row),
        row_height: estimate_row_height(&shape.galley),
    })
}

fn whitespace_piece(shape: &TextShape) -> Option<LabelPiece> {
    let text = shape.galley.text();
    if text.is_empty() || !text.trim().is_empty() {
        return None;
    }
    let first = shape.galley.rows.first()?;
    let last = shape.galley.rows.last()?;
    Some(LabelPiece {
        text: text.to_owned(),
        first_row: row_rect(shape, first),
        last_row: row_rect(shape, last),
        row_height: estimate_row_height(&shape.galley),
    })
}

fn join_label_pieces(pieces: &[LabelPiece]) -> String {
    let mut out = String::new();
    let mut prev: Option<&LabelPiece> = None;
    for piece in pieces {
        if let Some(prev) = prev {
            if prev.last_row.bottom() <= piece.first_row.top() {
                out.push('\n');
                if piece.first_row.top() - prev.last_row.bottom() > piece.row_height * 0.5 {
                    out.push('\n');
                }
            } else {
                let gap = piece.first_row.left() - prev.last_row.right();
                let prev_space = out.chars().last().is_some_and(|c| c.is_whitespace());
                let next_space = piece.text.chars().next().is_some_and(|c| c.is_whitespace());
                if gap > 2.0 && !prev_space && !next_space {
                    out.push(' ');
                }
            }
        }
        out.push_str(&piece.text);
        prev = Some(piece);
    }
    out
}

/// Replaces the last `CopyText` with the rebuilt label text, or drops it when nothing but chat
/// break marks was selected so a previous clipboard value is kept.
fn apply_label_copy(commands: &mut Vec<OutputCommand>, text: String) {
    let last = commands
        .iter()
        .rposition(|c| matches!(c, OutputCommand::CopyText(_)));
    if text
        .chars()
        .all(|c| c == crate::chat::rich::markdown::BREAK_MARK)
    {
        if let Some(i) = last {
            commands.remove(i);
        }
    } else if let Some(i) = last {
        if let OutputCommand::CopyText(copied) = &mut commands[i] {
            *copied = text;
        }
    } else {
        commands.push(OutputCommand::CopyText(text));
    }
}

fn rebuilt_label_copy(
    ctx: &egui::Context,
    layer: LayerId,
    highlight: Color32,
    labels: &[Rect],
) -> Option<String> {
    let mut shapes: Vec<(Option<LabelPiece>, Option<LabelPiece>)> = Vec::new();
    ctx.graphics(|g| {
        let Some(list) = g.get(layer) else {
            return;
        };
        for clipped in list.all_entries() {
            let Shape::Text(shape) = &clipped.shape else {
                continue;
            };
            if !crate::ui::text_drag::is_selectable_label(&clipped.shape, labels) {
                continue;
            }
            let highlighted = highlighted_piece(shape, highlight);
            let whitespace = if highlighted.is_none() {
                whitespace_piece(shape)
            } else {
                None
            };
            shapes.push((highlighted, whitespace));
        }
    });
    let first = shapes.iter().position(|(h, _)| h.is_some())?;
    let last = shapes.iter().rposition(|(h, _)| h.is_some())?;
    let mut pieces = Vec::new();
    for (highlighted, whitespace) in &mut shapes[first..=last] {
        if let Some(piece) = highlighted.take() {
            pieces.push(piece);
        } else if let Some(piece) = whitespace.take() {
            pieces.push(piece);
        }
    }
    Some(join_label_pieces(&pieces))
}

/// Where the right click being answered with a copy request landed, while it is.
pub(crate) fn reading(ctx: &egui::Context) -> Option<Pos2> {
    ctx.data(|d| d.get_temp::<Pos2>(Id::unique(READING)))
}

/// A chat's transcript is drawn at `rect`: a right click there opens Copy / Quote, and a drag in
/// its blank space selects text.
pub fn transcript(ui: &egui::Ui, rect: Rect) {
    crate::ui::text_drag::area(ui, rect);
    if ui.input(|i| i.pointer.primary_released())
        && has_label_selection(ui.ctx())
        && crate::ui::text_drag::shows_selection(ui)
    {
        ui.data_mut(|d| d.insert_temp(Id::unique(SELECTED), true));
    }
    let area = (ui.layer_id(), rect);
    ui.data_mut(|d| {
        d.get_temp_mut_or_default::<Vec<(LayerId, Rect)>>(Id::unique(CHATS))
            .push(area);
    });
    // One that got here had nothing selected: the others are taken before egui.
    let clicked = ui.input(|i| i.pointer.secondary_clicked())
        && ui.rect_contains_pointer(rect)
        && ui
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|p| ui.ctx().layer_id_at(p) == Some(ui.layer_id()));
    if let Some(pos) = ui.input(|i| i.pointer.interact_pos()).filter(|_| clicked) {
        let link = ui
            .data_mut(|d| d.remove_temp::<Option<(LayerId, String)>>(Id::unique(LINK)))
            .flatten()
            .and_then(|(layer, url)| (layer == ui.layer_id()).then_some(url));
        let asked = Asked {
            text: None,
            pos,
            link,
        };
        ui.data_mut(|d| d.insert_temp(Id::unique(ASKED), asked));
    }
}

/// Answers right clicks on chat text before egui sees them.
#[derive(Default)]
pub struct SelectionWatcher {
    /// The right button's press was taken, so its release is not egui's either.
    taken: bool,
    /// Where the primary button last went down.
    pressed_at: Option<Pos2>,
    /// The latest pointer or key input could have selected text. After a plain click egui still
    /// reports a selection, an empty one, and copies the whole label for it.
    selecting: bool,
    /// The layer that pointer input was aimed at: label selections elsewhere are not its.
    selecting_layer: Option<LayerId>,
}

impl egui::Plugin for SelectionWatcher {
    fn debug_name(&self) -> &'static str {
        "XadeSelectionWatcher"
    }

    fn input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        let (chats, code) = ctx.data_mut(|d| {
            d.remove_temp::<Option<(LayerId, String)>>(Id::unique(LINK));
            (
                d.remove_temp::<Vec<(LayerId, Rect)>>(Id::unique(CHATS))
                    .unwrap_or_default(),
                d.remove_temp::<Option<LayerId>>(Id::unique(CODE_SELECTION))
                    .flatten(),
            )
        });
        let mut read = None;
        input.events.retain(|event| {
            let Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed,
                ..
            } = *event
            else {
                return true;
            };
            if !pressed {
                return !std::mem::take(&mut self.taken);
            }
            let clicked = chats
                .iter()
                .map(|(layer, rect)| (*layer, rect))
                .find(|(layer, rect)| rect.contains(pos) && ctx.layer_id_at(pos) == Some(*layer))
                .map(|(layer, _)| layer);
            self.taken = clicked.is_some_and(|layer| {
                code == Some(layer)
                    || (self.selecting
                        && self.selecting_layer == Some(layer)
                        && has_label_selection(ctx))
            });
            if self.taken {
                read = Some(pos);
            }
            !self.taken
        });
        if let Some(pos) = read {
            ctx.data_mut(|d| d.insert_temp(Id::unique(READING), pos));
            input.events.push(Event::Copy);
        }
    }

    fn on_begin_pass(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let slop = ctx.options(|o| o.input_options.max_click_dist);
        let mut pressed_on = None;
        ui.input(|i| {
            for event in &i.events {
                match *event {
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers,
                    } => {
                        if pressed {
                            self.pressed_at = Some(pos);
                            self.selecting = modifiers.shift;
                            pressed_on = Some(pos);
                        } else if let Some(from) = self.pressed_at {
                            self.selecting |= from.distance(pos) > slop;
                        }
                    }
                    Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } if modifiers.shift || (modifiers.command && key == Key::A) => {
                        self.selecting = true;
                    }
                    _ => {}
                }
            }
            self.selecting |= i.pointer.button_double_clicked(PointerButton::Primary)
                || i.pointer.button_triple_clicked(PointerButton::Primary);
        });
        // Outside the input lock, which the layer lookup would wait on.
        if let Some(pos) = pressed_on {
            self.selecting_layer = ctx.layer_id_at(pos);
        }
    }

    /// Pressing on chat text takes focus from a text box, as in any app: egui only does that on
    /// a click, so after a drag the message box would keep it.
    fn on_end_pass(&mut self, ui: &mut egui::Ui) {
        // However short the drag was: a letter or two is less than a click may move.
        self.selecting |= ui
            .data_mut(|d| d.remove_temp::<bool>(Id::unique(SELECTED)))
            .unwrap_or(false);
        if ui.input(|i| i.pointer.primary_pressed()) && has_label_selection(ui.ctx()) {
            ui.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
        }
        let copying = ui.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, Event::Copy | Event::Cut))
        });
        let ctx = ui.ctx().clone();
        if copying && has_label_selection(&ctx) {
            let layer = self.selecting_layer;
            let highlight = ui.visuals().selection.bg_fill;
            let rebuilt = layer.and_then(|layer| {
                let labels = crate::ui::text_drag::selectable_labels(&ctx, layer);
                rebuilt_label_copy(&ctx, layer, highlight, &labels).map(|text| (layer, text))
            });
            if let Some((_, text)) = rebuilt {
                ctx.output_mut(|o| apply_label_copy(&mut o.commands, text));
            } else {
                let focused = ctx.memory(|m| m.focused());
                let text_box_focused =
                    focused.is_some_and(|id| crate::ui::text_drag::is_text_box(&ctx, id));
                let code_layer = ctx.data(|d| {
                    d.get_temp::<Option<LayerId>>(Id::unique(CODE_SELECTION))
                        .flatten()
                });
                let code_active = match (code_layer, layer) {
                    (Some(code), Some(layer)) => code == layer,
                    (Some(_), None) => true,
                    (None, _) => false,
                };
                if !text_box_focused && !code_active {
                    ctx.output_mut(|o| {
                        if let Some(i) = o
                            .commands
                            .iter()
                            .rposition(|c| matches!(c, OutputCommand::CopyText(_)))
                        {
                            o.commands.remove(i);
                        }
                    });
                }
            }
        }
    }

    /// Drops the chat's invisible break marks from copies, and takes what egui copied for a right
    /// click, which must not reach the clipboard.
    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        for command in &mut output.platform_output.commands {
            if let OutputCommand::CopyText(copied) = command {
                copied.retain(|c| c != crate::chat::rich::markdown::BREAK_MARK);
                if copied.contains("```") || copied.contains("~~~") {
                    *copied = xade_core::format_land_tags(&xade_core::checks::plain_text(copied));
                } else if copied.contains("<land>") {
                    *copied = xade_core::format_land_tags(copied);
                }
            }
        }
        // An empty copy would wipe the clipboard.
        output
            .platform_output
            .commands
            .retain(|c| !matches!(c, OutputCommand::CopyText(text) if text.is_empty()));
        let Some(pos) = ctx.data_mut(|d| d.remove_temp::<Pos2>(Id::unique(READING))) else {
            return;
        };
        let mut text = None;
        output.platform_output.commands.retain(|command| {
            let OutputCommand::CopyText(copied) = command else {
                return true;
            };
            text = Some(copied.clone());
            false
        });
        let asked = Asked {
            text,
            pos,
            link: None,
        };
        ctx.data_mut(|d| d.insert_temp(Id::unique(ASKED), asked));
        // egui repaints only on input, so without this the menu would wait for a mouse move.
        ctx.request_repaint();
    }
}

/// Called while a code block, a read-only text box, holds selected text: it is `ui`'s layer's.
pub fn mark_code_selection(ui: &egui::Ui) {
    let layer = ui.layer_id();
    ui.data_mut(|d| d.insert_temp(Id::unique(CODE_SELECTION), Some(layer)));
}

/// Called while a drag selects in a code block, which is a read-only text box.
pub fn mark_code_drag(ctx: &egui::Context) {
    let frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|d| d.insert_temp(Id::unique(CODE_DRAG), frame));
}

/// True as the button comes up from a drag that selected chat text. A message box waiting to take
/// focus (pressing an unfocused window asks for it) must not then: the selection would be lost.
pub fn ends_text_selection(ctx: &egui::Context) -> bool {
    let (released, clicked) =
        ctx.input(|i| (i.pointer.primary_released(), i.pointer.primary_clicked()));
    if !released || clicked {
        return false;
    }
    let dragged = ctx.data(|d| d.get_temp::<u64>(Id::unique(CODE_DRAG)));
    let in_code = dragged.is_some_and(|frame| ctx.cumulative_frame_nr() <= frame + 1);
    in_code || has_label_selection(ctx)
}

/// `> ` before every line, ready to type under.
fn quoted(text: &str) -> String {
    let text = xade_core::format_land_tags(&xade_core::checks::plain_text(text));
    let mut out: String = text
        .trim_end()
        .lines()
        .map(|l| {
            if l.is_empty() {
                ">".to_string()
            } else {
                format!("> {l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    out.push_str("\n\n");
    out
}

/// Ends a prompt box's text with a blank line, so what is appended next is its own paragraph.
pub fn start_paragraph(input: &mut String) {
    if !input.is_empty() && !input.ends_with("\n\n") {
        input.push_str(if input.ends_with('\n') { "\n" } else { "\n\n" });
    }
}

/// Appends a quote to a prompt box's text, on its own paragraph.
pub fn append_quote(input: &mut String, text: &str) {
    start_paragraph(input);
    input.push_str(&quoted(text));
}

/// `text` as a web address to open: one `http://` or `https://` URL with a host and no white
/// space inside (around it is trimmed). Any other scheme, `javascript:` and `file:` included, and
/// any text holding more than a URL, is not one.
pub fn web_url(text: &str) -> Option<String> {
    let url = text.trim();
    let rest = ["https://", "http://"].iter().find_map(|scheme| {
        let head = url.get(..scheme.len())?;
        head.eq_ignore_ascii_case(scheme)
            .then(|| &url[scheme.len()..])
    })?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit('@').next().unwrap_or_default();
    let host = host.split(':').next().unwrap_or_default();
    let ok = !host.is_empty()
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
        && host.chars().any(|c| c.is_alphanumeric());
    ok.then(|| url.to_owned())
}

/// The web address `text` has at its char `index`, for a click in a file: the URL the character
/// belongs to, without the punctuation that closes a sentence or a bracket around it.
pub fn url_at(text: &str, index: usize) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let at = index.min(chars.len().checked_sub(1)?);
    let stops = |c: char| c.is_whitespace() || matches!(c, '<' | '"' | '\'' | '`');
    // A click just past the last char of a URL (the caret's side) still means the char before.
    let at = if stops(chars[at]) && at > 0 && !stops(chars[at - 1]) {
        at - 1
    } else {
        at
    };
    if stops(chars[at]) {
        return None;
    }
    let mut start = at;
    while start > 0 && !stops(chars[start - 1]) {
        start -= 1;
    }
    let mut end = at + 1;
    while end < chars.len() && !stops(chars[end]) {
        end += 1;
    }
    let token: String = chars[start..end].iter().collect();
    // Several addresses may share a token (`[a](https://x)`, `a,https://b`): the one that holds
    // the click, up to where the next one starts.
    let starts: Vec<usize> = ["https://", "http://"]
        .iter()
        .flat_map(|scheme| {
            token
                .to_ascii_lowercase()
                .match_indices(scheme)
                .map(|(i, _)| token[..i].chars().count())
                .collect::<Vec<_>>()
        })
        .collect();
    let rel = at - start;
    let from = starts.iter().copied().filter(|&s| s <= rel).max()?;
    let to = starts
        .iter()
        .copied()
        .filter(|&s| s > from)
        .min()
        .unwrap_or(usize::MAX);
    let mut url: Vec<char> = token.chars().skip(from).take(to - from).collect();
    // `)` closes a bracket the address is not part of; `]` and the sentence's marks never end one.
    while let Some(&last) = url.last() {
        let open = url.iter().filter(|&&c| c == '(').count();
        let close = url.iter().filter(|&&c| c == ')').count();
        let trailing = matches!(
            last,
            '.' | ',' | ';' | ':' | '!' | '?' | ']' | '>' | '\'' | '"'
        ) || (last == ')' && close > open);
        if !trailing {
            break;
        }
        url.pop();
    }
    if from + url.len() <= rel {
        return None;
    }
    web_url(&url.into_iter().collect::<String>())
}

/// Every web link of the markdown `text` as `(full label, individual styled spans, where it goes)`.
fn markdown_web_links(text: &str) -> Vec<(String, Vec<String>, String)> {
    use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut links = Vec::new();
    let mut open: Option<(String, Vec<String>, String)> = None;
    for event in Parser::new_ext(text, opts) {
        match event {
            Event::Start(Tag::Link { dest_url, .. }) => {
                open = web_url(&dest_url).map(|url| (String::new(), Vec::new(), url));
            }
            Event::Text(t) | Event::Code(t) => {
                if let Some((label, spans, _)) = &mut open {
                    label.push_str(&t);
                    let trimmed = t.trim();
                    if !trimmed.is_empty() {
                        spans.push(trimmed.to_owned());
                    }
                }
            }
            Event::End(TagEnd::Link) => links.extend(open.take()),
            _ => {}
        }
    }
    links
}

/// Called by a markdown view right after drawing `text` (shapes since `from`): when this frame's
/// right click landed on one of its web links (or a bare web URL in a Markdown preview), remembers
/// where it goes. Costs nothing but on that click.
pub fn note_markdown_link(ui: &egui::Ui, text: &str, from: usize) {
    let pos = ui.input(|i| {
        i.pointer
            .secondary_clicked()
            .then(|| i.pointer.interact_pos())
            .flatten()
    });
    let Some(pos) = pos
        .filter(|p| ui.min_rect().contains(*p) && ui.ctx().layer_id_at(*p) == Some(ui.layer_id()))
    else {
        return;
    };
    let links = markdown_web_links(text);
    for (galley, at, _) in crate::workspace::find::text_shapes(ui, from) {
        // A link is one of the viewer's labels; a row's box is where its text is.
        let hit = galley.rows.iter().any(|row| {
            row.rect_without_leading_space()
                .translate(at.to_vec2())
                .contains(pos)
        });
        if !hit {
            continue;
        }
        let shown = galley.text();
        let trimmed = shown.trim();
        let matched = links
            .iter()
            .find(|(label, spans, _)| label.trim() == trimmed || spans.iter().any(|s| s == trimmed))
            .map(|(_, _, url)| url.clone())
            .or_else(|| {
                let cursor = galley.cursor_from_pos(pos - at);
                url_at(shown, cursor.index.into())
            });
        if let Some(url) = matched {
            ui.data_mut(|d| d.insert_temp(Id::unique(LINK), Some((ui.layer_id(), url))));
            return;
        }
    }
}

/// The address the menu opens: with text `selected` only that, if it is one (a link under the
/// click is not what is selected); with none, the link `under` the click.
fn menu_link(selected: Option<&str>, under: Option<&str>) -> Option<String> {
    match selected {
        Some(text) => web_url(text),
        None => under.and_then(web_url),
    }
}

/// The web link the right click of this frame asked the menu about, for views' tests.
#[cfg(test)]
pub(crate) fn asked_link(ctx: &egui::Context) -> Option<String> {
    ctx.data(|d| d.get_temp::<Asked>(Id::unique(ASKED)))
        .and_then(|asked| asked.link)
}

/// The selected text the right click of this frame asked the menu about, for views' tests.
#[cfg(test)]
pub(crate) fn asked_text(ctx: &egui::Context) -> Option<String> {
    ctx.data(|d| d.get_temp::<Asked>(Id::unique(ASKED)))
        .and_then(|asked| asked.text)
}

/// Called by a text view when this frame's right click landed on its char `index`: remembers the
/// web address there, if there is one in `text`.
pub fn note_text_link(ui: &egui::Ui, text: &str, index: usize) {
    if let Some(url) = url_at(text, index) {
        ui.data_mut(|d| d.insert_temp(Id::unique(LINK), Some((ui.layer_id(), url))));
    }
}

/// Characters of a selection that go into a search, which keeps the address a sane length.
const SEARCH_LIMIT: usize = 500;

/// Google's results for `text`, on one line.
fn search_url(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let query: String = words.chars().take(SEARCH_LIMIT).collect();
    format!(
        "https://www.google.com/search?q={}",
        crate::app::errors::percent_encode(&query)
    )
}

/// The open, uncollapsed workspace window directly at `pos` (not the top bar, sidebar, status
/// bar, or a floating modal).
fn window_at(app: &App, ctx: &egui::Context, pos: Pos2) -> Option<WindowKind> {
    let layer = ctx.layer_id_at(pos)?;
    app.layout
        .panes
        .iter()
        .find(|p| !p.collapsed && layer.id == pane_win_id(p.id))
        .and_then(|p| p.active_tab())
}

/// The chat Quote writes into: the one the text is in, else the focused one, the one focused
/// last, or the newest open one.
fn quote_target(app: &App, from: Option<WindowKind>) -> Option<WindowKind> {
    let chat = |kind: &WindowKind| {
        app.layout.contains_kind(*kind)
            && match kind {
                WindowKind::Session(id) => app.sessions.contains_key(id),
                WindowKind::MultiSession(id) => app.multi_sessions.contains_key(id),
                _ => false,
            }
    };
    from.filter(chat)
        .or_else(|| app.focused().filter(chat))
        .or_else(|| app.last_chat.filter(chat))
        .or_else(|| {
            app.layout
                .all_kinds()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .find(chat)
        })
}

/// Windows Find selected text can search.
fn searchable(kind: Option<WindowKind>) -> bool {
    matches!(
        kind,
        Some(WindowKind::Editor(_) | WindowKind::Session(_) | WindowKind::MultiSession(_))
    )
}

/// Opens the find bar on `text` in `source`.
fn find_selected(app: &mut App, source: WindowKind, text: &str) {
    app.focus(source);
    match app.find.as_mut() {
        Some(f) => f.set_query(text),
        None => app.find = Some(crate::workspace::find::FindState::with_query(text)),
    }
}

/// Plain text on the system clipboard, if any (non-empty).
fn clipboard_text() -> Option<String> {
    let text = arboard::Clipboard::new().ok()?.get_text().ok()?;
    (!text.is_empty()).then_some(text)
}

/// A row of the selection menu: flat until hovered, like the rows of the app's other menus.
fn menu_item<'a>(content: impl egui::IntoAtoms<'a>) -> egui::Button<'a> {
    egui::Button::new(content).frame_when_inactive(false)
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    let asked = ctx.data_mut(|d| d.remove_temp::<Asked>(Id::unique(ASKED)));
    if app.view != View::Workspace {
        app.selection_menu = None;
        return;
    }
    if let Some(asked) = asked {
        let source = window_at(app, ctx, asked.pos);
        let editable = matches!(
            source,
            Some(WindowKind::Editor(id))
                if app.editors.map.get(&id).is_some_and(|vm| vm.is_editable())
        );
        app.selection_menu = Some(Pending {
            chat: quote_target(app, source),
            source,
            link: menu_link(asked.text.as_deref(), asked.link.as_deref()),
            text: asked.text,
            pos: asked.pos,
            rect: None,
            paste: editable.then(clipboard_text).flatten(),
        });
    }
    let Some(pending) = app.selection_menu.as_mut() else {
        return;
    };
    let pressed_outside = ctx.input(|i| {
        i.pointer.any_pressed()
            && pending
                .rect
                .zip(i.pointer.interact_pos())
                .is_some_and(|(r, p)| !r.contains(p))
    });
    if pressed_outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.selection_menu = None;
        return;
    }
    let (mut cut, mut copy, mut paste, mut find, mut quote, mut search, mut open_link) =
        (false, false, false, false, false, false, false);
    const MENU_WIDTH: f32 = 240.0;
    let at = (pending.pos + egui::vec2(2.0, 2.0))
        .min(ctx.content_rect().max - egui::vec2(MENU_WIDTH + 20.0, 160.0));
    let (chat, source, selected, has_paste) = (
        pending.chat,
        pending.source,
        pending.text.is_some(),
        pending.paste.is_some(),
    );
    let link = pending.link.clone();
    let editable_editor = match source {
        Some(WindowKind::Editor(id))
            if app.editors.map.get(&id).is_some_and(|vm| vm.is_editable()) =>
        {
            Some(id)
        }
        _ => None,
    };
    let area = egui::Area::new(Id::unique("selection_menu"))
        .order(egui::Order::Foreground)
        .fixed_pos(at)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                let layout = egui::Layout::top_down_justified(egui::Align::Min);
                ui.allocate_ui_with_layout(egui::vec2(MENU_WIDTH, 0.0), layout, |ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    let t = &crate::i18n::t().ui;
                    if link.is_some() {
                        let button = menu_item(icons::with(
                            icons::EXTERNAL_LINK,
                            t.menu_open_link_in_browser,
                        ));
                        open_link = ui.add(button).clicked();
                        ui.separator();
                    }
                    if editable_editor.is_some() {
                        let button = menu_item(t.selection_cut)
                            .shortcut_text(crate::settings::keymap::command_text(egui::Key::X));
                        cut = ui.add_enabled(selected, button).clicked();
                    }
                    let button = menu_item(icons::with(icons::COPY, t.selection_copy))
                        .shortcut_text(crate::settings::keymap::command_text(egui::Key::C));
                    copy = ui.add_enabled(selected, button).clicked();
                    if editable_editor.is_some() && has_paste {
                        let button = menu_item(t.selection_paste)
                            .shortcut_text(crate::settings::keymap::command_text(egui::Key::V));
                        paste = ui.add(button).clicked();
                    }
                    let button = menu_item(icons::with(icons::SEARCH, t.selection_find))
                        .shortcut_text(crate::settings::keymap::shortcut_text(Action::Find));
                    find = ui
                        .add_enabled(selected && searchable(source), button)
                        .clicked();
                    let button = menu_item(icons::with(icons::QUOTE, t.selection_quote));
                    quote = ui.add_enabled(selected && chat.is_some(), button).clicked();
                    let button = menu_item(icons::with(icons::SEARCH, t.selection_search));
                    search = ui.add_enabled(selected, button).clicked();
                });
            });
        });
    pending.rect = Some(area.response.rect);
    if cut || copy || paste || find || quote || search || open_link {
        let text = pending.text.take().unwrap_or_default();
        let to_paste = pending.paste.take();
        app.selection_menu = None;
        if cut {
            if let Some(id) = editable_editor {
                if let Some(removed) = app
                    .editors
                    .map
                    .get_mut(&id)
                    .and_then(|vm| vm.cut_selection(ctx))
                {
                    ctx.copy_text(removed);
                }
            }
        } else if paste {
            if let (Some(id), Some(clip)) = (editable_editor, to_paste) {
                if let Some(vm) = app.editors.map.get_mut(&id) {
                    vm.paste_text(ctx, &clip);
                }
            }
        } else if find {
            if let Some(kind) = source {
                find_selected(app, kind, &text);
            }
        } else if open_link {
            // `link` is checked to be a web address already, whatever it came from.
            if let Some(url) = link.as_deref().and_then(web_url) {
                ctx.open_url(egui::OpenUrl::new_tab(url));
            }
        } else if search {
            ctx.open_url(egui::OpenUrl::new_tab(search_url(&text)));
        } else if copy {
            ctx.copy_text(xade_core::format_land_tags(&xade_core::checks::plain_text(
                &text,
            )));
        } else if let Some(kind) = chat {
            app.focus(kind);
            match kind {
                WindowKind::Session(id) => {
                    if let Some(vm) = app.sessions.get_mut(&id) {
                        append_quote(&mut vm.input, &text);
                        vm.focus_input = true;
                    }
                }
                WindowKind::MultiSession(id) => {
                    if let Some(vm) = app.multi_sessions.get_mut(&id) {
                        append_quote(&mut vm.input, &text);
                        vm.focus_input = true;
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use egui::Plugin as _;

    #[test]
    fn a_search_is_one_encoded_line_of_bounded_length() {
        assert_eq!(
            search_url("  a&b\n\n c#d "),
            "https://www.google.com/search?q=a%26b%20c%23d"
        );
        let long = "x".repeat(2 * SEARCH_LIMIT);
        assert!(search_url(&long).ends_with(&format!("q={}", "x".repeat(SEARCH_LIMIT))));
    }

    #[test]
    fn only_a_single_web_address_is_a_link_to_open() {
        for ok in [
            "https://example.com",
            "  http://example.com/a?b=c#d \n",
            "HTTPS://Example.com:8080/x",
            "https://user@example.com",
            "http://localhost:3000",
        ] {
            assert_eq!(web_url(ok).as_deref(), Some(ok.trim()), "{ok:?}");
        }
        for bad in [
            "",
            "example.com",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,<b>x</b>",
            "ftp://example.com",
            "cmd://calc",
            "https://",
            "https:///path",
            "https://:80/x",
            "see https://example.com",
            "https://example.com and more",
            "https://exa mple.com",
            "https://example.com\nhttps://other.com",
            "https://example.com\u{0}",
        ] {
            assert_eq!(web_url(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_selection_alone_decides_the_link_to_open() {
        let under = Some("https://under.com");
        assert_eq!(menu_link(None, under).as_deref(), under);
        assert_eq!(menu_link(None, Some("file:///etc/passwd")), None);
        assert_eq!(menu_link(None, None), None);
        assert_eq!(
            menu_link(Some(" https://selected.org "), under).as_deref(),
            Some("https://selected.org")
        );
        // Selected text that is no address: the link under the click is not offered.
        assert_eq!(menu_link(Some("the docs"), under), None);
        assert_eq!(menu_link(Some("javascript:alert(1)"), under), None);
        assert_eq!(menu_link(Some("see https://a.org"), under), None);
    }

    #[test]
    fn a_click_in_text_finds_the_address_it_is_on() {
        let text = "see https://example.com/docs. Then (http://a.org/x_(y)), [b](https://b.io/p), \
                    https://x.com;\n<https://c.dev/z> \"https://d.io\" end";
        let at = |needle: &str, offset: usize| {
            let byte = text.find(needle).unwrap() + offset;
            url_at(text, text[..byte].chars().count())
        };
        // The start, the middle and the last char of an address.
        assert_eq!(
            at("https://example", 0).as_deref(),
            Some("https://example.com/docs")
        );
        assert_eq!(
            at("https://example", 9).as_deref(),
            Some("https://example.com/docs")
        );
        assert_eq!(at("/docs", 4).as_deref(), Some("https://example.com/docs"));
        // Closing punctuation is not part of it; balanced brackets are.
        assert_eq!(at("http://a.org", 5).as_deref(), Some("http://a.org/x_(y)"));
        assert_eq!(at("https://b.io", 3).as_deref(), Some("https://b.io/p"));
        assert_eq!(at("https://x.com", 3).as_deref(), Some("https://x.com"));
        assert_eq!(at("https://c.dev", 3).as_deref(), Some("https://c.dev/z"));
        assert_eq!(at("https://d.io", 3).as_deref(), Some("https://d.io"));
        // Outside any address.
        assert_eq!(at("see", 1), None);
        assert_eq!(at("Then", 2), None);
        assert_eq!(at("end", 1), None);
        assert_eq!(
            at("[b]", 1),
            None,
            "the label of a markdown link is not the address"
        );
        assert_eq!(url_at("", 0), None);
        assert_eq!(url_at("https://a.io", 999).as_deref(), Some("https://a.io"));
        assert_eq!(url_at("javascript:alert(1)", 3), None);
        assert_eq!(url_at("https://", 3), None);
    }

    #[test]
    fn markdown_links_keep_only_web_addresses() {
        let links: Vec<(String, String)> = markdown_web_links(
            "[docs](https://example.com) [a **b**](http://b.io/x) [f](file:///etc/passwd) \
             [j](javascript:alert(1)) [local](src/a.rs) <https://auto.dev> `https://code.io`",
        )
        .into_iter()
        .map(|(label, _, url)| (label, url))
        .collect();
        assert_eq!(
            links,
            vec![
                ("docs".to_owned(), "https://example.com".to_owned()),
                ("a b".to_owned(), "http://b.io/x".to_owned()),
                ("https://auto.dev".to_owned(), "https://auto.dev".to_owned()),
            ]
        );
    }

    #[test]
    fn quotes_every_line_and_leaves_room_to_type() {
        assert_eq!(quoted("a\n\nb"), "> a\n>\n> b\n\n");
    }

    #[test]
    fn a_quote_starts_its_own_paragraph() {
        let mut s = String::new();
        append_quote(&mut s, "x");
        assert_eq!(s, "> x\n\n");
        let mut s = "hi".to_string();
        append_quote(&mut s, "x");
        assert_eq!(s, "hi\n\n> x\n\n");
        let mut s = "hi\n".to_string();
        append_quote(&mut s, "x");
        assert_eq!(s, "hi\n\n> x\n\n");
    }

    fn app(ctx: &egui::Context, rt: &tokio::runtime::Runtime) -> App {
        let dir = std::env::temp_dir().join(format!("xade-selmenu-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        App::for_test(ctx, rt.handle().clone(), &dir.join("workspace.db"))
    }

    #[test]
    fn find_is_offered_for_files_and_chats_only() {
        let id = crate::workspace::editor::EditorId(1);
        assert!(searchable(Some(WindowKind::Editor(id))));
        assert!(!searchable(Some(WindowKind::Guide)));
        assert!(!searchable(Some(WindowKind::Database)));
        assert!(!searchable(None));
    }

    #[test]
    fn find_selected_text_focuses_its_window_and_searches_it() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let ctx = egui::Context::default();
        let mut app = app(&ctx, &rt);
        let id = app.editors.create(None, "foo bar".into());
        let other = app.editors.create(None, "x".into());
        app.focus(WindowKind::Editor(other));

        find_selected(&mut app, WindowKind::Editor(id), "bar");
        assert_eq!(app.focused(), Some(WindowKind::Editor(id)));
        assert_eq!(app.find.as_ref().map(|f| f.query.as_str()), Some("bar"));

        // With the bar already open, the query is replaced.
        find_selected(&mut app, WindowKind::Editor(other), "\n  second \nthird");
        assert_eq!(app.find.as_ref().map(|f| f.query.as_str()), Some("second"));
    }

    #[test]
    fn quote_goes_to_a_chat_even_when_a_file_is_focused() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let ctx = egui::Context::default();
        let mut app = app(&ctx, &rt);
        let file = app.editors.create(None, "text".into());
        assert_eq!(quote_target(&app, Some(WindowKind::Editor(file))), None);

        let vm = crate::chat::composer::test_support::vm(String::new());
        let sid = vm.session.id;
        app.sessions.insert(sid, vm);
        app.focus(WindowKind::Session(sid));
        app.focus(WindowKind::Editor(file));
        // The file is focused: the chat focused last still takes the quote.
        app.last_chat = Some(WindowKind::Session(sid));
        assert_eq!(
            quote_target(&app, Some(WindowKind::Editor(file))),
            Some(WindowKind::Session(sid))
        );
        // And with no memory of one, the newest open chat does.
        app.last_chat = None;
        assert_eq!(quote_target(&app, None), Some(WindowKind::Session(sid)));
    }

    #[test]
    fn a_selection_in_one_layer_is_not_taken_for_a_click_in_another() {
        let ctx = egui::Context::default();
        let rect_a = Rect::from_min_size(Pos2::new(10.0, 10.0), egui::vec2(100.0, 60.0));
        let rect_b = Rect::from_min_size(Pos2::new(210.0, 10.0), egui::vec2(100.0, 60.0));
        let frame = |ctx: &egui::Context, selected: bool| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 200.0))),
                ..Default::default()
            };
            ctx.run_ui(raw, |ui| {
                for (name, rect) in [("a", rect_a), ("b", rect_b)] {
                    egui::Area::new(Id::unique(name))
                        .fixed_pos(rect.min)
                        .show(ui.ctx(), |ui| {
                            ui.allocate_exact_size(rect.size(), egui::Sense::hover());
                            transcript(ui, rect);
                            if name == "a" && selected {
                                mark_code_selection(ui);
                            }
                        });
                }
            })
            .drop_without_applying_deltas();
        };
        let click = |ctx: &egui::Context, at: Pos2| {
            let mut watcher = SelectionWatcher::default();
            let mut raw = egui::RawInput::default();
            raw.events.push(Event::PointerButton {
                pos: at,
                button: PointerButton::Secondary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            });
            watcher.input_hook(ctx, &mut raw);
            raw.events.iter().any(|e| matches!(e, Event::Copy))
        };
        frame(&ctx, false);
        frame(&ctx, true);
        assert!(click(&ctx, rect_a.center()), "the layer holding it is read");
        frame(&ctx, true);
        assert!(
            !click(&ctx, rect_b.center()),
            "another layer is left to egui"
        );
        frame(&ctx, false);
        assert!(
            !click(&ctx, rect_a.center()),
            "no selection, nothing to read"
        );
    }

    #[test]
    fn copies_leave_out_the_chat_break_marks() {
        let ctx = egui::Context::default();
        ctx.add_plugin(SelectionWatcher::default());
        let mark = crate::chat::rich::markdown::BREAK_MARK;
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.ctx().copy_text(format!("alpha:\n{mark}quote"));
        });
        let copied = out.platform_output.commands.iter().find_map(|c| match c {
            OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        });
        out.drop_without_applying_deltas();
        assert_eq!(copied.as_deref(), Some("alpha:\nquote"));
    }

    #[test]
    fn copying_only_a_break_mark_copies_nothing() {
        let ctx = egui::Context::default();
        ctx.add_plugin(SelectionWatcher::default());
        let mark = crate::chat::rich::markdown::BREAK_MARK;
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.ctx().copy_text(mark.to_string());
        });
        let copied = out
            .platform_output
            .commands
            .iter()
            .any(|c| matches!(c, OutputCommand::CopyText(_)));
        out.drop_without_applying_deltas();
        assert!(!copied);
    }

    #[test]
    fn a_break_mark_only_copy_removes_the_command_instead_of_clearing_the_clipboard() {
        let mark = crate::chat::rich::markdown::BREAK_MARK;
        let mut commands = vec![OutputCommand::CopyText("earlier".to_owned())];
        apply_label_copy(&mut commands, mark.to_string());
        assert!(commands.is_empty(), "{commands:?}");

        let mut commands = vec![OutputCommand::CopyText("earlier".to_owned())];
        apply_label_copy(&mut commands, format!("kept{mark}tail"));
        assert!(
            matches!(
                commands.as_slice(),
                [OutputCommand::CopyText(text)] if text == &format!("kept{mark}tail")
            ),
            "{commands:?}"
        );
    }

    #[test]
    fn text_box_copy_is_left_to_egui() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        ctx.add_plugin(SelectionWatcher::default());
        let mut text = String::from("hello text box");
        let id = Id::unique("selection-menu-text-box");
        let mut run = |events: Vec<Event>| -> Vec<OutputCommand> {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 200.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                egui::Window::new("box")
                    .fade_in(false)
                    .fixed_pos(Pos2::new(10.0, 10.0))
                    .show(ui.ctx(), |ui| {
                        let response = ui.add(egui::TextEdit::singleline(&mut text).id(id));
                        response.request_focus();
                    });
            });
            let commands = std::mem::take(&mut out.platform_output.commands);
            out.drop_without_applying_deltas();
            commands
        };
        run(vec![]);
        run(vec![]);
        let key = |pressed| Event::Key {
            key: Key::A,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        run(vec![key(true)]);
        run(vec![key(false), Event::Copy]);
        let copied = run(vec![Event::Copy]).into_iter().find_map(|c| match c {
            OutputCommand::CopyText(text) => Some(text),
            _ => None,
        });
        assert_eq!(copied.as_deref(), Some("hello text box"));
    }
}
