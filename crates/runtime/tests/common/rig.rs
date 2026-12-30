//! A manager with a memory folder over a scripted provider.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
use xade_core::{
    AgentProvider, Effort, MultiMemberSpec, MultiSessionId, ProviderError, ProviderEvent,
    ProviderId, SessionCommand, SessionHandle, SessionId, SessionStatus, SpawnConfig, TeamId,
    UsageTotals,
};
use xade_runtime::{
    AppEvent, AppEventKind, ManagerCmd, MemoryPlace, MemoryRefusal, MemoryUpdate, SessionManager,
};

use super::Harness;

/// One scripted turn: what the model says, then what it says by itself once the turn is over.
#[derive(Default, Clone)]
pub struct Turn {
    pub reply: String,
    pub unprompted: Option<String>,
}

/// Records every spawn and prompt; replies from a per-model script, else "ok".
#[derive(Default)]
pub struct Script {
    pub spawns: Mutex<Vec<SpawnConfig>>,
    pub prompts: Mutex<Vec<(String, String)>>,
    pub turns: Mutex<Vec<(String, VecDeque<Turn>)>>,
}

impl Script {
    pub fn say(&self, model: &str, replies: &[&str]) {
        let turns = replies
            .iter()
            .map(|r| Turn {
                reply: (*r).into(),
                unprompted: None,
            })
            .collect();
        self.turns.lock().unwrap().push((model.into(), turns));
    }

    pub fn next(&self, model: &str) -> Turn {
        self.turns
            .lock()
            .unwrap()
            .iter_mut()
            .filter(|(m, _)| m == model)
            .find_map(|(_, q)| q.pop_front())
            .unwrap_or_else(|| Turn {
                reply: "ok".into(),
                unprompted: None,
            })
    }

    pub fn prompts_for(&self, model: &str) -> Vec<String> {
        let prompts = self.prompts.lock().unwrap();
        prompts
            .iter()
            .filter(|(m, _)| m == model)
            .map(|(_, p)| p.clone())
            .collect()
    }

    pub fn spawned(&self) -> usize {
        self.spawns.lock().unwrap().len()
    }
}

struct Fake(Arc<Script>);

impl AgentProvider for Fake {
    fn id(&self) -> ProviderId {
        ProviderId::Claude
    }
    fn display_name(&self) -> &'static str {
        "Claude"
    }
    fn models(&self) -> Vec<xade_core::ModelOption> {
        Vec::new()
    }
    fn default_model(&self) -> String {
        "default".into()
    }
    fn effort_levels(&self) -> Vec<Effort> {
        vec![Effort::Default]
    }
    fn preflight(&self) -> Result<(), ProviderError> {
        Ok(())
    }
    fn spawn(&self, cfg: SpawnConfig) -> Result<SessionHandle, ProviderError> {
        let model = cfg.model_id.clone();
        let psid = cfg
            .resume
            .clone()
            .unwrap_or_else(|| format!("psid-{}", uuid::Uuid::new_v4()));
        self.0.spawns.lock().unwrap().push(cfg);
        let script = self.0.clone();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(cmd) = cmd_rx.recv().await {
                match cmd {
                    SessionCommand::SendPrompt(prompt) => {
                        script.prompts.lock().unwrap().push((model.clone(), prompt));
                        let turn = script.next(&model);
                        let done = || ProviderEvent::TurnComplete {
                            usage: UsageTotals::default(),
                            is_error: false,
                            interrupted: false,
                        };
                        let _ = ev_tx.send(ProviderEvent::Started {
                            provider_session_id: psid.clone(),
                            model_id: model.clone(),
                        });
                        let _ = ev_tx.send(ProviderEvent::AssistantText { text: turn.reply });
                        let _ = ev_tx.send(done());
                        if let Some(text) = turn.unprompted {
                            let _ = ev_tx.send(ProviderEvent::AssistantText { text });
                            let _ = ev_tx.send(done());
                        }
                    }
                    SessionCommand::Shutdown => break,
                    _ => {}
                }
            }
            let _ = ev_tx.send(ProviderEvent::Exited { code: Some(0) });
        });
        Ok(SessionHandle {
            commands: cmd_tx,
            events: ev_rx,
            instructions_delivered: false,
        })
    }
}

pub struct Rig {
    pub h: Harness,
    pub script: Arc<Script>,
    pub memory: PathBuf,
    pub _dir: tempfile::TempDir,
}

/// The common harness, with its manager swapped for one that has a memory folder.
pub async fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let script = Arc::new(Script::default());
    let provider: Arc<dyn AgentProvider> = Arc::new(Fake(script.clone()));
    let mut h = super::start(dir.path(), provider.clone()).await;
    let memory = dir.path().join("memory");
    let (tx, rx) = SessionManager::start_with(
        vec![provider],
        h.writer.clone(),
        h.reader.clone(),
        Some(h.forks.clone()),
        Some(memory.clone()),
        None,
        None,
    );
    h.tx = tx;
    h.rx = rx;
    Rig {
        h,
        script,
        memory,
        _dir: dir,
    }
}

impl Rig {
    pub fn global(&self) -> String {
        std::fs::read_to_string(self.memory.join("global.md")).unwrap_or_default()
    }

    /// The workspace file's text; empty when there is none.
    pub fn workspace(&self) -> String {
        let suffix = xade_core::memory::workspace_memory_suffix(self.h.workspace_id);
        std::fs::read_dir(&self.memory)
            .into_iter()
            .flatten()
            .map(|e| e.unwrap().path())
            .find(|p| p.to_string_lossy().ends_with(&suffix))
            .map(|p| std::fs::read_to_string(p).unwrap())
            .unwrap_or_default()
    }

    pub fn write_workspace(&self, text: &str) {
        std::fs::create_dir_all(&self.memory).unwrap();
        let name = xade_core::memory::workspace_memory_filename(
            Path::new(&self.h.cwd),
            self.h.workspace_id,
        );
        std::fs::write(self.memory.join(name), text).unwrap();
    }

    pub fn send(&self, session_id: SessionId, text: &str) {
        self.h
            .tx
            .send(ManagerCmd::Send {
                message_id: None,
                session_id,
                text: text.into(),
                delivery: None,
                context: None,
            })
            .unwrap();
    }

    /// Creates a session and returns its id once it can take a prompt.
    pub async fn session(&mut self, model: &str) -> SessionId {
        self.h.create(model);
        let seen = self.h.until_status(5, SessionStatus::Idle).await;
        seen.last().unwrap().session_id.unwrap()
    }

    /// Sends and waits for the turn to end; returns what happened meanwhile.
    pub async fn turn(&mut self, id: SessionId, text: &str) -> Vec<AppEvent> {
        self.send(id, text);
        self.idle(id).await
    }

    pub async fn idle(&mut self, id: SessionId) -> Vec<AppEvent> {
        self.h
            .until(5, move |e| {
                e.session_id == Some(id)
                    && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
            })
            .await
    }

    pub async fn memory_event(&mut self) -> AppEvent {
        let mut seen = self
            .h
            .until(5, |e| {
                matches!(
                    e.kind,
                    AppEventKind::MemoryUpdated(_) | AppEventKind::MemoryRejected(_)
                )
            })
            .await;
        seen.pop().unwrap()
    }

    pub async fn team(&mut self, models: &[&str]) -> (MultiSessionId, Vec<SessionId>) {
        self.team_of(models, None).await
    }

    /// Like `team`, started from the saved team `team_id`.
    pub async fn team_of(
        &mut self,
        models: &[&str],
        team_id: Option<TeamId>,
    ) -> (MultiSessionId, Vec<SessionId>) {
        let saved = team_id.and_then(|id| {
            xade_runtime::TeamStore::beside(self.memory.clone())
                .get(id)
                .ok()
                .flatten()
        });
        let members = models
            .iter()
            .enumerate()
            .map(|(i, m)| MultiMemberSpec {
                provider_id: ProviderId::Claude,
                model_id: (*m).into(),
                effort: Effort::Default,
                auto_mode: true,
                name: String::new(),
                role: saved
                    .as_ref()
                    .and_then(|t| t.members.get(i))
                    .map(|m| m.role.clone())
                    .unwrap_or_default(),
            })
            .collect();
        self.h
            .tx
            .send(ManagerCmd::CreateMulti {
                workspace_id: self.h.workspace_id,
                cwd: self.h.cwd.clone(),
                title: "team".into(),
                members,
                team_id,

                setup: None,
            })
            .unwrap();
        let seen = self
            .h
            .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
            .await;
        let (multi, ids) = match &seen.last().unwrap().kind {
            AppEventKind::MultiCreated { multi, members } => {
                (multi.id, members.iter().map(|s| s.id).collect::<Vec<_>>())
            }
            _ => unreachable!(),
        };
        // Each member's first `Idle` comes with the team; later waits are for its turns.
        let last = ids[ids.len() - 1];
        self.idle(last).await;
        (multi, ids)
    }

    pub fn send_team(&self, multi_id: MultiSessionId, text: &str) {
        self.h
            .tx
            .send(ManagerCmd::SendMulti {
                multi_id,
                text: text.into(),
                steer: false,
                context: None,
            })
            .unwrap();
    }
}

pub fn updates(events: &[AppEvent]) -> Vec<&MemoryUpdate> {
    events
        .iter()
        .filter_map(|e| match &e.kind {
            AppEventKind::MemoryUpdated(u) => Some(u),
            _ => None,
        })
        .collect()
}

pub fn refusals(events: &[AppEvent]) -> Vec<&MemoryRefusal> {
    events
        .iter()
        .filter_map(|e| match &e.kind {
            AppEventKind::MemoryRejected(r) => Some(r),
            _ => None,
        })
        .collect()
}

impl Rig {
    /// Where this rig's single sessions work.
    pub fn place(&self) -> MemoryPlace {
        MemoryPlace {
            workspace_id: self.h.workspace_id,
            cwd: self.h.cwd.clone(),
            worktree: None,
            team: None,
        }
    }
}
