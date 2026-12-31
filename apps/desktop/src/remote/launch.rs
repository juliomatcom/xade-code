//! What the phone can start a new session with. The app publishes it while sharing; the relay
//! reads it on the runtime and creates sessions itself, so a minimized window never stalls a
//! phone's New chat.

use std::sync::Arc;

use xade_core::{AgentProvider, SavedTeam, Workspace};
use xade_remote::{HostMsg, RemoteModel, RemoteProvider, RemoteTeam, RemoteWorkspace};

use crate::app::App;

#[derive(Default, Clone)]
pub struct Launch {
    /// The open workspaces, in sidebar order.
    pub workspaces: Vec<Workspace>,
    /// The CLIs that passed their preflight.
    pub providers: Vec<Arc<dyn AgentProvider>>,
    /// `ModelLists::revision`: another one means that a provider may list more models.
    pub model_lists: u64,
    pub teams: Vec<SavedTeam>,
}

impl Launch {
    pub fn from_app(app: &App) -> Self {
        let ready = app.selectable_providers();
        Self {
            workspaces: app
                .home
                .workspaces
                .iter()
                .filter(|w| w.is_open)
                .cloned()
                .collect(),
            providers: app
                .providers
                .iter()
                .filter(|p| ready.contains(&p.id()))
                .cloned()
                .collect(),
            model_lists: app.model_lists.revision,
            teams: app.saved_teams.clone(),
        }
    }

    /// Whether the phone would see the same thing. Runs every frame while sharing: no allocation.
    pub fn same(&self, other: &Self) -> bool {
        self.workspaces.len() == other.workspaces.len()
            && self.workspaces.iter().zip(&other.workspaces).all(|(a, b)| {
                a.id == b.id && a.display_name == b.display_name && a.root_path == b.root_path
            })
            && self.providers.len() == other.providers.len()
            && self
                .providers
                .iter()
                .zip(&other.providers)
                .all(|(a, b)| a.id() == b.id())
            && self.model_lists == other.model_lists
            && self.teams == other.teams
    }

    pub fn wire(&self) -> HostMsg {
        HostMsg::Launchers {
            workspaces: self
                .workspaces
                .iter()
                .map(|w| RemoteWorkspace {
                    id: w.id.0.to_string(),
                    name: w.display_name.clone(),
                })
                .collect(),
            providers: self
                .providers
                .iter()
                .map(|p| RemoteProvider {
                    id: p.id(),
                    name: p.display_name().to_string(),
                    models: p
                        .models()
                        .into_iter()
                        .map(|m| RemoteModel {
                            id: m.id,
                            label: m.label,
                        })
                        .collect(),
                })
                .collect(),
            teams: self
                .teams
                .iter()
                .filter(|t| !t.members.is_empty())
                .map(|t| RemoteTeam {
                    id: t.id.0.to_string(),
                    name: t.name.clone(),
                    handles: crate::agents::teams::team_handles(t),
                    providers: t.members.iter().map(|m| m.provider_id).collect(),
                })
                .collect(),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::app::{StubProvider, UiMsg};
    use xade_core::ProviderId;

    #[test]
    fn models_that_come_late_are_sent_to_the_phone() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.path().join("workspace.db"));
        let codex = Arc::new(StubProvider::codex().with_late_models(&[&["glm-5.3"]]));
        app.providers = vec![codex.clone()];
        let before = Launch::from_app(&app);

        codex.load_missing_models();
        app.on_msg(UiMsg::ModelLists(ProviderId::Codex));
        let now = Launch::from_app(&app);
        assert!(!now.same(&before));
        assert!(now.same(&Launch::from_app(&app)));
        let HostMsg::Launchers { providers, .. } = now.wire() else {
            panic!("not the launch options");
        };
        let ids: Vec<_> = providers[0].models.iter().map(|m| &m.id[..]).collect();
        assert_eq!(ids, ["gpt-6-luna", "glm-5.3"]);
    }
}
