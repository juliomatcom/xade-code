//! "Improve with AI" in the corner of the Instructions editor: a read-only turn (`ManagerCmd::AskReadOnly`)
//! on the model of the chat in use rewrites the team's instructions to say the same more clearly.
//! The result takes the editor's place and nothing is written until the user saves; Undo puts back
//! what they had, and closing the dialog stops a turn.

use tokio::sync::{oneshot, watch};
use xade_core::ProviderId;

use super::*;
use crate::app::UiMsg;
use crate::settings::config;

/// Where the improvement of the instructions stands for the team the dialog shows.
#[derive(Default)]
pub(crate) struct ImproveState {
    /// Stamps each request; an answer for an older one is dropped.
    generation: u64,
    /// The turn in flight; aborting it drops its answer, which stops the turn.
    running: Option<tokio::task::JoinHandle<()>>,
    /// The instructions before the last improvement and as it left them. Undo is offered while
    /// the editor still holds the latter.
    undo: Option<(String, String)>,
    pub(super) error: Option<String>,
}

impl Drop for ImproveState {
    fn drop(&mut self) {
        self.stop();
    }
}

impl ImproveState {
    pub(super) fn running(&self) -> bool {
        self.running.is_some()
    }

    pub(super) fn stop(&mut self) {
        if let Some(task) = self.running.take() {
            task.abort();
        }
    }

    /// The improved text of request `generation`; `None` for a stale answer or a failed turn,
    /// whose reason is kept to show.
    fn on_answer(&mut self, generation: u64, answer: Result<String, String>) -> Option<String> {
        if generation != self.generation || self.running.is_none() {
            return None;
        }
        self.running = None;
        match answer {
            Ok(text) => {
                self.error = None;
                Some(unfenced(&text))
            }
            Err(e) => {
                self.error = Some(e);
                None
            }
        }
    }

    /// A turn under way, as the dialog tests need one.
    #[cfg(test)]
    pub(super) fn busy(rt: &tokio::runtime::Handle) -> Self {
        let mut state = ImproveState::default();
        state.generation = 1;
        state.running = Some(rt.spawn(std::future::pending()));
        state
    }

    /// Whether `current`, the editor's text, is still what the last improvement left.
    pub(super) fn can_undo(&self, current: &str) -> bool {
        self.undo
            .as_ref()
            .is_some_and(|(_, after)| after == current)
    }
}

/// `text` without one code fence around all of it, which models like to add.
pub(super) fn unfenced(text: &str) -> String {
    let text = text.trim();
    let inner = text
        .strip_prefix("```")
        .and_then(|rest| rest.split_once('\n'))
        .and_then(|(_, body)| body.trim_end().strip_suffix("```"));
    inner.unwrap_or(text).trim().to_string()
}

/// The whole prompt: the base text, the handles and the instructions as the user wrote them.
pub(super) fn improve_prompt(base: &str, handles: &[String], current: &str) -> String {
    let tagged: Vec<String> = handles.iter().map(|h| format!("#{h}")).collect();
    format!(
        "{}\n\nThe team's members, by handle: {}\n\nThe instructions to improve:\n<instructions>\n{}\n</instructions>\n",
        base.trim(),
        tagged.join(", "),
        current.trim()
    )
}

/// Puts `text` in the editor, its blocks given to the members with those handles, on the part
/// that was shown when it still exists. What is on disk, and a save or a conflict under way, stay
/// as they were: nothing is saved until the user saves.
fn replace(doc: &mut InstructionsDoc, text: &str, handles: &[String]) {
    let mut new = InstructionsDoc::from_loaded(text, doc.hash, handles);
    new.saved = std::mem::take(&mut doc.saved);
    new.saving = doc.saving.take();
    new.conflict = doc.conflict;
    new.part = match doc.part {
        Part::Member(row) if row < new.blocks.len() => Part::Member(row),
        Part::Orphan(n) if n < new.orphans.len() => Part::Orphan(n),
        _ => Part::Everyone,
    };
    *doc = new;
}

impl TeamsModal {
    /// An answer from the runtime for team `team`: the improved instructions go in the editor.
    pub fn on_improved(&mut self, team: TeamId, generation: u64, answer: Result<String, String>) {
        if self.form.as_ref().is_none_or(|f| f.id != team) {
            return;
        }
        let handles = self.handles();
        let (Some(state), Some(doc)) = (self.improve.as_mut(), self.instructions.as_mut()) else {
            return;
        };
        let Some(improved) = state.on_answer(generation, answer) else {
            return;
        };
        let before = doc.text(&handles);
        replace(doc, &improved, &handles);
        let after = doc.text(&handles);
        state.undo = (before != after).then_some((before, after));
    }

    /// Puts back what the editor held before the last improvement, unless it was edited since.
    pub(super) fn undo_improve(&mut self) {
        let handles = self.handles();
        let (Some(state), Some(doc)) = (self.improve.as_mut(), self.instructions.as_mut()) else {
            return;
        };
        if !state.can_undo(&doc.text(&handles)) {
            return;
        }
        if let Some((before, _)) = state.undo.take() {
            replace(doc, &before, &handles);
        }
    }
}

/// The model a turn runs on: its provider, and its model and effort when a chat names them.
pub(super) struct Target {
    pub(super) provider: ProviderId,
    model_id: Option<String>,
    effort: Option<Effort>,
    /// What the button's tip calls it.
    pub(super) name: String,
}

impl App {
    /// The model of the moment: the one of the chat in use, else the provider a new chat would
    /// start on, on the model it last used. `None` when no provider can run.
    pub(super) fn improve_target(&self) -> Option<Target> {
        let usable = self.review_targets();
        let usable = |p: ProviderId| usable.iter().any(|(id, _)| *id == p);
        let chat = self
            .focused_session()
            .or_else(|| {
                self.last_chat
                    .and_then(crate::workspace::WindowKind::session)
            })
            .and_then(|id| self.sessions.get(&id))
            .map(|vm| &vm.session)
            .filter(|s| usable(s.provider_id));
        if let Some(session) = chat {
            let models = self.provider_models(session.provider_id);
            let model = models
                .iter()
                .find(|m| m.id == session.model_id)
                .map_or(session.model_id.as_str(), |m| m.label.as_str());
            return Some(Target {
                provider: session.provider_id,
                model_id: Some(session.model_id.clone()),
                effort: Some(session.effort),
                name: format!("{} {model}", self.provider_name(session.provider_id)),
            });
        }
        let provider = self.new_provider().filter(|p| usable(*p))?;
        Some(Target {
            provider,
            model_id: None,
            effort: None,
            name: self.provider_name(provider).to_string(),
        })
    }

    /// Sends the instructions to the model of the moment; its answer comes back as
    /// `UiMsg::TeamImproved`.
    pub(super) fn improve_team_instructions(&mut self, modal: &mut TeamsModal) {
        let handles = modal.handles();
        let Some(current) = modal
            .instructions
            .as_ref()
            .map(|doc| doc.text(&handles))
            .filter(|text| !text.trim().is_empty())
        else {
            return;
        };
        let (Some(team), Some(target)) = (modal.form.as_ref().map(|f| f.id), self.improve_target())
        else {
            return;
        };
        let state = modal.improve.get_or_insert_with(ImproveState::default);
        state.stop();
        state.generation += 1;
        state.error = None;
        let generation = state.generation;
        // The turn reads nothing it needs; a workspace the user has open is the folder it runs in.
        let cwd = self
            .memory_workspace()
            .map(|place| place.cwd)
            .unwrap_or_else(std::env::temp_dir);
        let path = self.settings_path().and_then(|p| {
            p.parent()
                .map(|dir| dir.join(&self.config.team_instructions_prompt))
        });
        let (cmd_tx, bridge) = (self.cmd_tx.clone(), self.bridge.clone());
        state.running = Some(self.rt.spawn(async move {
            let read = tokio::task::spawn_blocking(move || {
                config::read_team_instructions_prompt(path.as_deref())
            })
            .await;
            let (base, warning) = read.unwrap_or_else(|e| {
                let bundled = config::BUNDLED_TEAM_INSTRUCTIONS_PROMPT.to_string();
                (bundled, Some(e.to_string()))
            });
            if let Some(warning) = warning {
                bridge.send(UiMsg::Warn(warning));
            }
            let prompt = improve_prompt(&base, &handles, &current);
            let t = &crate::i18n::t().agents;
            let (reply, answer) = oneshot::channel();
            let (_keep_open, cancel) = watch::channel(false);
            let sent = cmd_tx.send(ManagerCmd::AskReadOnly {
                provider: target.provider,
                model_id: target.model_id,
                effort: target.effort,
                cwd,
                prompt,
                cancel,
                reply,
            });
            let answer = match sent {
                Ok(()) => answer
                    .await
                    .unwrap_or_else(|_| Err(t.teams_improve_stopped.to_string()))
                    .map(|out| out.text),
                Err(_) => Err(t.teams_improve_stopped.to_string()),
            };
            bridge.send(UiMsg::TeamImproved {
                team,
                generation,
                answer,
            });
        }));
    }
}

/// Height of the buttons over the editor's corner, and their distance from it and each other.
const SIDE: f32 = 28.0;
const INSET: f32 = 8.0;
const GAP: f32 = 4.0;
/// Room at the sides of the label, and the side of the spinner before it while the model works.
const PAD: f32 = 10.0;
const SPIN: f32 = 14.0;

/// What a corner button shows.
enum Face<'a> {
    Label {
        text: std::sync::Arc<egui::Galley>,
        spinning: bool,
    },
    Glyph(&'a str),
}

/// "Improve with AI", and Undo beside it after an improvement, over the bottom right corner of
/// the editor's visible area `view`. `text` is the editor's whole text.
pub(super) fn corner(
    app: &App,
    ui: &mut egui::Ui,
    view: egui::Rect,
    state: Option<&ImproveState>,
    text: &str,
    actions: &mut Vec<Action>,
) {
    let t = &crate::i18n::t().agents;
    let running = state.is_some_and(ImproveState::running);
    let label = if running {
        t.teams_improving_label
    } else {
        t.teams_improve_label
    };
    let font = egui::TextStyle::Button.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, egui::Color32::PLACEHOLDER);
    let spin = if running { SPIN + GAP } else { 0.0 };
    let width = (galley.size().x + spin + 2.0 * PAD).ceil();
    let main = egui::Rect::from_min_size(
        view.right_bottom() - egui::vec2(INSET + width, INSET + SIDE),
        egui::vec2(width, SIDE),
    );
    let face = Face::Label {
        text: galley,
        spinning: running,
    };
    if running {
        if corner_button(ui, main, face, label, t.teams_improving, true).clicked() {
            actions.push(Action::StopImprove);
        }
        return;
    }
    let (tip, enabled) = match app.improve_target() {
        None => (t.teams_no_provider.to_string(), false),
        Some(_) if text.trim().is_empty() => (t.teams_improve_empty.to_string(), false),
        Some(target) => ((t.teams_improve)(&target.name), true),
    };
    if corner_button(ui, main, face, label, &tip, enabled).clicked() {
        actions.push(Action::Improve);
    }
    if state.is_some_and(|s| s.can_undo(text)) {
        let undo = egui::Rect::from_min_size(
            main.left_top() - egui::vec2(GAP + SIDE, 0.0),
            egui::Vec2::splat(SIDE),
        );
        let (face, name) = (Face::Glyph(icons::REWIND), t.teams_improve_undo);
        if corner_button(ui, undo, face, name, name, true).clicked() {
            actions.push(Action::UndoImprove);
        }
    }
}

/// A button painted at `rect`, over whatever is there. `name` is its accessible name and `tip`
/// its hover text.
fn corner_button(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    face: Face<'_>,
    name: &str,
    tip: &str,
    enabled: bool,
) -> egui::Response {
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let resp = ui.interact(
        rect,
        ui.scope_id().with(("improve_corner", rect.left() as i32)),
        sense,
    );
    if ui.is_rect_visible(rect) {
        let radius = egui::CornerRadius::same(theme::BUTTON_RADIUS);
        let fill = if enabled && resp.is_pointer_button_down_on() {
            theme::bg_active()
        } else if enabled && resp.hovered() {
            theme::bg_hover()
        } else {
            theme::bg_raised()
        };
        // Filled and outlined even at rest: the text of the editor runs under it.
        ui.painter().rect(
            rect,
            radius,
            fill,
            egui::Stroke::new(1.0, theme::border()),
            egui::StrokeKind::Inside,
        );
        let color = if !enabled {
            theme::text_ignored()
        } else if resp.hovered() {
            theme::text()
        } else {
            theme::text_muted()
        };
        match face {
            Face::Label { text, spinning } => {
                let mut left = rect.left() + PAD;
                if spinning {
                    let at = egui::pos2(left, rect.center().y - SPIN / 2.0);
                    let spinner = egui::Rect::from_min_size(at, egui::Vec2::splat(SPIN));
                    crate::ui::paint_spinner(ui.painter(), spinner);
                    left += SPIN + GAP;
                }
                let at = egui::pos2(left, rect.center().y - text.size().y / 2.0);
                ui.painter().galley(at, text, color);
            }
            Face::Glyph(glyph) => {
                let size = crate::settings::config::DEFAULT_FONT_SIZE;
                controls::paint_centered_glyph(ui, rect, glyph, size, color);
            }
        }
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    let resp = if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    };
    resp.on_hover_text(tip)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn handles() -> Vec<String> {
        vec!["lead".to_string(), "m-1".to_string()]
    }

    fn running(state: &mut ImproveState, rt: &tokio::runtime::Runtime) {
        state.generation += 1;
        state.running = Some(rt.spawn(std::future::pending()));
    }

    #[test]
    fn an_answer_to_an_older_request_is_dropped() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut state = ImproveState::default();
        running(&mut state, &rt);
        running(&mut state, &rt);
        assert_eq!(state.on_answer(1, Ok("old".into())), None);
        assert!(state.running(), "the newer request still runs");
        // A fence around the whole answer goes.
        assert_eq!(
            state.on_answer(2, Ok("```markdown\nBe brief.\n```".into())),
            Some("Be brief.".to_string())
        );
        assert!(!state.running());
        // A turn that failed keeps its reason, and nothing to apply.
        running(&mut state, &rt);
        assert_eq!(state.on_answer(3, Err("It was cancelled.".into())), None);
        assert_eq!(state.error.as_deref(), Some("It was cancelled."));
    }

    #[test]
    fn the_prompt_carries_the_handles_and_what_the_user_wrote() {
        let prompt = improve_prompt("Improve it.\n", &handles(), "  lead plans, rest build \n");
        let order = [
            "Improve it.",
            "#lead, #m-1",
            "<instructions>\nlead plans, rest build\n</instructions>",
        ];
        let at: Vec<usize> = order
            .iter()
            .map(|part| prompt.find(part).unwrap())
            .collect();
        assert!(at.windows(2).all(|w| w[0] < w[1]), "{prompt}");
    }

    #[test]
    fn an_improvement_takes_the_editor_gives_each_member_its_block_and_can_be_undone() {
        let handles = handles();
        let mut doc = InstructionsDoc::from_loaded("lead plans, m-1 builds", 7, &handles);
        doc.saved = "on disk".to_string();
        doc.part = Part::Member(1);
        let before = doc.text(&handles);
        replace(
            &mut doc,
            "Work as one.\n\n[#m-1]\nBuild and report.",
            &handles,
        );
        assert_eq!(doc.common, "Work as one.");
        assert_eq!(doc.blocks[1], "Build and report.");
        assert_eq!(doc.part, Part::Member(1), "the chip stays picked");
        assert_eq!(
            (doc.saved.as_str(), doc.hash),
            ("on disk", 7),
            "nothing was saved"
        );
        assert!(doc.dirty(&handles));

        let mut state = ImproveState::default();
        state.undo = Some((before.clone(), doc.text(&handles)));
        assert!(state.can_undo(&doc.text(&handles)));
        // Edited since: Undo would throw the edit away, so it is no longer offered.
        assert!(!state.can_undo("Work as one, quickly."));
        replace(&mut doc, &before, &handles);
        assert_eq!(doc.common, "lead plans, m-1 builds");
    }
}
