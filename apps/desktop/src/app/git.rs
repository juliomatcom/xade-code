//! Git status and the git changes dialog.

use super::*;
use crate::windows::git::GitWindowVm;
use crate::workspace::git::discover::{self, Discovery, RepoInfo, RepoKind};
use std::sync::Mutex;
use tokio::sync::Semaphore;
use xade_runtime::git::{find_repo_root, toplevel};

/// How often an open Git window reads the status of the repos it lists again.
const GIT_WINDOW_POLL: Duration = Duration::from_secs(10);
/// The pause between two statuses of a scan, so it never competes with the app's own work.
const SCAN_YIELD: Duration = Duration::from_millis(15);
/// A scan starts this long after launch, once the first screens have settled.
const SCAN_DELAY: Duration = Duration::from_secs(2);

/// What a workspace's repo scan found, and whether its statuses are still loading.
#[derive(Default)]
pub struct GitScan {
    /// The latest scan asked for; answers of an older one are dropped.
    pub gen: u64,
    /// `None` until the walk finished.
    pub discovery: Option<Discovery>,
    /// The walk or the statuses are still running.
    pub scanning: bool,
}

/// Where the repo around a folder stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RepoEntry {
    /// Being looked up off the UI thread.
    Pending,
    /// The repo root, or `None` when no repo lies between the folder and its workspace root.
    Resolved(Option<PathBuf>),
}

/// Git reports changed files under the real path of the repo; the tree draws the path the
/// workspace was added with, which may reach the same folder through a symlink.
fn rebase_changed(changed: &HashSet<PathBuf>, real: &Path, shown: &Path) -> HashSet<PathBuf> {
    changed
        .iter()
        .map(|p| match p.strip_prefix(real) {
            Ok(rel) => shown.join(rel),
            Err(_) => p.clone(),
        })
        .collect()
}

/// `git_status` of `dir`, with the changed paths drawn the way the workspace spells them.
async fn status_rebased(dir: &Path) -> GitState {
    let mut state = git_status(dir).await;
    if let GitState::Repo { changed, .. } = &mut state {
        let d = dir.to_path_buf();
        let real = tokio::task::spawn_blocking(move || std::fs::canonicalize(d)).await;
        if let Ok(Ok(real)) = real {
            if real != dir && !changed.is_empty() {
                *changed = rebase_changed(changed, &real, dir);
            }
        }
    }
    state
}

fn git_event(dir: PathBuf, state: GitState, scan: bool) -> UiMsg {
    UiMsg::App(Box::new(AppEvent {
        session_id: None,
        kind: AppEventKind::Git { dir, state, scan },
    }))
}

/// Takes `dir` off the queued reads that have not started; `false` if it was not one.
fn stop_waiting(waiting: &Mutex<HashSet<PathBuf>>, dir: &Path) -> bool {
    waiting
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(dir)
}

/// `status_rebased` in the background: it waits its turn, so one such git process runs at a time.
async fn queued_status(queue: &Semaphore, dir: &Path) -> GitState {
    // The queue is never closed, so a turn always comes.
    let _turn = queue.acquire().await;
    status_rebased(dir).await
}

/// Statuses of `dirs`, strictly one after the other with a pause between them.
async fn send_statuses(bridge: &Bridge, queue: &Semaphore, dirs: Vec<PathBuf>) {
    for dir in dirs {
        let state = queued_status(queue, &dir).await;
        bridge.send(git_event(dir, state, true));
        tokio::time::sleep(SCAN_YIELD).await;
    }
}

impl App {
    /// Whether any open multi-session has a member mid-turn.
    fn any_team_member_streaming(&self) -> bool {
        self.multi_sessions.values().any(|m| {
            m.member_ids.iter().any(|sid| {
                self.sessions.get(sid).is_some_and(|vm| {
                    matches!(
                        vm.status,
                        SessionStatus::Starting
                            | SessionStatus::Streaming
                            | SessionStatus::NeedsApproval
                    )
                })
            })
        })
    }

    /// At most one run per directory; a request during a run triggers one more afterwards, and
    /// while a team streams a directory is refreshed at most every `TEAM_REFRESH_MIN`.
    pub(super) fn refresh_git(&mut self, dir: PathBuf) {
        if self.git_inflight.contains(&dir) {
            // One still waiting in the queue is taken over and read now.
            if !stop_waiting(&self.git_waiting, &dir) {
                self.git_stale.insert(dir);
                return;
            }
            self.git_inflight.remove(&dir);
            self.git_round.remove(&dir);
        }
        if self.any_team_member_streaming() {
            if let Some(t) = self.git_started.get(&dir) {
                let elapsed = t.elapsed();
                if elapsed < TEAM_REFRESH_MIN {
                    self.git_throttled.insert(dir);
                    self.bridge
                        .ctx
                        .request_repaint_after(TEAM_REFRESH_MIN - elapsed);
                    return;
                }
            }
        }
        self.git_throttled.remove(&dir);
        self.git_inflight.insert(dir.clone());
        self.git_started.insert(dir.clone(), Instant::now());
        let bridge = self.bridge.clone();
        self.rt.spawn(async move {
            let state = status_rebased(&dir).await;
            bridge.send(git_event(dir, state, false));
        });
    }

    /// `refresh_git` for a folder nobody is looking at: it goes through the background queue,
    /// and one already waiting or running is not asked again.
    pub(super) fn queue_git_refresh(&mut self, dir: PathBuf) {
        if !self.git_inflight.insert(dir.clone()) {
            return;
        }
        self.git_round.insert(dir.clone());
        self.git_waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(dir.clone());
        let (bridge, queue) = (self.bridge.clone(), self.git_queue.clone());
        let waiting = self.git_waiting.clone();
        self.rt.spawn(async move {
            // The queue is never closed, so a turn always comes.
            let _turn = queue.acquire().await;
            if stop_waiting(&waiting, &dir) {
                let state = status_rebased(&dir).await;
                bridge.send(git_event(dir, state, false));
            }
        });
    }

    /// Folders in an open workspace whose last status still marks files as changed. Read again
    /// on the git tick: a commit or push made elsewhere (a terminal, another session) would
    /// otherwise leave their files coloured in the tree.
    pub(super) fn dirty_cached_repos(&self) -> Vec<PathBuf> {
        self.git
            .iter()
            .filter(
                |(_, state)| matches!(state, GitState::Repo { changed, .. } if !changed.is_empty()),
            )
            .filter(|(dir, _)| {
                self.home
                    .workspaces
                    .iter()
                    .any(|w| w.is_open && dir.starts_with(&w.root_path))
            })
            .map(|(dir, _)| dir.clone())
            .collect()
    }

    /// Marks open editors for a disk check, throttled while a team streams. A trailing check is
    /// kept and run when the interval elapses or the streaming turn ends.
    pub(super) fn request_editor_check(&mut self) {
        if !self.any_team_member_streaming() {
            self.editors.checked = None;
            return;
        }
        if self.editors_refresh_pending {
            return;
        }
        let too_soon = self
            .editors
            .checked
            .and_then(|t| TEAM_REFRESH_MIN.checked_sub(t.elapsed()));
        match too_soon {
            Some(wait) => {
                self.editors_refresh_pending = true;
                self.bridge.ctx.request_repaint_after(wait);
            }
            None => self.editors.checked = None,
        }
    }

    /// Runs the trailing git/editor refreshes that were throttled while a team streamed.
    pub(super) fn tick_team_refreshes(&mut self, ctx: &egui::Context) {
        let streaming = self.any_team_member_streaming();
        if self.editors_refresh_pending {
            let due = !streaming
                || self
                    .editors
                    .checked
                    .is_none_or(|t| t.elapsed() >= TEAM_REFRESH_MIN);
            if due {
                self.editors_refresh_pending = false;
                self.editors.checked = None;
            } else if let Some(t) = self.editors.checked {
                ctx.request_repaint_after(TEAM_REFRESH_MIN.saturating_sub(t.elapsed()));
            }
        }
        let dirs: Vec<PathBuf> = self.git_throttled.iter().cloned().collect();
        for dir in dirs {
            let due = !streaming
                || self
                    .git_started
                    .get(&dir)
                    .is_none_or(|t| t.elapsed() >= TEAM_REFRESH_MIN);
            if due {
                self.git_throttled.remove(&dir);
                self.refresh_git(dir);
            } else if let Some(t) = self.git_started.get(&dir) {
                ctx.request_repaint_after(TEAM_REFRESH_MIN.saturating_sub(t.elapsed()));
            }
        }
    }

    // ----- the Git window: repos found in a workspace and their statuses -----

    pub fn open_git_window(&mut self) {
        self.git_window.get_or_insert_with(GitWindowVm::default);
        self.focus(WindowKind::Git);
    }

    /// What a click in the Git window asked for.
    pub fn run_git_action(&mut self, action: crate::windows::git::GitAction) {
        use crate::windows::git::GitAction;
        match action {
            GitAction::Refresh => {
                let ids: Vec<WorkspaceId> = self.git_scans.keys().copied().collect();
                for id in ids {
                    self.start_git_scan(id);
                }
                if let Some(id) = self
                    .home
                    .scope
                    .filter(|id| !self.git_scans.contains_key(id))
                {
                    self.start_git_scan(id);
                }
            }
            GitAction::Scan(id) => self.start_git_scan(id),
            GitAction::OpenRepo(dir) => self.open_git_changes_in(dir),
            GitAction::OpenFile(dir, rel) => self.open_git_changes_in_file(dir, rel),
        }
    }

    pub fn close_git_window(&mut self) {
        self.git_window = None;
        self.drop_window(WindowKind::Git);
    }

    /// Walks the workspace for repos, then loads their statuses one after the other; the tree
    /// of repos reaches the window as soon as the walk ends. A scan under way is dropped.
    pub fn start_git_scan(&mut self, id: WorkspaceId) {
        let Some(root) = self
            .home
            .workspaces
            .iter()
            .find(|w| w.id == id)
            .map(|w| w.root_path.clone())
        else {
            return;
        };
        self.git_scan_gen += 1;
        let gen = self.git_scan_gen;
        let scan = self.git_scans.entry(id).or_default();
        scan.gen = gen;
        scan.scanning = true;
        let (bridge, queue) = (self.bridge.clone(), self.git_queue.clone());
        self.rt.spawn(async move {
            let walk_root = root.clone();
            let mut found =
                tokio::task::spawn_blocking(move || discover::discover_repos(&walk_root))
                    .await
                    .unwrap_or_default();
            let mut dirs: Vec<PathBuf> = found.repos.iter().map(|r| r.path.clone()).collect();
            if !dirs.contains(&root) {
                // A workspace inside a bigger repo is that repo's folder.
                let r = root.clone();
                let real = tokio::task::spawn_blocking(move || std::fs::canonicalize(r).ok())
                    .await
                    .ok()
                    .flatten();
                if let (Some(top), Some(real)) = (toplevel(&root).await, real) {
                    if real != top && real.starts_with(&top) {
                        found.containing_repo = Some(top);
                        dirs.insert(0, root.clone());
                    }
                }
            }
            bridge.send(UiMsg::GitDiscovery {
                workspace_id: id,
                gen,
                discovery: found,
            });
            send_statuses(&bridge, &queue, dirs).await;
            bridge.send(UiMsg::GitScanDone {
                workspace_id: id,
                gen,
            });
        });
    }

    /// Loads the statuses of the repos a finished scan lists, again, in the background.
    fn poll_git_scan_statuses(&mut self, id: WorkspaceId) {
        let Some(root) = self
            .home
            .workspaces
            .iter()
            .find(|w| w.id == id)
            .map(|w| w.root_path.clone())
        else {
            return;
        };
        let Some(scan) = self.git_scans.get_mut(&id) else {
            return;
        };
        let Some(found) = scan.discovery.as_ref().filter(|_| !scan.scanning) else {
            return;
        };
        let mut dirs: Vec<PathBuf> = found.repos.iter().map(|r| r.path.clone()).collect();
        if found.containing_repo.is_some() {
            dirs.insert(0, root);
        }
        scan.scanning = true;
        let (gen, bridge) = (scan.gen, self.bridge.clone());
        let queue = self.git_queue.clone();
        self.rt.spawn(async move {
            send_statuses(&bridge, &queue, dirs).await;
            bridge.send(UiMsg::GitScanDone {
                workspace_id: id,
                gen,
            });
        });
    }

    /// Scans the selected workspace once the app has settled, and keeps an open Git window's
    /// statuses fresh.
    pub(super) fn poll_git_window(&mut self, ctx: &egui::Context) {
        if self.started_at.elapsed() >= SCAN_DELAY && !self.startup_loading() {
            if let Some(id) = self.home.scope {
                if !self.git_scans.contains_key(&id) {
                    self.start_git_scan(id);
                }
            }
        }
        let shown = self.layout.pane_of(WindowKind::Git).is_some_and(|id| {
            self.layout
                .pane(id)
                .is_some_and(|p| !p.collapsed && p.active_tab() == Some(WindowKind::Git))
        });
        let Some(vm) = self.git_window.as_mut().filter(|_| shown) else {
            return;
        };
        let left = GIT_WINDOW_POLL.saturating_sub(vm.last_poll.elapsed());
        if !left.is_zero() {
            ctx.request_repaint_after(left);
            return;
        }
        vm.last_poll = Instant::now();
        let ids: Vec<WorkspaceId> = self.git_scans.keys().copied().collect();
        for id in ids {
            self.poll_git_scan_statuses(id);
        }
    }

    pub(super) fn on_git_discovery(&mut self, id: WorkspaceId, gen: u64, found: Discovery) {
        if let Some(scan) = self.git_scans.get_mut(&id).filter(|s| s.gen == gen) {
            scan.discovery = Some(found);
        }
    }

    pub(super) fn on_git_scan_done(&mut self, id: WorkspaceId, gen: u64) {
        if let Some(scan) = self.git_scans.get_mut(&id).filter(|s| s.gen == gen) {
            scan.scanning = false;
        }
    }

    /// A repo the walk has not listed (found by a file in use) joins its workspace's tree.
    fn add_discovered(&mut self, id: WorkspaceId, repo: &Path, kind: Option<RepoKind>) {
        let Some(found) = self
            .git_scans
            .get_mut(&id)
            .and_then(|s| s.discovery.as_mut())
        else {
            return;
        };
        if found.repos.iter().any(|r| r.path == repo) {
            return;
        }
        found.repos.push(RepoInfo {
            path: repo.to_path_buf(),
            kind: kind.unwrap_or(RepoKind::Nested),
            is_symlink: false,
        });
        found.repos.sort_by(|a, b| a.path.cmp(&b.path));
    }

    /// Opens the git changes of `dir` with `rel` (relative to the repo root) selected.
    pub fn open_git_changes_in_file(&mut self, dir: PathBuf, rel: String) {
        let mut modal = crate::workspace::git::modal::GitModal::new(dir);
        modal.selected = Some(rel);
        self.git_modal = Some(modal);
        self.refresh_git_changes();
    }

    /// The open (or selected) workspace around `dir`; the deepest when they nest. Nothing is
    /// looked up for a folder outside every workspace.
    pub(super) fn workspace_in_dir(&self, dir: &Path) -> Option<(WorkspaceId, PathBuf)> {
        self.home
            .workspaces
            .iter()
            .filter(|w| w.is_open || self.home.scope == Some(w.id))
            .filter(|w| dir.starts_with(&w.root_path))
            .max_by_key(|w| w.root_path.components().count())
            .map(|w| (w.id, w.root_path.clone()))
    }

    /// Looks for the repo around `dir` (never above `workspace`'s root) off the UI thread;
    /// `session` follows the answer. A folder not looked up before is `Pending` meanwhile.
    pub(super) fn resolve_repo(
        &mut self,
        dir: PathBuf,
        workspace: Option<(WorkspaceId, PathBuf)>,
        session: Option<SessionId>,
    ) {
        let Some((id, root)) = workspace.or_else(|| self.workspace_in_dir(&dir)) else {
            return;
        };
        self.repo_cache
            .entry(dir.clone())
            .or_insert(RepoEntry::Pending);
        self.spawn_repo_lookup(dir, false, id, root, session);
    }

    /// Like `resolve_repo` for a path an agent's tool named: a folder (a search) is looked up
    /// itself, a file by the folder it is in.
    pub(super) fn resolve_touched(
        &mut self,
        path: PathBuf,
        workspace: (WorkspaceId, PathBuf),
        session: SessionId,
    ) {
        self.spawn_repo_lookup(path, true, workspace.0, workspace.1, Some(session));
    }

    fn spawn_repo_lookup(
        &self,
        path: PathBuf,
        may_be_file: bool,
        id: WorkspaceId,
        root: PathBuf,
        session: Option<SessionId>,
    ) {
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            let dir = match path.parent() {
                Some(parent) if may_be_file && !path.is_dir() => parent.to_path_buf(),
                _ => path,
            };
            let repo = find_repo_root(&dir, &root);
            let kind = repo.as_ref().and_then(|r| discover::classify(r, &root));
            bridge.send(UiMsg::RepoResolved {
                dir,
                workspace_id: Some(id),
                repo,
                kind,
                session,
            });
        });
    }

    /// A lookup finished: remember it, point the workspace (and the session that edited there)
    /// at the repo, and load its status.
    pub(super) fn on_repo_resolved(
        &mut self,
        dir: PathBuf,
        workspace_id: Option<WorkspaceId>,
        repo: Option<PathBuf>,
        kind: Option<RepoKind>,
        session: Option<SessionId>,
    ) {
        let entry = RepoEntry::Resolved(repo.clone());
        let known = self.repo_cache.insert(dir, entry.clone()) == Some(entry);
        if let Some(r) = &repo {
            self.repo_cache
                .insert(r.clone(), RepoEntry::Resolved(Some(r.clone())));
            if let Some(id) = workspace_id {
                self.workspace_repo.insert(id, r.clone());
                self.add_discovered(id, r, kind);
            }
        }
        // A loose file outside any repo leaves the session where it was.
        if let (Some(r), Some(vm)) = (&repo, session.and_then(|id| self.sessions.get_mut(&id))) {
            vm.active_repo = Some(r.clone());
            let multi = vm.session.multi_session_id;
            if let Some(m) = multi.and_then(|id| self.multi_sessions.get_mut(&id)) {
                m.active_repo = Some(r.clone());
            }
        }
        if let Some(r) = repo {
            if !known || session.is_some() || !self.git.contains_key(&r) {
                self.refresh_git(r);
            }
        }
        self.sync_active_git();
    }

    /// Loads the status of the folder the status bar describes, once it changed and its repo is
    /// known (asking git about a folder before that would flash "not a repo").
    pub(super) fn sync_active_git(&mut self) {
        let Some(dir) = self.settled_active_dir() else {
            return;
        };
        if self.git_dir.as_ref() != Some(&dir) {
            self.git_dir = Some(dir.clone());
            self.refresh_git(dir);
        }
    }

    /// `repo` is the root a cached lookup, a workspace or a session points at.
    fn repo_in_use(&self, repo: &Path) -> bool {
        self.repo_cache
            .values()
            .any(|e| matches!(e, RepoEntry::Resolved(Some(r)) if r == repo))
            || self.workspace_repo.values().any(|r| r == repo)
            || self
                .sessions
                .values()
                .any(|vm| vm.active_repo.as_deref() == Some(repo))
    }

    /// A status failed with "not a repo": that may be a timeout, so the `.git` is checked
    /// before anything that points at the repo is dropped.
    pub(super) fn check_repo_gone(&mut self, dir: &Path) {
        if !self.repo_in_use(dir) {
            return;
        }
        let (dir, bridge) = (dir.to_path_buf(), self.bridge.clone());
        self.rt.spawn_blocking(move || {
            let exists = dir.join(".git").exists();
            bridge.send(UiMsg::RepoCheckGone { dir, exists });
        });
    }

    pub(super) fn on_repo_check(&mut self, dir: &Path, exists: bool) {
        if exists {
            return;
        }
        self.repo_cache
            .retain(|k, e| k != dir && !matches!(e, RepoEntry::Resolved(Some(r)) if r == dir));
        self.workspace_repo.retain(|_, r| r != dir);
        for vm in self.sessions.values_mut() {
            if vm.active_repo.as_deref() == Some(dir) {
                vm.active_repo = None;
            }
        }
        for vm in self.multi_sessions.values_mut() {
            if vm.active_repo.as_deref() == Some(dir) {
                vm.active_repo = None;
            }
        }
        self.git_dir = None;
        self.rebuild_git_changed();
    }

    /// Per open workspace, the changed paths of every cached repo in it, and the folders from
    /// each dirty nested repo up to the workspace root, so the tree can colour them. Rebuilt
    /// when a status arrives, not per frame.
    pub(super) fn rebuild_git_changed(&mut self) {
        let mut merged = HashMap::new();
        for w in self.home.workspaces.iter().filter(|w| w.is_open) {
            let root = &w.root_path;
            let mut set = HashSet::new();
            for (repo, state) in &self.git {
                let GitState::Repo { changed, .. } = state else {
                    continue;
                };
                if changed.is_empty() || !repo.starts_with(root) {
                    continue;
                }
                set.extend(changed.iter().cloned());
                set.extend(
                    repo.ancestors()
                        .take_while(|a| *a != root.as_path())
                        .map(Path::to_path_buf),
                );
            }
            if !set.is_empty() {
                merged.insert(root.clone(), set);
            }
        }
        self.git_changed = merged;
    }

    /// Opens the modal over the uncommitted changes at or below `dir`.
    pub fn open_git_changes_in(&mut self, dir: PathBuf) {
        self.git_modal = Some(crate::workspace::git::modal::GitModal::new(dir));
        self.refresh_git_changes();
    }

    /// Lists the changed files again; the selected file's diff follows once they arrive.
    pub fn refresh_git_changes(&mut self) {
        let Some(modal) = self.git_modal.as_mut() else {
            return;
        };
        self.git_list_gen = self.git_list_gen.wrapping_add(1);
        self.git_diff_gen = self.git_diff_gen.wrapping_add(1);
        let generation = self.git_list_gen;
        modal.state = crate::workspace::git::modal::LoadState::Loading;
        modal.diff = None;
        let (dir, bridge) = (modal.dir.clone(), self.bridge.clone());
        self.rt.spawn(async move {
            let result = crate::workspace::git::changes::list(&dir).await;
            bridge.send(UiMsg::GitChanges {
                generation,
                dir,
                result,
            });
        });
    }

    pub(super) fn on_git_changes(
        &mut self,
        generation: u64,
        dir: &Path,
        result: Result<
            crate::workspace::git::changes::Changes,
            crate::workspace::git::changes::ListError,
        >,
    ) {
        if generation != self.git_list_gen {
            return;
        }
        let Some(modal) = self.git_modal.as_mut().filter(|m| m.dir == dir) else {
            return;
        };
        let next = modal.apply_changes(result);
        if let Some(rel) = next {
            self.select_git_file(rel);
        }
    }

    /// Selects a file in the git modal and loads its diff off the UI thread.
    pub fn select_git_file(&mut self, rel: String) {
        let Some(modal) = self.git_modal.as_mut() else {
            return;
        };
        let Some((top, base, file)) = modal.lookup_file(&rel) else {
            return;
        };
        self.git_diff_gen = self.git_diff_gen.wrapping_add(1);
        let generation = self.git_diff_gen;
        modal.selected = Some(rel.clone());
        modal.diff = None;
        let (dir, bridge) = (modal.dir.clone(), self.bridge.clone());
        self.rt.spawn(async move {
            let result = crate::workspace::git::changes::diff(&top, &base, &file).await;
            bridge.send(UiMsg::GitDiff {
                generation,
                dir,
                rel,
                result,
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_paths_follow_the_symlinked_form_of_the_workspace() {
        let changed: HashSet<PathBuf> = ["/real/ws/a.rs", "/real/ws/src", "/real"]
            .into_iter()
            .map(PathBuf::from)
            .collect();
        let got = rebase_changed(&changed, Path::new("/real/ws"), Path::new("/link/ws"));
        let want: HashSet<PathBuf> = ["/link/ws/a.rs", "/link/ws/src", "/real"]
            .into_iter()
            .map(PathBuf::from)
            .collect();
        assert_eq!(got, want);
    }
}
