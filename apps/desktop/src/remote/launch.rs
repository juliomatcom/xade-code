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
