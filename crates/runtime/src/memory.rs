//! The memory files in `<data dir>/memory`: every read and write of them, and the events that
//! report one. All file work runs on blocking threads.

use std::ffi::OsString;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use xade_core::memory::{workspace_memory_filename, workspace_memory_suffix};
use xade_core::team::team_memory_filename;
use xade_core::{
    apply_memory_op, format_memory_preamble, parse_memory_entries, MemoryEntry, MemoryOp,
    MemoryRejectReason, MemoryScope, MultiSessionId, TeamId, WorkspaceId,
};

use crate::{fsutil, team, AppEventKind};

const GLOBAL_FILE: &str = "global.md";
pub(crate) const LOCK_FILE: &str = ".lock";

/// The saved team a session belongs to. The name only names a memory file not yet written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamRef {
    pub id: TeamId,
    pub name: String,
}

/// Where a chat works: what picks its workspace memory, and its team's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub workspace_id: WorkspaceId,
    /// The main workspace folder; memory is always keyed by it.
    pub cwd: PathBuf,
    /// A Builder's worktree working folder, when it has one.
    pub worktree: Option<PathBuf>,
    pub team: Option<TeamRef>,
}

impl Place {
    /// Where the session works: its worktree folder when it has one, else the main folder.
    pub fn work_dir(&self) -> &Path {
        self.worktree.as_deref().unwrap_or(&self.cwd)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MemoryStoreError {
    #[error("{}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(transparent)]
    Rejected(#[from] MemoryRejectReason),
}

/// Every scope as one session sees them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemorySnapshot {
    pub workspace_id: WorkspaceId,
    pub global: Vec<MemoryEntry>,
    pub workspace: Vec<MemoryEntry>,
    pub global_path: PathBuf,
    pub workspace_path: PathBuf,
    /// The saved team read, with its memory.
    pub team_id: Option<TeamId>,
    pub team: Vec<MemoryEntry>,
    pub team_path: Option<PathBuf>,
}

/// Who asked for a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemorySource {
    /// A tag in a model's reply, applied without asking.
    Reply,
    /// `/remember` or `/forget`.
    Command,
    /// A button in the window.
    Request,
}

/// A change that reached its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryUpdate {
    pub scope: MemoryScope,
    /// Set for the workspace scope only.
    pub workspace_id: Option<WorkspaceId>,
    /// Set for the team scope only.
    pub team_id: Option<TeamId>,
    /// The multi-session a command or reply came from.
    pub multi_id: Option<MultiSessionId>,
    pub source: MemorySource,
    pub path: PathBuf,
    /// Every entry of the scope after the change.
    pub entries: Vec<MemoryEntry>,
    pub key: String,
    /// `None` after a removal.
    pub content: Option<String>,
    pub previous_content: Option<String>,
    /// False when the file already said so (or had no such key).
    pub changed: bool,
}

/// A change refused by the guards; the file is as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRefusal {
    pub scope: MemoryScope,
    pub workspace_id: Option<WorkspaceId>,
    pub team_id: Option<TeamId>,
    pub multi_id: Option<MultiSessionId>,
    pub source: MemorySource,
    /// Empty when the change had no file to go to.
    pub path: PathBuf,
    pub key: String,
    pub reason: MemoryRejectReason,
}

/// What `MemoryStore::mutate` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryMutation {
    pub path: PathBuf,
    pub entries: Vec<MemoryEntry>,
    pub content: Option<String>,
    pub previous_content: Option<String>,
    pub changed: bool,
}

/// Blocking: call it off the UI thread and off async workers.
#[derive(Debug, Clone)]
pub struct MemoryStore {
    dir: PathBuf,
}

impl MemoryStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// The scope's file. A workspace or team keeps the file it has whatever it is now called;
    /// `None` for the team scope without a saved team.
    pub fn path(&self, scope: MemoryScope, place: &Place) -> Option<PathBuf> {
        match scope {
            MemoryScope::Global => Some(self.dir.join(GLOBAL_FILE)),
            MemoryScope::Workspace => Some(self.workspace_path(place)),
            MemoryScope::Team => place.team.as_ref().map(|t| self.team_path(t)),
        }
    }

    fn workspace_path(&self, place: &Place) -> PathBuf {
        let suffix = workspace_memory_suffix(place.workspace_id);
        let mut found: Vec<OsString> = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries
                .filter_map(Result::ok)
                .map(|e| e.file_name())
                .filter(|n| {
                    n.to_str()
                        .is_some_and(|n| !n.starts_with('.') && n.ends_with(&suffix))
                })
                .collect(),
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(error = %e, "memory folder not readable");
                }
                Vec::new()
            }
        };
        found.sort();
        match found.into_iter().next() {
            Some(name) => self.dir.join(name),
            None => self
                .dir
                .join(workspace_memory_filename(&place.cwd, place.workspace_id)),
        }
    }

    fn team_path(&self, team: &TeamRef) -> PathBuf {
        let found = team::memory_files(&self.dir, team.id).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "memory folder not readable");
            Vec::new()
        });
        found
            .into_iter()
            .next()
            .unwrap_or_else(|| self.dir.join(team_memory_filename(&team.name, team.id)))
    }

    /// The scope's file, refusing the team scope unless the team is still saved.
    fn target(&self, scope: MemoryScope, place: &Place) -> Result<PathBuf, MemoryStoreError> {
        let refused = || MemoryStoreError::from(MemoryRejectReason::NotASavedTeam);
        if let (MemoryScope::Team, Some(t)) = (scope, &place.team) {
            let teams = self.dir.with_file_name("teams");
            match team::find_team(&teams, t.id) {
                Ok(_) => {}
                Err(team::TeamStoreError::NotFound) => return Err(refused()),
                Err(e) => {
                    return Err(MemoryStoreError::Io {
                        path: teams,
                        source: std::io::Error::other(e),
                    })
                }
            }
        }
        self.path(scope, place).ok_or_else(refused)
    }

    /// Reads the files; a missing one is empty and is not created.
    pub fn snapshot(&self, place: &Place) -> Result<MemorySnapshot, MemoryStoreError> {
        let global_path = self.dir.join(GLOBAL_FILE);
        let workspace_path = self.workspace_path(place);
        let team_path = place.team.as_ref().map(|t| self.team_path(t));
        let team = match &team_path {
            Some(path) => parse_memory_entries(&read(path)?),
            None => Vec::new(),
        };
        Ok(MemorySnapshot {
            workspace_id: place.workspace_id,
            global: parse_memory_entries(&read(&global_path)?),
            workspace: parse_memory_entries(&read(&workspace_path)?),
            global_path,
            workspace_path,
            team_id: place.team.as_ref().map(|t| t.id),
            team,
            team_path,
        })
    }

    /// Reads the raw markdown of each scope; missing files are empty.
    pub fn raw_files(
        &self,
        place: &Place,
    ) -> Result<(String, String, Option<String>), MemoryStoreError> {
        let global = read(&self.dir.join(GLOBAL_FILE))?;
        let workspace = read(&self.workspace_path(place))?;
        let team = match &place.team {
            Some(t) => Some(read(&self.team_path(t))?),
            None => None,
        };
        Ok((global, workspace, team))
    }

    /// A saved team's memory entries on their own.
    pub fn team_entries(&self, team: &TeamRef) -> Result<Vec<MemoryEntry>, MemoryStoreError> {
        Ok(parse_memory_entries(&read(&self.team_path(team))?))
    }

    /// Applies `op` under the folder's lock, so sessions and other Xade Code processes never lose each
    /// other's entries.
    pub fn mutate(
        &self,
        scope: MemoryScope,
        place: &Place,
        op: &MemoryOp,
    ) -> Result<MemoryMutation, MemoryStoreError> {
        let _lock = self.lock()?;
        let path = self.target(scope, place)?;
        let existing = read(&path)?;
        let header = header(scope, &place.cwd);
        let outcome = apply_memory_op(&existing, header.as_deref(), op)?;
        if outcome.changed {
            replace(&path, &outcome.new_file)?;
        }
        let entries = parse_memory_entries(&outcome.new_file);
        let content = entries
            .iter()
            .find(|e| e.key == op.key())
            .map(|e| e.content.clone());
        Ok(MemoryMutation {
            path,
            entries,
            content,
            previous_content: outcome.previous_content,
            changed: outcome.changed,
        })
    }

    /// The scope's file, created (with its header) when missing, so an editor can open it.
    pub fn ensure_file(
        &self,
        scope: MemoryScope,
        place: &Place,
    ) -> Result<PathBuf, MemoryStoreError> {
        let _lock = self.lock()?;
        let path = self.target(scope, place)?;
        if !path.exists() {
            replace(&path, &header(scope, &place.cwd).unwrap_or_default())?;
        }
        Ok(path)
    }

    /// Held until the file is dropped.
    fn lock(&self) -> Result<File, MemoryStoreError> {
        let path = self.dir.join(LOCK_FILE);
        fsutil::lock(&path).map_err(|source| MemoryStoreError::Io { path, source })
    }
}

fn header(scope: MemoryScope, cwd: &Path) -> Option<String> {
    (scope == MemoryScope::Workspace).then(|| format!("# Workspace: {}\n\n", cwd.display()))
}

fn read(path: &Path) -> Result<String, MemoryStoreError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(source) => Err(MemoryStoreError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn replace(path: &Path, text: &str) -> Result<(), MemoryStoreError> {
    fsutil::replace(path, text).map_err(|source| MemoryStoreError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// The store and the user's on/off switch, shared by the manager and its session actors.
#[derive(Debug, Clone)]
pub(crate) struct Memory {
    store: MemoryStore,
    enabled: Arc<AtomicBool>,
}

impl Memory {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            store: MemoryStore::new(dir),
            enabled: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    pub async fn snapshot(&self, place: Place) -> Result<MemorySnapshot, String> {
        let store = self.store.clone();
        let read = tokio::task::spawn_blocking(move || store.snapshot(&place));
        match read.await {
            Ok(Ok(snapshot)) => Ok(snapshot),
            Ok(Err(e)) => Err(format!("Could not read memory: {e}")),
            Err(e) => Err(format!("Could not read memory: {e}")),
        }
    }

    /// The `[Xade Memory]` note for a new provider conversation.
    pub async fn note(&self, place: Place) -> Result<String, String> {
        let store = self.store.clone();
        let read = tokio::task::spawn_blocking(move || store.raw_files(&place));
        let (global, workspace, team) = match read.await {
            Ok(Ok(files)) => files,
            Ok(Err(e)) => return Err(format!("Could not read memory: {e}")),
            Err(e) => return Err(format!("Could not read memory: {e}")),
        };
        Ok(format_memory_preamble(&global, &workspace, team.as_deref()))
    }

    /// Applies `op` and says how it went: `MemoryUpdated`, `MemoryRejected` or `Error`.
    pub async fn apply(
        &self,
        place: Place,
        scope: MemoryScope,
        op: MemoryOp,
        source: MemorySource,
        multi_id: Option<MultiSessionId>,
    ) -> AppEventKind {
        let store = self.store.clone();
        let workspace_id = (scope == MemoryScope::Workspace).then_some(place.workspace_id);
        let team_id = place
            .team
            .as_ref()
            .filter(|_| scope == MemoryScope::Team)
            .map(|t| t.id);
        let key = op.key().to_string();
        let done = tokio::task::spawn_blocking(move || {
            let result = store.mutate(scope, &place, &op);
            let path = match &result {
                Ok(m) => m.path.clone(),
                Err(_) => store.path(scope, &place).unwrap_or_default(),
            };
            (result, path)
        });
        match done.await {
            Ok((Ok(m), path)) => AppEventKind::MemoryUpdated(MemoryUpdate {
                scope,
                workspace_id,
                team_id,
                multi_id,
                source,
                path,
                entries: m.entries,
                key,
                content: m.content,
                previous_content: m.previous_content,
                changed: m.changed,
            }),
            Ok((Err(MemoryStoreError::Rejected(reason)), path)) => {
                AppEventKind::MemoryRejected(MemoryRefusal {
                    scope,
                    workspace_id,
                    team_id,
                    multi_id,
                    source,
                    path,
                    key,
                    reason,
                })
            }
            Ok((Err(e), _)) => AppEventKind::Error(format!("Could not save memory: {e}")),
            Err(e) => AppEventKind::Error(format!("Could not save memory: {e}")),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn at(workspace_id: WorkspaceId, cwd: &Path) -> Place {
        Place {
            workspace_id,
            cwd: cwd.to_path_buf(),
            worktree: None,
            team: None,
        }
    }

    fn upsert(key: &str) -> MemoryOp {
        MemoryOp::Upsert {
            key: key.into(),
            content: "value".into(),
        }
    }

    #[test]
    fn reading_creates_nothing_and_a_workspace_keeps_its_file() {
        let root = tempfile::tempdir().unwrap();
        let store = MemoryStore::new(root.path().join("memory"));
        let ws = WorkspaceId::new();
        let first = root.path().join("first");
        let snapshot = store.snapshot(&at(ws, &first)).unwrap();
        assert!(snapshot.global.is_empty() && snapshot.workspace.is_empty());
        assert!(!root.path().join("memory").exists());

        let made = store
            .mutate(MemoryScope::Workspace, &at(ws, &first), &upsert("a"))
            .unwrap();
        let text = std::fs::read_to_string(&made.path).unwrap();
        assert_eq!(
            text,
            format!("# Workspace: {}\n\n- a: value\n", first.display())
        );
        // The folder was renamed: same workspace, same file.
        let renamed = root.path().join("second");
        let again = store
            .mutate(MemoryScope::Workspace, &at(ws, &renamed), &upsert("b"))
            .unwrap();
        assert_eq!(again.path, made.path);
        assert_eq!(again.entries.len(), 2);
        // No temp file is left behind.
        let mut names: Vec<_> = std::fs::read_dir(root.path().join("memory"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names.len(), 2, "{names:?}");
        assert_eq!(names[0], ".lock");
    }

    #[test]
    fn a_refused_or_idle_change_leaves_the_file_alone() {
        let root = tempfile::tempdir().unwrap();
        let store = MemoryStore::new(root.path().to_path_buf());
        let (ws, cwd) = (WorkspaceId::new(), root.path());
        let refused = store.mutate(
            MemoryScope::Global,
            &at(ws, cwd),
            &MemoryOp::Upsert {
                key: "a".into(),
                content: "ghp_0123456789abcdef".into(),
            },
        );
        assert!(matches!(
            refused,
            Err(MemoryStoreError::Rejected(
                MemoryRejectReason::SecretDetected
            ))
        ));
        let missing = store
            .mutate(
                MemoryScope::Global,
                &at(ws, cwd),
                &MemoryOp::Delete { key: "a".into() },
            )
            .unwrap();
        assert!(!missing.changed);
        assert!(!missing.path.exists());
        // Bytes that are not text are never overwritten.
        std::fs::write(&missing.path, [0xff, 0xfe]).unwrap();
        assert!(store
            .mutate(MemoryScope::Global, &at(ws, cwd), &upsert("a"))
            .is_err());
        assert_eq!(std::fs::read(&missing.path).unwrap(), [0xff, 0xfe]);
    }

    #[test]
    fn concurrent_writers_lose_nothing() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("memory");
        let ws = WorkspaceId::new();
        std::thread::scope(|threads| {
            for t in 0..8 {
                let (dir, cwd) = (dir.clone(), root.path());
                threads.spawn(move || {
                    // A store of its own, like another process.
                    let store = MemoryStore::new(dir);
                    for i in 0..10 {
                        store
                            .mutate(
                                MemoryScope::Workspace,
                                &at(ws, cwd),
                                &upsert(&format!("t{t}-{i}")),
                            )
                            .unwrap();
                    }
                });
            }
        });
        let all = MemoryStore::new(dir)
            .snapshot(&at(ws, root.path()))
            .unwrap();
        assert_eq!(all.workspace.len(), 80);
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_file_stays_a_link() {
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("dotfiles.md");
        std::fs::write(&real, "# Mine\n").unwrap();
        let dir = root.path().join("memory");
        std::fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink(&real, dir.join(GLOBAL_FILE)).unwrap();
        MemoryStore::new(dir.clone())
            .mutate(
                MemoryScope::Global,
                &at(WorkspaceId::new(), root.path()),
                &upsert("a"),
            )
            .unwrap();
        assert!(dir.join(GLOBAL_FILE).is_symlink());
        assert_eq!(
            std::fs::read_to_string(&real).unwrap(),
            "# Mine\n- a: value\n"
        );
    }
}
