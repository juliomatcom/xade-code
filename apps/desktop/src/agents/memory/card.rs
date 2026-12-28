//! The cards memory tags are drawn as in a chat, and the answer to `/remember` and
//! `/forget` above the message box.

use std::sync::Arc;

use egui::{Color32, RichText};
use uuid::Uuid;
use xade_core::{MemoryRejectReason, MemoryScope, MemoryTag, MultiSessionId, SessionId};

use crate::agents::memory::{
    parts, CardId, CardState, Outcome, Part, Place, SharedMemory, NOTICE_TTL,
};
use crate::chat::rich::message::RichView;
use crate::chat::rich::path_links::ChatLink;
use crate::settings::theme;
use crate::ui::controls;
use crate::workspace::WindowKind;

/// The chat a message belongs to.
pub struct Chat<'a> {
    pub place: &'a Place,
    /// `None` in a team's shared feed.
    pub session_id: Option<SessionId>,
    /// Set in a multi-session's chats.
    pub multi_id: Option<MultiSessionId>,
}

#[derive(Default)]
struct Splitter;

impl egui::cache::ComputerMut<(Uuid, &str), Option<Arc<Vec<Part>>>> for Splitter {
    fn compute(&mut self, (id, text): (Uuid, &str)) -> Option<Arc<Vec<Part>>> {
        parts(id, text).map(Arc::new)
    }
}

/// A finished assistant text, with its memory tags as cards while shared memory is on; returns a
/// clicked file path.
pub fn message(
    ui: &mut egui::Ui,
    view: &mut RichView<'_>,
    chat: &Chat<'_>,
    id: Uuid,
    text: &str,
) -> Option<ChatLink> {
    let Some(memory) = SharedMemory::active(ui.ctx()) else {
        return view.message(ui, id, text);
    };
    let split = ui.memory_mut(|m| {
        m.caches
            .cache::<egui::cache::FrameCache<Option<Arc<Vec<Part>>>, Splitter>>()
            .get((id, text))
            .clone()
    });
    let Some(split) = split else {
        return view.message(ui, id, text);
    };
    let mut clicked = None;
    for (i, part) in split.iter().enumerate() {
        if i > 0 {
            ui.add_space(4.0);
        }
        match part {
            Part::Text(part_id, body) => {
                let link = view.message(ui, *part_id, body);
                clicked = clicked.or(link);
            }
            Part::Card(card_id, tag) => {
                // A search neither counts nor marks a card's text.
                ui.push_id(("memory_card", card_id), |ui| {
                    card(ui, &memory, chat, *card_id, tag);
                });
            }
        }
    }
    clicked
}

fn frame(border: Color32) -> egui::Frame {
    egui::Frame::new()
        .fill(theme::bg_raised())
        .stroke(egui::Stroke::new(1.0, border))
        .corner_radius(egui::CornerRadius::same(theme::CARD_RADIUS))
        .inner_margin(egui::Margin::same(8))
}

fn muted(text: impl Into<String>) -> RichText {
    RichText::new(text).small().color(theme::text_muted())
}

fn card(ui: &mut egui::Ui, memory: &SharedMemory, chat: &Chat<'_>, id: CardId, tag: &MemoryTag) {
    let t = &crate::i18n::t().agents;
    let state = memory.lock().card(chat.place, id, tag);
    let (key, scope) = (tag.key(), tag.scope());
    if let CardState::Dismissed { undone } = state {
        let what = if undone {
            t.memory_undone
        } else {
            t.memory_dismissed
        };
        ui.label(muted((t.memory_with_key)(what, key)));
        return;
    }
    let forget = matches!(tag, MemoryTag::Forget { .. });
    let (badge, title, border, tint) = match &state {
        CardState::Proposal { .. } => {
            let question = if forget {
                t.memory_forget_question
            } else {
                t.memory_save_question
            };
            (
                t.memory_badge_proposal,
                question(scope.as_str()),
                theme::accent(),
                theme::accent(),
            )
        }
        CardState::Refused(MemoryRejectReason::NotASavedTeam) => (
            t.memory_badge,
            t.memory_not_saved_team.to_string(),
            theme::warn(),
            theme::warn(),
        ),
        CardState::Refused(reason) => (
            t.memory_badge,
            reason.to_string(),
            theme::warn(),
            theme::warn(),
        ),
        CardState::Applied { .. } => {
            let verb = if forget {
                t.memory_forgotten
            } else {
                t.memory_remembered
            };
            (
                t.memory_badge,
                (t.memory_with_key)(verb, key),
                theme::border(),
                theme::text_muted(),
            )
        }
        CardState::Superseded { .. } => (
            t.memory_badge,
            (t.memory_with_key)(t.memory_changed_since, key),
            theme::border(),
            theme::text_muted(),
        ),
        CardState::Loading | CardState::Dismissed { .. } => (
            t.memory_badge,
            key.to_string(),
            theme::border(),
            theme::text_muted(),
        ),
    };
    frame(border).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            controls::badge(ui, badge, tint);
            ui.label(RichText::new(title).small().strong().color(theme::text()));
            // A proposal's title already names the scope.
            if !matches!(state, CardState::Proposal { .. }) {
                ui.label(muted((t.memory_scope_label)(scope.as_str())));
            }
        });
        // A refused text may be a secret: it is not repeated.
        match (&state, tag) {
            (CardState::Refused(_), _) => {
                ui.label(muted(key));
            }
            (_, MemoryTag::Save { content, .. }) => {
                ui.add(egui::Label::new(format!("{key}: {content}")).wrap());
            }
            (CardState::Proposal { current: Some(now) }, MemoryTag::Forget { .. }) => {
                ui.add(egui::Label::new(format!("{key}: {now}")).wrap());
            }
            _ => {}
        }
        if let (CardState::Proposal { current: Some(now) }, false) = (&state, forget) {
            ui.add(egui::Label::new(muted((t.memory_replaces)(now))).wrap());
        }
        if let CardState::Superseded { current: now } = &state {
            ui.add(egui::Label::new(muted((t.memory_now)(now))).wrap());
        }
        ui.horizontal(|ui| match state {
            CardState::Proposal { .. } => {
                let verb = if forget {
                    t.memory_forget
                } else {
                    t.memory_save
                };
                if ui.add(controls::primary_button(verb)).clicked() {
                    memory.lock().accept(chat.session_id, chat.place, tag);
                }
                if ui.button(t.memory_dismiss).clicked() {
                    memory.lock().dismiss(id);
                }
            }
            CardState::Applied { can_undo } => {
                if can_undo && ui.button(t.memory_undo).clicked() {
                    let (session, place) = (chat.session_id, chat.place);
                    memory.lock().undo(session, place, scope, key, Some(id));
                }
                if ui.button(t.memory_open).clicked() {
                    memory.lock().open(scope, chat.place.clone());
                    ui.ctx().request_repaint();
                }
            }
            CardState::Refused(MemoryRejectReason::NotASavedTeam) => {
                // A single chat has no team to save.
                if let Some(multi_id) = chat.multi_id {
                    if ui.button(t.memory_save_team).clicked() {
                        memory.lock().request_team_save(multi_id);
                        ui.ctx().request_repaint();
                    }
                }
            }
            CardState::Refused(_) | CardState::Superseded { .. } => {
                if ui.button(t.memory_open).clicked() {
                    memory.lock().open(scope, chat.place.clone());
                    ui.ctx().request_repaint();
                }
            }
            CardState::Loading | CardState::Dismissed { .. } => {}
        });
    });
}

/// The answer to the last command typed in `window`, for a while.
pub fn notice(ui: &mut egui::Ui, window: WindowKind) {
    let Some(memory) = SharedMemory::active(ui.ctx()) else {
        return;
    };
    let Some(notice) = memory.lock().notice(window) else {
        return;
    };
    let t = &crate::i18n::t().agents;
    ui.ctx()
        .request_repaint_after(NOTICE_TTL.saturating_sub(notice.at.elapsed()));
    let key = &notice.key;
    let (text, color) = match &notice.outcome {
        Outcome::Saved(_) => (
            (t.memory_with_key)(t.memory_remembered, key),
            theme::accent(),
        ),
        Outcome::Removed => (
            (t.memory_with_key)(t.memory_forgotten, key),
            theme::accent(),
        ),
        Outcome::Missing => (
            (t.memory_missing)(notice.scope.as_str(), key),
            theme::warn(),
        ),
        Outcome::Refused(reason) => (reason.to_string(), theme::warn()),
    };
    frame(color).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            controls::badge(ui, t.memory_badge, color);
            ui.label(RichText::new(text).small().color(theme::text()));
            if notice.can_undo
                && ui
                    .add(crate::ui::controls::pill_button(t.memory_undo))
                    .clicked()
            {
                let mut state = memory.lock();
                state.undo(None, &notice.place, notice.scope, key, None);
                state.clear_notice(window);
            }
            // Without a saved team there is no team file to open.
            let has_file = notice.scope != MemoryScope::Team || notice.place.team.is_some();
            if has_file
                && ui
                    .add(crate::ui::controls::pill_button(t.memory_open))
                    .clicked()
            {
                memory.lock().open(notice.scope, notice.place.clone());
                ui.ctx().request_repaint();
            }
        });
    });
    ui.add_space(4.0);
}
