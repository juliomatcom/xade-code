//! The transcript cache, tool-run grouping and row layout.

use super::*;

/// What the transcript draws from its messages, worked out when a message arrives instead of
/// every frame. Messages are only ever appended, so their count and the last id tell when.
#[derive(Default)]
pub struct TranscriptCache {
    pub(super) key: Option<(usize, Option<uuid::Uuid>)>,
    /// Index of each call's result, by `tool_use_id`.
    pub(super) results: HashMap<String, usize>,
    /// For each message, the tool run it belongs to, as `(first, last)`.
    pub(super) run_of: Vec<Option<(usize, usize)>>,
    /// For each message, whether the next one that draws is a tool call.
    pub(super) next_is_call: Vec<bool>,
    pub(super) last_reply: Option<usize>,
    pub(super) newest: Option<time::OffsetDateTime>,
    /// Subagent calls (`Task` / `Agent`) without a result yet.
    pub(super) open_subagents: usize,
}

impl TranscriptCache {
    pub fn sync(&mut self, messages: &[Message]) {
        let key = (messages.len(), messages.last().map(|m| m.id));
        if self.key == Some(key) {
            return;
        }
        self.key = Some(key);
        self.results = messages
            .iter()
            .enumerate()
            .filter(|(_, m)| m.role == Role::ToolResult)
            .filter_map(|(i, m)| Some((m.tool_use_id.clone()?, i)))
            .collect();
        self.run_of = vec![None; messages.len()];
        for (a, b) in tool_runs(messages) {
            self.run_of[a..=b].fill(Some((a, b)));
        }
        self.next_is_call = vec![false; messages.len()];
        let mut next = false;
        for (i, m) in messages.iter().enumerate().rev() {
            self.next_is_call[i] = next;
            if m.role != Role::ToolResult {
                next = m.role == Role::ToolCall;
            }
        }
        // A guest's review is not the model's reply.
        self.last_reply = messages
            .iter()
            .rposition(|m| m.role == Role::Assistant && !is_diff_review(m));
        self.newest = messages.iter().map(|m| m.created_at).max();
        self.open_subagents = messages
            .iter()
            .filter(|m| m.role == Role::ToolCall)
            .filter(|m| matches!(m.tool_name.as_deref(), Some("Task" | "Agent")))
            .filter(|m| {
                m.tool_use_id
                    .as_deref()
                    .is_some_and(|t| !self.results.contains_key(t))
            })
            .count();
    }

    /// The newest message's time, as of the last `sync`.
    pub fn newest(&self) -> Option<time::OffsetDateTime> {
        self.newest
    }

    /// Subagent calls without a result, as of the last `sync`.
    pub fn open_subagents(&self) -> usize {
        self.open_subagents
    }
}

/// Runs of two or more consecutive tool calls other than code changes and questions (their
/// results interleaved), as `(first, last)` message indexes. Anything else ends a run: code
/// changes keep their own review card, and a question shows what was answered.
pub(super) fn tool_runs(messages: &[Message]) -> Vec<(usize, usize)> {
    let groupable = |m: &Message| {
        let name = m.tool_name.as_deref().unwrap_or("");
        m.role == Role::ToolCall
            && !crate::workspace::diff::model::is_code_change(name)
            && name != xade_core::question::TOOL
    };
    let mut runs = Vec::new();
    let mut i = 0;
    while i < messages.len() {
        if !groupable(&messages[i]) {
            i += 1;
            continue;
        }
        let (start, mut end, mut calls) = (i, i, 0);
        while i < messages.len()
            && (groupable(&messages[i]) || messages[i].role == Role::ToolResult)
        {
            if groupable(&messages[i]) {
                calls += 1;
            }
            end = i;
            i += 1;
        }
        if calls >= 2 {
            runs.push((start, end));
        }
    }
    runs
}

/// A message's height before it is first drawn: a line for a card, else a guess from its length.
pub(super) fn estimate(m: &Message, grouped: bool, width: f32) -> f32 {
    match m.role {
        Role::User | Role::Assistant if !grouped => {
            let lines = m.content_text.len() as f32 / (width / 8.0).max(20.0);
            (42.0 + lines * 18.0).clamp(50.0, 606.0)
        }
        _ => 34.0,
    }
}

/// One transcript row in its own scope, so its allocated rect is observable in tests.
pub(super) fn row(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) -> egui::Rect {
    #[cfg(test)]
    let painted = probe::start(ui);
    let rect = ui.scope(add).response.rect;
    #[cfg(test)]
    probe::finish(ui, painted, rect);
    rect
}

/// The clock time, the full date and the date with minute of a message, in the machine's
/// timezone. `tz` is a parameter so tests do not depend on the machine's.
pub(crate) fn time_labels<Tz: chrono::TimeZone>(
    at: time::OffsetDateTime,
    tz: &Tz,
) -> Option<(String, String, String)>
where
    Tz::Offset: std::fmt::Display,
{
    let local = chrono::DateTime::from_timestamp(at.unix_timestamp(), 0)?.with_timezone(tz);
    Some((
        local.format("%H:%M").to_string(),
        local.format("%a %-d %b %Y, %H:%M:%S").to_string(),
        local.format("%-d %b %Y, %H:%M").to_string(),
    ))
}

#[derive(Default)]
pub(crate) struct Clock;

impl egui::cache::ComputerMut<time::OffsetDateTime, Option<(String, String, String)>> for Clock {
    fn compute(&mut self, at: time::OffsetDateTime) -> Option<(String, String, String)> {
        time_labels(at, &chrono::Local)
    }
}

/// A message's time, small and right-aligned on its own line above the message; hovering it
/// shows the date as well. Then `body` draws the message in the full width.
pub(crate) fn with_time<R>(
    ui: &mut egui::Ui,
    at: time::OffsetDateTime,
    body: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    with_time_and(ui, at, None, body)
}

/// Like `with_time`, with a Rewind button left of the time when `rewind` is given; it
/// is set when the button is clicked. It shares the time's line, so the message never moves.
pub(crate) fn with_time_and<R>(
    ui: &mut egui::Ui,
    at: time::OffsetDateTime,
    rewind: Option<&mut bool>,
    body: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    // Formatted once while the message is drawn, not every frame.
    let labels = ui.memory_mut(|mem| {
        mem.caches
            .cache::<egui::cache::FrameCache<Option<(String, String, String)>, Clock>>()
            .get(at)
            .clone()
    });
    if let Some((clock, full, _)) = labels {
        // As tall with the button as without, so the message stays where it is.
        let line = egui::vec2(ui.available_width(), crate::ui::controls::pill_height(ui));
        let layout = egui::Layout::right_to_left(egui::Align::Center);
        ui.allocate_ui_with_layout(line, layout, |ui| {
            ui.set_min_height(line.y);
            ui.add(egui::Label::new(
                RichText::new(clock).small().color(theme::text_muted()),
            ))
            .on_hover_text(full);
            if let Some(rewind) = rewind {
                let t = &crate::i18n::t().chat;
                let label = crate::ui::icons::with(crate::ui::icons::REWIND, t.bubble_rewind);
                let button = ui
                    .add(crate::ui::controls::pill_button(label))
                    .on_hover_text(t.bubble_rewind_tip)
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                *rewind |= button.clicked();
            }
        });
    }
    body(ui)
}

/// Where the conversation went on with another provider: the first message after each change, the
/// provider before it and the one after. `session` wrote the messages that name no provider.
pub(super) fn provider_changes(
    messages: &[Message],
    session: ProviderId,
) -> Vec<(usize, (ProviderId, ProviderId))> {
    let mut changes = Vec::new();
    let mut last = None;
    for (i, m) in messages.iter().enumerate() {
        // A guest's review is an aside: the session's provider goes on after it.
        if is_diff_review(m) {
            continue;
        }
        let author = m.provider_id.unwrap_or(session);
        if let Some(before) = last.replace(author).filter(|p| *p != author) {
            changes.push((i, (before, author)));
        }
    }
    changes
}

/// A review a guest provider wrote about the session's uncommitted changes: it sits between
/// turns, outside their changes cards and not among the model's own replies.
pub fn is_diff_review(m: &Message) -> bool {
    m.role == Role::Assistant && m.tool_name.as_deref() == Some(xade_runtime::DIFF_REVIEW_TOOL)
}
