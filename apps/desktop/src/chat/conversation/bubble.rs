//! Message bubbles and the assistant and user rows.

use super::*;

/// User messages longer than this many lines show a head and a "Show all" toggle.
pub(super) const USER_PREVIEW_LINES: usize = 2;

/// Share of the width left empty on the side opposite the bubble.
pub(super) const BUBBLE_INDENT: f32 = 0.15;

/// Which side of the chat a bubble sits on: hand-set user bubbles on the right, model-to-model
/// broadcasts on the left.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Side {
    Left,
    Right,
}

/// A chat bubble shared by single and multi-session chats: rounded on every corner, with an
/// empty margin on the side opposite the chat row. `body` draws the content, stacked vertically.
/// A theme without message containers has no `fill`.
pub(crate) fn bubble<R>(
    ui: &mut egui::Ui,
    side: Side,
    fill: Color32,
    stroke: egui::Stroke,
    body: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    bubble_of(ui, side, fill, stroke, None, body)
}

/// The room between a bubble's edge and its content.
const PADDING: i8 = 8;

/// A [`bubble`]; one on the right with content only `width` wide starts further to the right.
fn bubble_of<R>(
    ui: &mut egui::Ui,
    side: Side,
    fill: Color32,
    stroke: egui::Stroke,
    width: Option<f32>,
    body: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let mut indent = ui.available_width() * BUBBLE_INDENT;
    if let Some(width) = width {
        let whole = width + 2.0 * f32::from(PADDING);
        indent = indent.max(ui.available_width() - whole);
    }
    let contained = theme::message_containers();
    let fill = if contained {
        fill
    } else {
        Color32::TRANSPARENT
    };
    ui.horizontal_top(|ui| {
        let (lead, room) = match side {
            Side::Right => (indent, 0.0),
            Side::Left => (0.0, indent),
        };
        ui.add_space(lead);
        let framed = egui::Frame::new()
            .fill(fill)
            .stroke(stroke)
            .corner_radius(theme::MESSAGE_BOX_RADIUS)
            .inner_margin(egui::Margin::same(PADDING))
            .show(ui, |ui| {
                ui.set_width((ui.available_width() - room).max(0.0));
                // The row is a horizontal layout; the bubble's own content stacks vertically.
                if contained {
                    ui.vertical(body).inner
                } else {
                    crate::settings::background::dimmed(ui, body)
                }
            });
        framed.inner
    })
    .inner
}

/// About how wide `text` is when it is short and plain. Without its box, only its place tells that
/// it lies on the right.
fn short_width(ui: &egui::Ui, text: &str) -> Option<f32> {
    const LONGEST: usize = 200;
    let blocks = ["```", "![", "|", "#"];
    if text.len() > LONGEST || blocks.iter().any(|b| text.contains(b)) {
        return None;
    }
    let font = egui::TextStyle::Body.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, Color32::WHITE);
    // Inline code and bold are a little wider.
    Some(galley.size().x * 1.05 + 4.0)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn user_bubble(
    ui: &mut egui::Ui,
    cache: &mut CommonMarkCache,
    links: &mut PathLinks,
    media: &crate::chat::media::MediaCache,
    cwd: &Path,
    owner: crate::chat::shader::ShaderOwner,
    m: &Message,
    find: Option<&mut crate::workspace::find::ChatFind>,
) -> Option<ChatLink> {
    let t = &crate::i18n::t().chat;
    let total = m.content_text.lines().count();
    let long = total > USER_PREVIEW_LINES;
    let open_id = egui::Id::unique(("user_expanded", m.id));
    let open = long && ui.data(|d| d.get_temp::<bool>(open_id)).unwrap_or(false);
    // Others have a row or a button as wide as the bubble.
    let plain = !long && m.sender_handle.is_none() && Delivery::of(m).is_none();
    let width = (plain && !theme::message_containers())
        .then(|| short_width(ui, &m.content_text))
        .flatten();
    bubble_of(
        ui,
        Side::Right,
        theme::glass(theme::bg_hover()),
        egui::Stroke::NONE,
        width,
        |ui| {
            // Another model's message comes in the user's place, but is not theirs.
            if m.sender_handle.is_none() {
                theme::user_text(ui);
            }
            let delivery = Delivery::of(m);
            let shown = if long && !open {
                let cut = m
                    .content_text
                    .match_indices('\n')
                    .nth(USER_PREVIEW_LINES - 1)
                    .map_or(m.content_text.len(), |(i, _)| i);
                &m.content_text[..cut]
            } else {
                m.content_text.as_str()
            };
            let clicked = if let Some(sender) = &m.sender_handle {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new((t.bubble_broadcast_from)(sender))
                            .small()
                            .strong()
                            .color(theme::accent()),
                    );
                    if let Some(d) = delivery {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            crate::ui::controls::delivery_badge(ui, d)
                        });
                    }
                });
                links.markdown(ui, cache, cwd, m.id, shown, find)
            } else if let Some(d) = delivery {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                    crate::ui::controls::delivery_badge(ui, d);
                    ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                        links.markdown(ui, cache, cwd, m.id, shown, find)
                    })
                    .inner
                })
                .inner
            } else {
                links.markdown(ui, cache, cwd, m.id, shown, find)
            };
            if long {
                let label = if open {
                    t.bubble_show_less.to_string()
                } else {
                    (t.bubble_show_all)(total)
                };
                if ui.small_button(label).clicked() {
                    ui.data_mut(|d| d.insert_temp(open_id, !open));
                }
            }
            crate::chat::rich::message::attached_image_previews(
                ui,
                cache,
                media,
                cwd,
                owner,
                m.id,
                &m.content_text,
            );
            clicked
        },
    )
}

/// The id segment `index` of a multi-session message's rich blocks go by.
pub(crate) fn segment_id(message: uuid::Uuid, index: usize) -> uuid::Uuid {
    uuid::Uuid::from_u128(message.as_u128().wrapping_add(index as u128))
}

#[derive(Default)]
pub(super) struct Broadcasts;

impl egui::cache::ComputerMut<&str, std::sync::Arc<Vec<xade_core::TextSegment>>> for Broadcasts {
    fn compute(&mut self, text: &str) -> std::sync::Arc<Vec<xade_core::TextSegment>> {
        std::sync::Arc::new(xade_core::split_broadcast_segments(text))
    }
}

/// Renders an assistant message in a multi-session member tab, framing `<broadcast>` segments
/// distinctly from user-only plain text.
pub(super) fn render_multi_assistant(
    ui: &mut egui::Ui,
    view: &mut RichView<'_>,
    chat: &Chat<'_>,
    id: uuid::Uuid,
    text: &str,
    (sender, team_handles): (&str, &[String]),
) -> Option<ChatLink> {
    let segs = ui.memory_mut(|m| {
        m.caches
            .cache::<egui::cache::FrameCache<std::sync::Arc<Vec<xade_core::TextSegment>>, Broadcasts>>()
            .get(text)
            .clone()
    });
    if segs.is_empty() {
        return card::message(ui, view, chat, id, text);
    }
    let mut clicked = None;
    for (idx, seg) in segs.iter().enumerate() {
        let seg_id = segment_id(id, idx);
        let seg_clicked = match seg {
            xade_core::TextSegment::Plain(body) => card::message(ui, view, chat, seg_id, body),
            xade_core::TextSegment::Broadcast {
                targets,
                content: body,
                ..
            } => {
                // The label shows who actually received it, including a self-only message
                // addressed to its sender.
                let targets = match xade_core::resolve_targets(targets, team_handles, sender) {
                    xade_core::TargetResolution::All => Vec::new(),
                    xade_core::TargetResolution::Only(targets) => targets,
                    xade_core::TargetResolution::Nobody => vec![sender.to_string()],
                };
                let fill = if theme::message_containers() {
                    theme::glass(theme::broadcast_bg())
                } else {
                    Color32::TRANSPARENT
                };
                egui::Frame::new()
                    .fill(fill)
                    .stroke(egui::Stroke::new(1.0, theme::broadcast_border()))
                    .corner_radius(theme::MESSAGE_BOX_RADIUS)
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(if targets.is_empty() {
                                crate::i18n::t().chat.bubble_broadcast_to.to_string()
                            } else {
                                (crate::i18n::t().chat.bubble_broadcast_to_members)(
                                    &crate::windows::multi::handles_label(&targets),
                                )
                            })
                            .small()
                            .strong()
                            .color(theme::text_muted()),
                        );
                        view.message(ui, seg_id, body)
                    })
                    .inner
            }
        };
        if clicked.is_none() {
            clicked = seg_clicked;
        }
        if idx + 1 < segs.len() {
            ui.add_space(4.0);
        }
    }
    clicked
}

/// Whose avatar an assistant message gets: its own provider (copied fork history), else the
/// session's.
pub(super) fn avatar_provider(m: &Message, session: ProviderId) -> ProviderId {
    m.provider_id.unwrap_or(session)
}

/// Above a guest's review: who wrote it, tagged so it reads as a review of the changes.
pub(super) fn review_header(ui: &mut egui::Ui, m: &Message, names: &[(ProviderId, &'static str)]) {
    let fallback = crate::i18n::t().windows.session_agent_fallback;
    let name = m
        .provider_id
        .and_then(|id| names.iter().find(|(p, _)| *p == id))
        .map_or(fallback, |(_, name)| *name);
    ui.horizontal(|ui| {
        ui.label(RichText::new(name).strong());
        crate::ui::controls::badge(ui, crate::i18n::t().chat.review_badge, theme::text_muted());
        // What the review spent; absent for old reviews and providers that report none.
        if let Some(u) = xade_runtime::parse_review_usage(m.tool_payload_json.as_deref()) {
            let tokens = crate::chat::composer::fmt_tokens(u.total());
            ui.label(
                RichText::new((crate::i18n::t().chat.review_tokens)(&tokens))
                    .small()
                    .color(theme::text_muted()),
            )
            .on_hover_text(crate::chat::composer::breakdown(
                u.input_tokens,
                u.output_tokens,
                u.cache_read_tokens,
            ));
        }
    });
}

/// Below a guest's review: the prompt its reviewer suggests, if it kept one, in a square block
/// with a button; returns the prompt when the button was clicked.
pub(super) fn suggested_prompt_card(ui: &mut egui::Ui, m: &Message) -> Option<String> {
    let prompt = xade_runtime::parse_review_suggested_prompt(m.tool_payload_json.as_deref())?;
    let t = &crate::i18n::t().chat;
    let mut used = false;
    ui.add_space(6.0);
    egui::Frame::new()
        .fill(theme::glass(theme::bg_raised()))
        .stroke(egui::Stroke::new(1.0, theme::border()))
        .corner_radius(theme::CARD_RADIUS)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(t.suggested_prompt_title)
                    .small()
                    .strong()
                    .color(theme::text_muted()),
            );
            ui.add_space(2.0);
            ui.label(&prompt);
            ui.add_space(4.0);
            used = ui
                .add(crate::ui::controls::secondary_button(
                    t.suggested_prompt_use,
                ))
                .clicked();
        });
    used.then_some(prompt)
}

/// Side of the CLI mark beside a message.
pub(crate) const AVATAR: f32 = 20.0;

/// The column a mark takes beside a reply or a turn card, `height` tall: the mark's width, and a
/// pixel more before what it signs.
pub(crate) fn mark_column(ui: &mut egui::Ui, height: f32) -> egui::Rect {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(AVATAR, height), egui::Sense::hover());
    ui.add_space(1.0);
    rect
}

/// The assistant avatar beside `body`, which draws the text.
pub(super) fn assistant(
    ui: &mut egui::Ui,
    provider: ProviderId,
    body: impl FnOnce(&mut egui::Ui) -> Option<ChatLink>,
) -> Option<ChatLink> {
    ui.horizontal_top(|ui| {
        let rect = mark_column(ui, AVATAR);
        if let Some(tex) = cli_symbol(ui.ctx(), provider) {
            egui::Image::new(&tex).paint_at(ui, rect);
        }
        crate::settings::background::backed(ui, body)
    })
    .inner
}
