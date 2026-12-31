//! Fork: copies a session's history into a new session of another provider and prepares its
//! hand-off files. Runs in its own task so the manager loop never waits on a provider.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use time::OffsetDateTime;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;
use uuid::Uuid;
use xade_core::{
    AgentProvider, Effort, Message, ProviderId, Role, Session, SessionId, SessionOrigin,
    SpawnConfig, UsageTotals,
};
use xade_store::{StoreReader, WriteOp, WriterHandle};

use crate::handoff::{
    mention, remove_all, resume_path, snapshot_path, transcript_path, write_private,
};
use crate::throwaway::{
    extract, extract_capped, supported_effort, PermissionPolicy, Throwaway, Throwaways,
};
use crate::transcript::{transcript, transcript_capped, REFRESH_TRANSCRIPT_MAX_BYTES};
use crate::{flush, AppEvent, AppEventKind};

/// A lazy context refresh's snapshot turn may take at most this long before falling back to the
/// existing provider session.
pub(crate) const REFRESH_SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(60);

/// Bundled prompt for the throwaway turn that compresses a team member's conversation into the
/// handoff snapshot a fresh provider session starts from.
pub(crate) const REFRESH_SNAPSHOT_PROMPT: &str = "Read the attached previous conversation and write a compact handoff snapshot for a fresh session that must continue this work. Keep the goal, decisions, constraints, changed files, verified results, open problems, and the exact next step. Output only the snapshot text.";

/// Runs the one-turn throwaway conversation that writes a member's `<id>.snapshot.md`.
pub(crate) struct RefreshJob {
    pub provider: Arc<dyn AgentProvider>,
    pub provider_id: ProviderId,
    pub writer: WriterHandle,
    pub reader: StoreReader,
    pub dir: PathBuf,
    pub events: UnboundedSender<AppEvent>,
    pub throwaways: Throwaways,
    pub cwd: PathBuf,
    pub session_id: SessionId,
    pub cancel: watch::Receiver<bool>,
}

impl RefreshJob {
    pub(crate) async fn run(self) -> Result<(), String> {
        flush(&self.writer).await;
        let (session, messages) = self
            .reader
            .load_session(self.session_id)
            .await
            .map_err(|e| e.to_string())?;
        let handle = session.agent_handle.as_deref().unwrap_or("assistant");
        let label = format!("@{handle}");
        let history = transcript_capped(&messages, &label, REFRESH_TRANSCRIPT_MAX_BYTES);
        if history.trim().is_empty() {
            return Err("the member has no conversation to summarize".into());
        }
        let dir = self.dir.clone();
        let path = transcript_path(&dir, self.session_id);
        let to_write = (path.clone(), history);
        tokio::task::spawn_blocking(move || write_private(&to_write.0, &to_write.1))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let cfg = SpawnConfig {
            shell_wiring: None,
            cwd: self.cwd,
            model_id: session.model_id.clone(),
            effort: session.effort,
            auto_mode: false,
            resume: None,
            computer_use: None,
            tools: None,
            instructions: None,
        };
        let prompt = format!("{}\n\n{REFRESH_SNAPSHOT_PROMPT}", mention(&path));
        let throwaway = Throwaway {
            provider: self.provider_id,
            owner: self.session_id,
            dir: Some(dir.clone()),
            throwaways: self.throwaways,
            events: self.events,
        };
        let snapshot = extract_capped(
            self.provider,
            cfg,
            prompt,
            PermissionPolicy::DenyAll,
            self.cancel,
            throwaway,
            REFRESH_SNAPSHOT_TIMEOUT,
        )
        .await
        .map_err(|e| e.to_string())?
        .text
        .trim()
        .to_string();
        if snapshot.is_empty() {
            return Err("the snapshot was empty".into());
        }
        let path = snapshot_path(&dir, self.session_id);
        tokio::task::spawn_blocking(move || write_private(&path, &snapshot))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

pub(crate) struct ForkJob {
    pub providers: Vec<Arc<dyn AgentProvider>>,
    pub writer: WriterHandle,
    pub reader: StoreReader,
    /// `None` when there is no safe folder: the hand-off then goes inline, with no snapshot.
    pub dir: Option<PathBuf>,
    pub events: UnboundedSender<AppEvent>,
    pub throwaways: Throwaways,
    /// Turns true when the app shuts down.
    pub cancel: watch::Receiver<bool>,
}

/// Sends `ForkFailed` for `from` on drop unless the fork's own result was sent: a panicking or
/// cancelled task must still end the UI's "preparing" state.
struct EndGuard {
    from: SessionId,
    events: UnboundedSender<AppEvent>,
    done: bool,
}

impl EndGuard {
    fn send(&mut self, session_id: SessionId, kind: AppEventKind) {
        self.done = true;
        let _ = self.events.send(AppEvent {
            session_id: Some(session_id),
            kind,
        });
    }
}

impl Drop for EndGuard {
    fn drop(&mut self) {
        if !self.done {
            self.send(
                self.from,
                AppEventKind::ForkFailed {
                    from: self.from,
                    message: "Could not fork the session: it stopped unexpectedly".into(),
                },
            );
        }
    }
}

impl ForkJob {
    fn provider(&self, id: ProviderId) -> Option<Arc<dyn AgentProvider>> {
        self.providers.iter().find(|p| p.id() == id).cloned()
    }

    /// Runs the fork and ends with exactly one event for `source`: `SessionForked` or `ForkFailed`.
    pub(crate) async fn run_and_report(
        self,
        source: SessionId,
        target: ProviderId,
        handoff_prompt: String,
        resume_prompt: String,
    ) {
        let mut end = EndGuard {
            from: source,
            events: self.events.clone(),
            done: false,
        };
        match self
            .run(source, target, handoff_prompt, resume_prompt)
            .await
        {
            Ok(id) => end.send(
                id,
                AppEventKind::SessionForked {
                    from: source,
                    session_id: id,
                },
            ),
            Err(msg) => end.send(
                source,
                AppEventKind::ForkFailed {
                    from: source,
                    message: format!("Could not fork the session: {msg}"),
                },
            ),
        }
    }

    /// Copies the stored history into a new session of `target`, in one transaction, after
    /// asking the source provider for a state snapshot (best effort). The new session has no
    /// provider id, so opening it derives the hand-off.
    pub(crate) async fn run(
        self,
        source: SessionId,
        target: ProviderId,
        handoff_prompt: String,
        resume_prompt: String,
    ) -> Result<SessionId, String> {
        let provider = self
            .provider(target)
            .ok_or("that provider is not available")?;
        // A live or just-closed actor's latest messages may still be queued in the writer.
        flush(&self.writer).await;
        let (src, history) = self
            .reader
            .load_session(source)
            .await
            .map_err(|e| e.to_string())?;
        if src.multi_session_id.is_some() {
            return Err("multi-session members cannot be forked individually".into());
        }
        if history.is_empty() {
            return Err("it has no messages yet".into());
        }
        let (model_id, effort) = match self
            .reader
            .last_model_choice(target)
            .await
            .map_err(|e| e.to_string())?
        {
            Some((model, effort, _)) => (model, effort),
            None => (provider.default_model(), Effort::Default),
        };
        let effort = supported_effort(provider.as_ref(), &model_id, effort);
        let basis = match src.title.trim() {
            "" => history
                .iter()
                .find(|m| m.role == Role::User)
                .map_or(String::new(), |m| m.content_text.clone()),
            title => title.to_string(),
        };
        let title = match Session::derive_title(&format!("Fork: {basis}")) {
            t if t.trim() == "Fork:" => "Fork".to_string(),
            t => t,
        };
        let id = SessionId::new();
        self.write_resume(id, resume_prompt).await;
        self.prepare_handoff(&src, &history, id, handoff_prompt)
            .await;
        if *self.cancel.borrow() {
            self.remove_files(id).await;
            return Err("Xade Code is closing".into());
        }
        let now = OffsetDateTime::now_utc();
        let session = Session {
            id,
            workspace_id: src.workspace_id,
            provider_id: target,
            provider_session_id: None,
            origin: SessionOrigin::Xade,
            title,
            preview_snippet: String::new(),
            sent_model_id: String::new(),
            sent_effort: effort,
            model_id,
            effort,
            auto_mode: src.auto_mode,
            checks_enabled: src.checks_enabled,
            checks_announced: true,
            instructed_session: None,
            usage: UsageTotals::default(),
            created_at: now,
            updated_at: now,
            multi_session_id: None,
            agent_handle: None,
            schedule_status: None,
            archived: false,
            worktree_path: None,
            worktree_landed_at: None,
        };
        let count = history.len() as i64;
        let messages = history
            .into_iter()
            .zip(1..)
            .map(|(m, seq)| Message {
                id: Uuid::new_v4(),
                session_id: id,
                seq,
                thinking_text: None,
                // Keeps the avatar of whoever wrote it, also through a fork of a fork.
                provider_id: m.provider_id.or(Some(src.provider_id)),
                ..m
            })
            .collect();
        let saved = self.save(session, messages, count).await;
        if saved.is_err() {
            self.remove_files(id).await;
        }
        saved.map(|()| id)
    }

    async fn save(
        &self,
        session: Session,
        messages: Vec<Message>,
        count: i64,
    ) -> Result<(), String> {
        let (id, workspace_id) = (session.id, session.workspace_id);
        self.writer
            .send(WriteOp::InsertSessionWithMessages { session, messages })
            .map_err(|e| e.to_string())?;
        let _ = self.writer.send(WriteOp::TouchWorkspace(workspace_id));
        flush(&self.writer).await;
        // The writer only logs a failed transaction; the stored count says whether it landed.
        match self.reader.max_seq(id).await {
            Ok(n) if n == count => Ok(()),
            Ok(_) => Err("the copy was not saved".into()),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Stores the resume preamble next to the hand-off files: the first send reads it back, also
    /// after a restart. Best effort: without it the fork just has no preamble.
    async fn write_resume(&self, id: SessionId, text: String) {
        let Some(dir) = self.dir.clone() else {
            return;
        };
        if text.trim().is_empty() {
            return;
        }
        let path = resume_path(&dir, id);
        match tokio::task::spawn_blocking(move || write_private(&path, &text)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!(error = %e, "could not write the fork resume file"),
            Err(e) => tracing::warn!(error = %e, "fork resume task failed"),
        }
    }

    async fn remove_files(&self, id: SessionId) {
        let Some(dir) = self.dir.clone() else {
            return;
        };
        if let Err(e) = tokio::task::spawn_blocking(move || remove_all(&dir, id)).await {
            tracing::warn!(error = %e, "fork file cleanup failed");
        }
    }

    /// Writes the transcript file, then has the source provider summarize it into the
    /// snapshot file. Any failure leaves out the snapshot: the first send then uses the
    /// transcript.
    async fn prepare_handoff(
        &self,
        src: &Session,
        history: &[Message],
        id: SessionId,
        handoff_prompt: String,
    ) {
        let text = transcript(history);
        let Some(dir) = &self.dir else {
            return;
        };
        if text.is_empty() {
            return;
        }
        let path = transcript_path(dir, id);
        let to_write = (path.clone(), text);
        match tokio::task::spawn_blocking(move || write_private(&to_write.0, &to_write.1)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return tracing::warn!(error = %e, "could not write the fork transcript"),
            Err(e) => return tracing::warn!(error = %e, "fork transcript task failed"),
        }
        let Some(provider) = self.provider(src.provider_id) else {
            return;
        };
        let cwd = match self.reader.list_workspaces().await {
            Ok(ws) => ws
                .into_iter()
                .find(|w| w.id == src.workspace_id)
                .map(|w| w.root_path),
            Err(e) => return tracing::warn!(error = %e, "fork snapshot: workspace lookup failed"),
        };
        let Some(cwd) = cwd else {
            return tracing::warn!("fork snapshot: workspace not found");
        };
        let cfg = SpawnConfig {
            shell_wiring: None,
            cwd,
            model_id: src.model_id.clone(),
            effort: src.effort,
            auto_mode: false,
            resume: None,
            computer_use: None,
            tools: None,
            instructions: None,
        };
        let prompt = format!("{}\n\n{handoff_prompt}", mention(&path));
        let throwaway = Throwaway {
            provider: src.provider_id,
            owner: id,
            dir: Some(dir.clone()),
            throwaways: self.throwaways.clone(),
            events: self.events.clone(),
        };
        let snapshot = match extract(
            provider,
            cfg,
            prompt,
            PermissionPolicy::DenyAll,
            self.cancel.clone(),
            throwaway,
        )
        .await
        {
            Ok(out) => out.text,
            Err(e) => {
                return tracing::warn!(
                    error = %e,
                    "fork snapshot: none, the first send will use the transcript"
                );
            }
        };
        let file = snapshot_path(dir, id);
        match tokio::task::spawn_blocking(move || write_private(&file, &snapshot)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!(error = %e, "could not write the fork snapshot"),
            Err(e) => tracing::warn!(error = %e, "fork snapshot task failed"),
        }
    }
}
