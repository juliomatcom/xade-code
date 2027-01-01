//! What the phone can start a new session with. The app publishes it while sharing; the relay
//! reads it on the runtime and creates sessions itself, so a minimized window never stalls a
//! phone's New chat.

use std::sync::Arc;

use xade_core::{AgentProvider, Effort, ModelOption, ProviderId, SavedTeam, TeamId, Workspace};
use xade_remote::{HostMsg, RemoteModel, RemoteProvider, RemoteTeam, RemoteWorkspace};

use crate::app::App;
use crate::chat::composer::{effort_choices, reconcile_effort};

#[derive(Default, Clone)]
pub struct Launch {
    /// The open workspaces, in sidebar order.
    pub workspaces: Vec<Workspace>,
    /// The CLIs that passed their preflight.
    pub providers: Vec<Arc<dyn AgentProvider>>,
    pub teams: Vec<SavedTeam>,
    /// The team to offer first in each of `workspaces`.
    pub next_teams: Vec<Option<TeamId>>,
    /// The CLI to offer first.
    pub next_provider: Option<ProviderId>,
    /// The model and thinking level last chosen on each of `providers`; read by `next_model`.
    pub last_models: Vec<Option<(String, Effort)>>,
}

impl Launch {
    pub fn from_app(app: &App) -> Self {
        let ready = app.selectable_providers();
        let listed = app.providers.iter().map(|p| p.id());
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
            teams: app.saved_teams.clone(),
            next_teams: app
                .home
                .workspaces
                .iter()
                .filter(|w| w.is_open)
                .map(|w| app.next_team(Some(w.id)).map(|t| t.id))
                .collect(),
            next_provider: app.new_provider_of(&ready),
            last_models: listed
                .filter(|id| ready.contains(id))
                .map(|id| app.home.last_models.get(&id).cloned())
                .collect(),
        }
    }

    /// What the next solo session on the `i`th of `providers`, which offers `models`, starts with.
    pub fn next_model(&self, i: usize, models: &[ModelOption]) -> (String, Effort) {
        let last = self.last_models.get(i).and_then(Option::as_ref);
        let default = || {
            self.providers
                .get(i)
                .map_or_else(String::new, |p| p.default_model())
        };
        crate::app::next_model_of(last, models, default)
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
            && self.teams == other.teams
            && self.next_teams == other.next_teams
            && self.next_provider == other.next_provider
            && self.last_models == other.last_models
    }

    pub fn wire(&self) -> HostMsg {
        HostMsg::Launchers {
            workspaces: self
                .workspaces
                .iter()
                .enumerate()
                .map(|(i, w)| RemoteWorkspace {
                    id: w.id.0.to_string(),
                    name: w.display_name.clone(),
                    next_team: self
                        .next_teams
                        .get(i)
                        .copied()
                        .flatten()
                        .map(|t| t.0.to_string()),
                })
                .collect(),
            providers: self
                .providers
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let (models, all) = (p.models(), p.effort_levels());
                    let next = Some(self.next_model(i, &models)).filter(|(id, _)| !id.is_empty());
                    RemoteProvider {
                        id: p.id(),
                        name: p.display_name().to_string(),
                        next_model: next.as_ref().map(|(id, _)| id.clone()),
                        next_effort: next.as_ref().map(|(id, effort)| {
                            reconcile_effort(*effort, &effort_choices(&models, id, &all))
                        }),
                        models: models
                            .iter()
                            .map(|m| {
                                let efforts = effort_choices(&models, &m.id, &all);
                                RemoteModel {
                                    id: m.id.clone(),
                                    label: m.label.clone(),
                                    efforts: if efforts.len() > 1 {
                                        efforts
                                    } else {
                                        Vec::new()
                                    },
                                }
                            })
                            .collect(),
                    }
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
            next_provider: self.next_provider,
        }
    }
}
