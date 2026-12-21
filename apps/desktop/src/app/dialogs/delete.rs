//! Confirm modal before deleting a session or multi-session forever.

use egui::RichText;
use xade_core::{MultiSessionId, ProviderId, SessionId, TeamId};
use xade_runtime::ManagerCmd;

use crate::app::App;
use crate::settings::theme;

/// Minimum width of the modal's content.
const MIN_WIDTH: f32 = 480.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PendingDeleteTarget {
    Session(SessionId),
    Multi(MultiSessionId),
    /// A saved team; its chats stay.
    Team(TeamId),
}

/// A session or multi-session waiting for the user to confirm its deletion.
pub struct PendingDelete {
    pub target: PendingDeleteTarget,
    pub title: String,
    pub provider: ProviderId,
}

/// What the CLI keeps of the session, which Delete removes too; `None` when the CLI has no way to
/// delete it (Copilot keeps its own copy).
fn history(provider: ProviderId) -> Option<&'static str> {
    let t = &crate::i18n::t().app;
    match provider {
        ProviderId::Claude => Some(t.delete_history_claude),
        ProviderId::Antigravity => Some(t.delete_history_antigravity),
        ProviderId::Codex => Some(t.delete_history_codex),
        // Local chats run through OpenCode, which keeps (and deletes) their history.
        ProviderId::OpenCode | ProviderId::Local => Some(t.delete_history_opencode),
        ProviderId::Grok => Some(t.delete_history_grok),
        ProviderId::Copilot => None,
    }
}

/// The confirmation text for a single session.
fn session_body(title: &str, provider: ProviderId) -> String {
    let t = &crate::i18n::t().app;
    match history(provider) {
        Some(history) => (t.delete_session_body)(title, history),
        None => (t.delete_session_body_kept)(title),
    }
}

/// Draws the modal when one is pending; Delete sends the command, Cancel or Esc drops it.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(p) = app.pending_delete.as_ref() else {
        return;
    };
    let t = &crate::i18n::t().app;
    let is_multi = matches!(p.target, PendingDeleteTarget::Multi(_));
    let title = if p.title.is_empty() {
        if is_multi {
            t.delete_untitled_multi
        } else {
            t.delete_untitled_session
        }
    } else {
        &p.title
    };
    let (heading, body) = if matches!(p.target, PendingDeleteTarget::Team(_)) {
        (t.delete_team_title, (t.delete_team_body)(&p.title))
    } else if is_multi {
        (t.delete_multi_title, (t.delete_multi_body)(title))
    } else {
        (t.delete_session_title, session_body(title, p.provider))
    };
    let (mut delete, mut cancel) = (false, false);
    let resp = crate::ui::modal(ctx, egui::Id::unique("confirm_delete_session"))
        .strip(theme::danger())
        .show(ctx, |ui| {
            ui.set_min_width(MIN_WIDTH);
            ui.label(theme::title(heading, 18.0));
            ui.add_space(6.0);
            ui.label(body);
            ui.add_space(12.0);
            crate::ui::modal_actions(ui, |ui| {
                delete = ui
                    .add(
                        egui::Button::new(RichText::new(t.delete_button).color(theme::bg_app()))
                            .fill(theme::danger()),
                    )
                    .clicked();
                cancel = ui.button(t.dialog_cancel).clicked();
            });
        });
    if delete {
        if let Some(p) = app.pending_delete.take() {
            match p.target {
                PendingDeleteTarget::Session(id) => {
                    let _ = app
                        .cmd_tx
                        .send(ManagerCmd::DeleteSession { session_id: id });
                }
                PendingDeleteTarget::Multi(id) => {
                    let _ = app.cmd_tx.send(ManagerCmd::DeleteMulti { multi_id: id });
                }
                PendingDeleteTarget::Team(id) => {
                    let _ = app.cmd_tx.send(ManagerCmd::DeleteTeam(id));
                }
            }
        }
    } else if cancel || resp.should_close() {
        app.pending_delete = None;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn modal_names_the_session_and_escape_cancels() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("xade-del-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
        app.cmd_tx = tx;
        app.pending_delete = Some(PendingDelete {
            target: PendingDeleteTarget::Session(SessionId::new()),
            title: "Fix the parser".into(),
            provider: ProviderId::Claude,
        });
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 700.0),
                )),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_pass(input, |ctx| show(app, ctx));
            out.textures_delta.clear();
            out
        };
        frame(&mut app, vec![]);
        let out = frame(&mut app, vec![]);
        fn texts(s: &egui::Shape, out: &mut String) {
            match s {
                egui::Shape::Text(t) => out.push_str(t.galley.text()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
                _ => {}
            }
        }
        let mut all = String::new();
        out.shapes.iter().for_each(|c| texts(&c.shape, &mut all));
        assert!(all.contains("Delete session forever?") && all.contains("Fix the parser"));
        assert!(all.contains("can't be undone") && all.contains("Cancel"));
        assert!(app.pending_delete.is_some());
        let esc = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, vec![esc]);
        assert!(app.pending_delete.is_none() && cmds.try_recv().is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_history_named_follows_the_provider() {
        assert_eq!(history(ProviderId::Claude), Some("Claude Code transcript"));
        assert_eq!(
            history(ProviderId::Antigravity),
            Some("Antigravity history")
        );
        assert_eq!(history(ProviderId::Codex), Some("Codex history"));
        assert_eq!(history(ProviderId::OpenCode), Some("OpenCode history"));
        assert_eq!(history(ProviderId::Local), Some("OpenCode history"));
        assert_eq!(history(ProviderId::Grok), Some("Grok history"));
        assert_eq!(
            history(ProviderId::Copilot),
            None,
            "Copilot cannot delete its copy"
        );
    }

    #[test]
    fn copilot_does_not_claim_its_history_is_deleted() {
        let body = session_body("Fix it", ProviderId::Copilot);
        assert!(
            body.contains("Copilot keeps its own copy in ~/.copilot"),
            "{body}"
        );
        assert!(!body.contains("will be deleted"), "{body}");
        let body = session_body("Fix it", ProviderId::Grok);
        assert!(body.contains("its Grok history will be deleted"), "{body}");
    }
}
