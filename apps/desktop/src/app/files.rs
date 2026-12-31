//! Open files, editors, the file tree, attachments and memory windows.

use super::*;
use crate::app::dialogs::file_action::{Naming, PendingFile};
use crate::chat::rich::path_links::ChatLink;
use crate::workspace::file_ops;

/// What the file tree's menu did on disk.
pub enum FileChange {
    Created {
        path: PathBuf,
        folder: bool,
    },
    Pasted(PathBuf),
    /// A cut entry pasted somewhere else.
    Moved {
        cut: CutFile,
        to: PathBuf,
    },
    /// The move did not happen: the cut stands.
    MoveFailed(CutFile),
    Renamed {
        from: PathBuf,
        to: PathBuf,
    },
    Trashed(PathBuf),
}

/// The entry Cut in the tree, which the next Paste moves.
pub struct CutFile {
    path: PathBuf,
    /// What the clipboard held right after: anything else there since means the cut is off.
    clipboard: Vec<PathBuf>,
}

impl App {
    /// The window a memory change came from, and where it works.
    pub(super) fn memory_window(
        &self,
        session_id: Option<SessionId>,
        multi_id: Option<MultiSessionId>,
    ) -> Option<(WindowKind, memory::Place)> {
        if let Some(id) = multi_id {
            let team = self.multi_sessions.get(&id)?;
            let place = memory::Place {
                workspace_id: team.multi.workspace_id,
                cwd: team.cwd.clone(),
                worktree: None,
                team: team.saved_team.clone(),
            };
            return Some((WindowKind::MultiSession(id), place));
        }
        let vm = self.sessions.get(&session_id?)?;
        let place = memory::Place {
            workspace_id: vm.session.workspace_id,
            cwd: vm.cwd.clone(),
            worktree: None,
            team: None,
        };
        Some((WindowKind::Session(vm.session.id), place))
    }

    /// The workspace `Memory -> Workspace memory` opens: the focused chat's, else the one
    /// selected in the sidebar.
    pub(crate) fn memory_workspace(&self) -> Option<memory::Place> {
        let focused = self
            .focused_session()
            .and_then(|id| self.memory_window(Some(id), None))
            .or_else(|| {
                let id = self.focused_multi_session()?;
                self.memory_window(None, Some(id))
            })
            .map(|(_, place)| place);
        focused.or_else(|| {
            let id = self.home.scope?;
            let ws = self.home.workspaces.iter().find(|w| w.id == id)?;
            Some(memory::Place {
                workspace_id: id,
                cwd: ws.root_path.clone(),
                worktree: None,
                team: None,
            })
        })
    }

    /// Opens a memory file in Xade Code's editor, first creating a missing one off the UI thread.
    /// `place` picks the workspace file; the global one needs none.
    pub(crate) fn open_memory(&self, scope: MemoryScope, place: Option<memory::Place>) {
        let place = place.unwrap_or_else(|| memory::Place {
            workspace_id: WorkspaceId::new(),
            cwd: PathBuf::new(),
            worktree: None,
            team: None,
        });
        let (store, bridge) = (
            MemoryStore::new(self.memory_dir.clone()),
            self.bridge.clone(),
        );
        self.rt
            .spawn_blocking(move || match store.ensure_file(scope, &place) {
                Ok(path) => bridge.send(UiMsg::FilePicked(path)),
                Err(e) => bridge.send(UiMsg::Report(ErrorReport::new(
                    crate::i18n::t().app.err_open_memory,
                    e.to_string(),
                ))),
            });
    }

    /// Opens a team's `instructions.md` in Xade Code's editor, creating it empty when missing.
    pub(crate) fn open_team_instructions(&self, id: TeamId) {
        let (store, bridge) = (
            TeamStore::beside(self.memory_dir.clone()),
            self.bridge.clone(),
        );
        self.rt
            .spawn_blocking(move || match store.ensure_instructions(id) {
                Ok(path) => bridge.send(UiMsg::FilePicked(path)),
                Err(e) => bridge.send(UiMsg::Report(ErrorReport::new(
                    crate::i18n::t().app.err_open_instructions,
                    e.to_string(),
                ))),
            });
    }

    /// After the user saved a memory file, the cards ask what the files hold now.
    pub(super) fn refresh_memory(&self, saved: &Path) {
        let saved_dir = saved.parent().map(file_tree::normalize_path);
        if saved_dir.as_deref() != Some(file_tree::normalize_path(&self.memory_dir).as_path()) {
            return;
        }
        let known: HashSet<WorkspaceId> = self.memory.lock().workspaces().into_iter().collect();
        let mut places: HashMap<WorkspaceId, PathBuf> = HashMap::new();
        for ws in &self.home.workspaces {
            if known.contains(&ws.id) {
                places.entry(ws.id).or_insert_with(|| ws.root_path.clone());
            }
        }
        for vm in self.sessions.values() {
            if known.contains(&vm.session.workspace_id) {
                places
                    .entry(vm.session.workspace_id)
                    .or_insert_with(|| vm.cwd.clone());
            }
        }
        for team in self.multi_sessions.values() {
            if known.contains(&team.multi.workspace_id) {
                places
                    .entry(team.multi.workspace_id)
                    .or_insert_with(|| team.cwd.clone());
            }
        }
        for (workspace_id, cwd) in places {
            let place = memory::Place {
                workspace_id,
                cwd,
                worktree: None,
                team: None,
            };
            let _ = self.cmd_tx.send(ManagerCmd::ReadMemorySnapshot { place });
        }
        // A team's file is read through a multi-session that belongs to it.
        for multi in self.multi_sessions.values() {
            if multi.saved_team.is_some() {
                let place = memory::Place {
                    workspace_id: multi.multi.workspace_id,
                    cwd: multi.cwd.clone(),
                    worktree: None,
                    team: multi.saved_team.clone(),
                };
                let _ = self.cmd_tx.send(ManagerCmd::ReadMemorySnapshot { place });
            }
        }
    }

    /// A file link clicked in chat: folders go to the system's file manager, web pages to the
    /// browser, anything else to the editor, at the line the link names.
    pub fn open_chat_link(&mut self, link: ChatLink) {
        if link.path.is_dir() {
            crate::logging::open_dir(&link.path);
        } else if canvas::is_html(&link.path) {
            self.media.canvases.open_file(link.path);
        } else {
            self.open_path_at(link.path, link.line);
        }
    }

    pub(super) fn on_canvas_opened(&mut self, done: canvas::Done) {
        if let Some(hash) = done.hash {
            self.media.canvases.finished(hash, done.result.is_ok());
        }
        if let Err(e) = done.result {
            self.report(ErrorReport::new(crate::i18n::t().app.err_open_browser, e));
        }
    }

    /// Opens a file in Xade Code's editor: focuses the window when it is already open, else shows its
    /// window at once, under a loading overlay, while the file is read off the UI thread.
    pub fn open_path(&mut self, path: PathBuf) {
        self.open_path_at(path, None);
    }

    /// Opens a file in a window of its own, split from the focused one, instead of as a tab.
    pub fn open_path_in_new_window(&mut self, path: PathBuf) {
        self.request_new_window(None);
        self.open_path(path);
        // The window was shown (or the file is open) by now; nothing is left waiting.
        self.pending_new_window = None;
    }

    /// Opens a check's multi-line script in an in-memory `.sh` window, focusing it when the same
    /// script is already open and untouched.
    pub fn open_script_in_new_window(&mut self, name: String, script: String) {
        if let Some(id) = self.editors.find_scratch(&name, &script) {
            self.focus(WindowKind::Editor(id));
            return;
        }
        self.request_new_window(None);
        let id = self.editors.create_scratch(name, script);
        self.focus(WindowKind::Editor(id));
        self.pending_new_window = None;
    }

    /// Like `open_path`, then scrolls the text to the 1-based `line` once it is on screen: now
    /// for a window already open, after the read for one still loading.
    pub fn open_path_at(&mut self, path: PathBuf, line: Option<usize>) {
        let path = self
            .resolve_in_open_workspace(&path)
            .map(|(_, target)| target)
            .unwrap_or_else(|| file_tree::normalize_path(&path));
        if let Some(id) = self.editors.find_path(&path) {
            self.focus(WindowKind::Editor(id));
            if let Some(vm) = self.editors.map.get_mut(&id) {
                vm.go_to_line(line);
            }
            return;
        }
        let id = self.editors.create_loading(path.clone());
        if let Some(vm) = self.editors.map.get_mut(&id) {
            vm.go_to_line(line);
        }
        self.focus(WindowKind::Editor(id));
        self.read_file_for(id, path);
    }

    /// Reads `path` off the UI thread for the loading window `id`.
    fn read_file_for(&self, id: EditorId, path: PathBuf) {
        let (bridge, style) = (self.bridge.clone(), self.bridge.ctx.global_style());
        self.rt.spawn_blocking(move || {
            let content = editor::Loaded::read(&path, &style).map(Box::new);
            bridge.send(UiMsg::FileOpened { id, path, content });
        });
    }

    /// Runs the highlightings editor windows asked for, off the UI thread.
    pub fn highlight_later(&self, job: editor::HighlightJob) {
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            let id = job.id;
            if let Some(done) = job.run() {
                bridge.send(UiMsg::Highlighted {
                    id,
                    done: Box::new(done),
                });
            }
        });
    }

    /// Expands a tree folder (reading it in the background) or collapses it.
    pub fn toggle_dir(&mut self, path: &std::path::Path) {
        if !self.tree.toggle(path) {
            return;
        }
        self.read_tree_dir(path.to_path_buf());
    }

    /// Ensures a tree folder is expanded, reading it in the background if not already open.
    pub(super) fn expand_dir(&mut self, path: &std::path::Path) {
        if self.tree.expand(path) {
            self.read_tree_dir(path.to_path_buf());
        }
    }

    pub(super) fn read_tree_dir(&self, path: PathBuf) {
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            let result = file_tree::read_listing(&path);
            bridge.send(UiMsg::DirListed { path, result });
        });
    }

    /// Resolves `path` (handling `.`/`..` and symlinked workspace roots such as macOS `/var` →
    /// `/private/var`) against the deepest containing open workspace, returning `(root, target)`
    /// anchored under that workspace's `root_path` so file-tree keys and editor paths match.
    pub(super) fn resolve_in_open_workspace(&self, path: &Path) -> Option<(PathBuf, PathBuf)> {
        let find_direct = |target: &Path| {
            self.home
                .workspaces
                .iter()
                .filter(|w| w.is_open && target.starts_with(&w.root_path))
                .max_by_key(|w| w.root_path.as_os_str().len())
                .map(|w| (w.root_path.clone(), target.to_path_buf()))
        };
        let clean = file_tree::normalize_path(path);
        if let Some(found) = find_direct(&clean) {
            return Some(found);
        }
        let canon = std::fs::canonicalize(&clean).ok()?;
        if let Some(found) = find_direct(&canon) {
            return Some(found);
        }
        self.home
            .workspaces
            .iter()
            .filter(|w| w.is_open)
            .filter_map(|w| {
                let canon_root = std::fs::canonicalize(&w.root_path).ok()?;
                let rel = canon.strip_prefix(&canon_root).ok()?;
                Some((
                    canon_root.as_os_str().len(),
                    w.root_path.clone(),
                    w.root_path.join(rel),
                ))
            })
            .max_by_key(|(len, _, _)| *len)
            .map(|(_, root, target)| (root, target))
    }

    /// Shows the sidebar, recursively expands the containing open workspace down to `path`'s
    /// parent folder (symlinked folders expand like any other), and schedules a scroll to the
    /// row once loaded.
    pub fn reveal_file_in_sidebar(&mut self, path: &Path) {
        let Some((root, target)) = self.resolve_in_open_workspace(path) else {
            self.warn(crate::i18n::t().app.warn_not_in_workspace);
            return;
        };
        if let Some((dirs, scroll_row)) = file_tree::reveal_plan(&root, &target) {
            self.set_sidebar_visible(true);
            self.home.sidebar_tab = crate::windows::home::SidebarTab::Files;
            self.tree.set_scroll_target(scroll_row);
            for dir in dirs {
                self.expand_dir(&dir);
            }
        }
    }

    /// Collapses every expanded folder in the sidebar file tree.
    pub fn collapse_file_tree(&mut self) {
        self.tree.collapse_all();
    }

    /// Re-reads every expanded folder (at most once per `running::POLL`) so files and folders
    /// created outside the tree show up; the old listing stays visible until the new one lands.
    /// A hidden sidebar is not re-read, and an unchanged listing is not sent.
    pub(super) fn refresh_tree(&mut self) {
        if !self.sidebar_visible
            || self
                .tree_checked
                .is_some_and(|t| t.elapsed() < running::POLL)
        {
            return;
        }
        self.tree_checked = Some(Instant::now());
        for (path, shown) in self.tree.expanded() {
            let bridge = self.bridge.clone();
            self.rt.spawn_blocking(move || {
                let result = file_tree::read_listing(&path);
                if shown.is_none() || result.as_ref().ok() != shown.as_ref() {
                    bridge.send(UiMsg::DirListed { path, result });
                }
            });
        }
    }

    pub fn tree_action(&mut self, action: TreeAction) {
        match action {
            TreeAction::Toggle(path) => self.toggle_dir(&path),
            TreeAction::Open(path) => self.open_path(path),
            TreeAction::OpenInNewWindow(path) => self.open_path_in_new_window(path),
            TreeAction::Attach(path) => self.attach_to_chat(path),
            TreeAction::Reveal(dir) => logging::open_dir(&dir),
            TreeAction::GitChanges(dir) => self.open_git_changes_in(dir),
            TreeAction::OpenTerminal(dir) => {
                self.open_terminal_in(dir);
            }
            TreeAction::NewFile(dir) => self.ask_name(Naming::NewFile(dir)),
            TreeAction::NewFolder(dir) => self.ask_name(Naming::NewFolder(dir)),
            TreeAction::Cut(path) => self.cut_file(path),
            TreeAction::Copy(path) => {
                self.copy_file(&path);
            }
            TreeAction::Paste(dir) => self.paste_files(dir),
            TreeAction::Rename { root, path } => self.tree.start_rename(root, path),
            TreeAction::RenameTo { path, name } => self.rename_file(path, name),
            TreeAction::Delete(path) => self.pending_file = Some(PendingFile::Delete(path)),
            TreeAction::DragStart { path, name } => {
                if self.view == View::Workspace {
                    let openable = editor::is_openable_file(&path);
                    self.file_drag = Some(crate::workspace::file_drag::FileDrag {
                        path,
                        name,
                        openable,
                    });
                }
            }
        }
    }

    fn ask_name(&mut self, what: Naming) {
        self.pending_file = Some(PendingFile::Name {
            what,
            name: String::new(),
            focus: true,
        });
    }

    /// Mentions `path` in the current session: the focused chat, else the one focused last.
    fn attach_to_chat(&mut self, path: PathBuf) {
        let chat = |k: &WindowKind| {
            matches!(k, WindowKind::Session(_) | WindowKind::MultiSession(_))
                && self.layout.contains_kind(*k)
        };
        let target = self
            .focused()
            .filter(chat)
            .or(self.last_chat.filter(chat))
            .or_else(|| {
                self.layout
                    .all_kinds()
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .find(chat)
            });
        let Some(target) = target else {
            self.warn(crate::i18n::t().workspace.file_no_session);
            return;
        };
        // Focusing opens a collapsed pane, so the mention is seen.
        self.focus(target);
        self.bridge.send(UiMsg::Attached {
            target,
            paths: vec![path],
        });
    }

    /// Applies a file drop: attaches mentions to a chat, opens supported files as new editor
    /// tabs in a non-chat pane, or opens them as regular file windows. Returns `true` when the
    /// target handled the drop.
    pub(crate) fn apply_file_drop(
        &mut self,
        target: crate::workspace::file_drag::FileDropTarget,
        paths: &[PathBuf],
    ) -> bool {
        match target {
            crate::workspace::file_drag::FileDropTarget::Chat(kind) => {
                self.attach_paths_to(kind, paths)
            }
            crate::workspace::file_drag::FileDropTarget::OpenInPane(pane_id) => {
                self.open_paths_in_pane(pane_id, paths);
                true
            }
            crate::workspace::file_drag::FileDropTarget::OpenNew => {
                self.open_paths_as_files(paths);
                true
            }
        }
    }

    /// Opens each supported file in `paths` as a regular file window (the first in its own window,
    /// any additional ones as tabs beside it), warning on oversized supported files and skipping
    /// directories and binary files.
    pub(crate) fn open_paths_as_files(&mut self, paths: &[PathBuf]) {
        let mut opened_any = false;
        for path in paths {
            match editor::check_openable_file(path) {
                editor::Openable::Yes => {
                    if !opened_any {
                        self.open_path_in_new_window(path.clone());
                        opened_any = true;
                    } else {
                        self.open_path(path.clone());
                    }
                }
                editor::Openable::TooLarge(msg) => {
                    self.warn(msg);
                }
                editor::Openable::Folder => {
                    self.warn(crate::i18n::t().app.warn_drop_folder);
                }
                editor::Openable::Unsupported => {}
            }
        }
    }

    /// Opens each supported file in `paths` as a tab in `pane_id`, warning on oversized
    /// supported files and silently skipping directories and binary files.
    pub(crate) fn open_paths_in_pane(&mut self, pane_id: PaneId, paths: &[PathBuf]) {
        for path in paths {
            match editor::check_openable_file(path) {
                editor::Openable::Yes => {
                    if self.layout.pane(pane_id).is_some() {
                        self.layout.focused_pane = Some(pane_id);
                    }
                    self.open_path(path.clone());
                }
                editor::Openable::TooLarge(msg) => {
                    self.warn(msg);
                }
                editor::Openable::Folder => {
                    self.warn(crate::i18n::t().app.warn_drop_folder);
                }
                editor::Openable::Unsupported => {}
            }
        }
    }

    /// Adds `paths` as mentions in `target`'s composer, activating it and focusing its input.
    /// Returns `false` when `target` is not an open chat.
    pub(crate) fn attach_paths_to(&mut self, target: WindowKind, paths: &[PathBuf]) -> bool {
        let attached = match target {
            WindowKind::Session(id) => match self.sessions.get_mut(&id) {
                Some(vm) => {
                    composer::insert_mentions(vm, paths);
                    true
                }
                None => false,
            },
            WindowKind::MultiSession(id) => match self.multi_sessions.get_mut(&id) {
                Some(mvm) => {
                    if let Some(msg) = composer::append_mentions(&mut mvm.input, &mvm.cwd, paths) {
                        mvm.attach_note = Some((msg, std::time::Instant::now()));
                    }
                    true
                }
                None => false,
            },
            _ => false,
        };
        if !attached {
            return false;
        }
        self.activate(target);
        self.request_composer_focus(target);
        true
    }

    /// Puts the file itself on the system clipboard, so Paste works here and in other apps.
    fn copy_file(&mut self, path: &Path) -> bool {
        self.cut = None;
        let copied = arboard::Clipboard::new().and_then(|mut c| c.set().file_list(&[path]));
        if let Err(e) = copied {
            let title = crate::i18n::t().workspace.file_copy_failed;
            self.report(ErrorReport::new(title, e.to_string()));
            return false;
        }
        true
    }

    /// Copy, but the next Paste in the tree moves the entry.
    fn cut_file(&mut self, path: PathBuf) {
        if !self.copy_file(&path) {
            return;
        }
        self.cut =
            crate::chat::composer::clipboard_files().map(|clipboard| CutFile { path, clipboard });
    }

    /// Moves the cut entry into `dir`, or copies the files on the clipboard (from the tree or
    /// another app) there.
    fn paste_files(&mut self, dir: PathBuf) {
        let Some(files) = crate::chat::composer::clipboard_files() else {
            self.warn(crate::i18n::t().workspace.file_nothing_to_paste);
            return;
        };
        let bridge = self.bridge.clone();
        let failed = |file: &Path, e: String| {
            UiMsg::Report(ErrorReport::new(
                crate::i18n::t().workspace.file_paste_failed,
                format!("{}: {e}", file.display()),
            ))
        };
        if let Some(cut) = self.cut.take().filter(|cut| cut.clipboard == files) {
            // Already there: nothing to move, and the cut stands.
            if cut.path.parent() == Some(dir.as_path()) {
                self.cut = Some(cut);
                return;
            }
            self.rt
                .spawn_blocking(move || match file_ops::move_into(&cut.path, &dir) {
                    Ok(to) => bridge.send(UiMsg::FileChanged(FileChange::Moved { cut, to })),
                    Err(e) => {
                        bridge.send(failed(&cut.path, e));
                        bridge.send(UiMsg::FileChanged(FileChange::MoveFailed(cut)));
                    }
                });
            return;
        }
        self.rt.spawn_blocking(move || {
            for file in files {
                bridge.send(match file_ops::copy_into(&file, &dir) {
                    Ok(new) => UiMsg::FileChanged(FileChange::Pasted(new)),
                    Err(e) => failed(&file, e),
                });
            }
        });
    }

    /// Renames an entry to the name typed in its row.
    fn rename_file(&self, from: PathBuf, name: String) {
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            bridge.send(match file_ops::rename(&from, &name) {
                Ok(to) => UiMsg::FileChanged(FileChange::Renamed { from, to }),
                Err(e) => UiMsg::Report(ErrorReport::new(
                    crate::i18n::t().workspace.file_rename_failed,
                    e,
                )),
            });
        });
    }

    /// Creates a file or folder with the name typed in the dialog.
    pub(crate) fn name_file(&self, what: Naming, name: String) {
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            let t = &crate::i18n::t().workspace;
            let create = |dir: &Path, folder: bool| {
                file_ops::create(dir, &name, folder)
                    .map(|path| FileChange::Created { path, folder })
                    .map_err(|e| ErrorReport::new(t.file_create_failed, e))
            };
            let done = match what {
                Naming::NewFile(dir) => create(&dir, false),
                Naming::NewFolder(dir) => create(&dir, true),
            };
            bridge.send(match done {
                Ok(change) => UiMsg::FileChanged(change),
                Err(report) => UiMsg::Report(report),
            });
        });
    }

    pub(crate) fn trash_file(&self, path: PathBuf) {
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            bridge.send(match file_ops::trash(&path) {
                Ok(()) => UiMsg::FileChanged(FileChange::Trashed(path)),
                Err(e) => UiMsg::Report(ErrorReport::new(
                    crate::i18n::t().workspace.file_delete_failed,
                    e,
                )),
            });
        });
    }

    /// Brings the tree and the editor windows up to date with a change made from the tree.
    pub(super) fn on_file_changed(&mut self, change: FileChange) {
        match change {
            FileChange::Created { path, folder } => {
                if let Some(dir) = path.parent() {
                    self.expand_dir(dir);
                }
                if !folder {
                    self.open_path(path);
                }
            }
            FileChange::Moved { cut, to } => {
                // The cut files are gone from where the clipboard points.
                if crate::chat::composer::clipboard_files().as_ref() == Some(&cut.clipboard) {
                    let _ = arboard::Clipboard::new().and_then(|mut c| c.clear());
                }
                if let Some(dir) = to.parent() {
                    self.expand_dir(dir);
                }
                self.follow_move(&cut.path, &to);
            }
            FileChange::MoveFailed(cut) => {
                self.cut.get_or_insert(cut);
            }
            FileChange::Pasted(new) => {
                if let Some(dir) = new.parent() {
                    self.expand_dir(dir);
                }
            }
            FileChange::Renamed { from, to } => self.follow_move(&from, &to),
            FileChange::Trashed(path) => {
                // Unsaved text stays open: saving it brings the file back.
                let gone: Vec<EditorId> = self
                    .editors
                    .map
                    .iter()
                    .filter(|(_, vm)| !vm.dirty)
                    .filter(|(_, vm)| vm.path.as_ref().is_some_and(|p| p.starts_with(&path)))
                    .map(|(&id, _)| id)
                    .collect();
                for id in gone {
                    self.close_editor(id);
                }
                if self.tree.is_expanded(&path) {
                    self.tree.toggle(&path);
                }
            }
        }
        // Re-read the expanded folders now rather than at the next poll.
        self.tree_checked = None;
    }

    /// Points editor windows and expanded folders at where an entry now is.
    fn follow_move(&mut self, from: &Path, to: &Path) {
        // Renamed to the name it had.
        if from == to {
            return;
        }
        for vm in self.editors.map.values_mut() {
            let Some(rest) = vm.path.as_ref().and_then(|p| p.strip_prefix(from).ok()) else {
                continue;
            };
            // Joining an empty rest would add a trailing separator.
            vm.path = Some(if rest.as_os_str().is_empty() {
                to.to_path_buf()
            } else {
                to.join(rest)
            });
        }
        if self.tree.is_expanded(from) {
            self.tree.toggle(from);
            self.expand_dir(to);
        }
        self.save_windows();
    }

    /// Lists a session or multi-session folder's files in the background for `#` autocomplete.
    pub fn index_files_for(&mut self, target: WindowKind) {
        let root = match target {
            WindowKind::Session(id) => {
                let Some(vm) = self.sessions.get_mut(&id) else {
                    return;
                };
                vm.mention.files = crate::chat::mention::Files::Loading;
                vm.cwd.clone()
            }
            WindowKind::MultiSession(id) => {
                let Some(vm) = self.multi_sessions.get_mut(&id) else {
                    return;
                };
                vm.mention.files = crate::chat::mention::Files::Loading;
                vm.cwd.clone()
            }
            _ => return,
        };
        let bridge = self.bridge.clone();
        self.rt.spawn(async move {
            let listed =
                tokio::task::spawn_blocking(move || crate::chat::mention::list_files(&root)).await;
            match listed {
                Ok(files) => bridge.send(UiMsg::Files { target, files }),
                Err(e) => {
                    let report =
                        ErrorReport::new(crate::i18n::t().app.err_list_files, e.to_string());
                    bridge.send(UiMsg::Report(report));
                    bridge.send(UiMsg::Files {
                        target,
                        files: Vec::new(),
                    });
                }
            }
        });
    }

    /// Opens the file quick-open over the selected workspace, or every open one when none is
    /// selected, listing their files in the background.
    pub(super) fn open_file_picker(&mut self) {
        let roots: Vec<(String, PathBuf)> = self
            .home
            .workspaces
            .iter()
            .filter(|w| w.is_open && self.home.scope.is_none_or(|id| id == w.id))
            .map(|w| (w.display_name.clone(), w.root_path.clone()))
            .collect();
        let paths: Vec<PathBuf> = roots.iter().map(|(_, p)| p.clone()).collect();
        self.file_picker = Some(FilePicker::new(roots, self.home.scope.is_some()));
        if paths.is_empty() {
            return;
        }
        let bridge = self.bridge.clone();
        self.rt.spawn(async move {
            let walk = paths.clone();
            let listed = tokio::task::spawn_blocking(move || {
                walk.iter()
                    .map(|p| crate::chat::mention::list_files(p))
                    .collect::<Vec<_>>()
            })
            .await;
            match listed {
                Ok(files) => bridge.send(UiMsg::PickerFiles {
                    roots: paths,
                    files,
                }),
                Err(e) => {
                    let report =
                        ErrorReport::new(crate::i18n::t().app.err_list_files, e.to_string());
                    bridge.send(UiMsg::Report(report));
                    bridge.send(UiMsg::PickerFiles {
                        files: vec![Vec::new(); paths.len()],
                        roots: paths,
                    });
                }
            }
        });
    }

    /// Encodes and saves a pasted clipboard image off the UI thread; it comes back as an
    /// `ImageAttached` mention or note. The composer shows a skeleton until then.
    pub fn attach_image_for(
        &mut self,
        target: WindowKind,
        image: std::sync::Arc<egui::ColorImage>,
    ) {
        match target {
            WindowKind::Session(id) => {
                if let Some(vm) = self.sessions.get_mut(&id) {
                    vm.attaching += 1;
                }
            }
            WindowKind::MultiSession(id) => {
                if let Some(vm) = self.multi_sessions.get_mut(&id) {
                    vm.attaching += 1;
                }
            }
            _ => {}
        }
        let bridge = self.bridge.clone();
        self.rt.spawn(async move {
            let saved =
                tokio::task::spawn_blocking(move || crate::chat::attach::save_pasted_image(&image))
                    .await;
            let result = match saved {
                Ok(result) => result,
                Err(e) => Err((crate::i18n::t().app.err_save_image)(&e.to_string())),
            };
            bridge.send(UiMsg::ImageAttached { target, result });
        });
    }

    /// A multi-file dialog starting in the session or multi-session folder; picks become mentions.
    pub fn attach_dialog_for(&self, target: WindowKind) {
        let dir = match target {
            WindowKind::Session(id) => self.sessions.get(&id).map(|vm| vm.cwd.clone()),
            WindowKind::MultiSession(id) => self.multi_sessions.get(&id).map(|vm| vm.cwd.clone()),
            _ => None,
        };
        let Some(dir) = dir else {
            return;
        };
        let bridge = self.bridge.clone();
        self.rt.spawn(async move {
            let Some(files) = rfd::AsyncFileDialog::new()
                .set_directory(dir)
                .pick_files()
                .await
            else {
                return;
            };
            let paths = files.iter().map(|f| f.path().to_path_buf()).collect();
            bridge.send(UiMsg::Attached { target, paths });
        });
    }

    /// Saves a chat picture where the user picks, all off the UI thread.
    pub(super) fn save_image(&self, save: crate::chat::media::SaveImage) {
        let bridge = self.bridge.clone();
        self.rt.spawn(async move {
            let t = &crate::i18n::t().chat;
            let read = tokio::task::spawn_blocking(move || save.read()).await;
            let (name, bytes) = match read.map_err(|e| e.to_string()).and_then(|read| read) {
                Ok(read) => read,
                Err(e) => {
                    bridge.send(UiMsg::Warn((t.rich_image_not_saved)(&e)));
                    return;
                }
            };
            let mut dialog = rfd::AsyncFileDialog::new()
                .set_title(t.rich_save_image)
                .set_file_name(name);
            if let Some(dir) = dirs::download_dir() {
                dialog = dialog.set_directory(dir);
            }
            let Some(file) = dialog.save_file().await else {
                return;
            };
            let path = file.path().to_path_buf();
            tokio::task::spawn_blocking(move || {
                let message = match std::fs::write(&path, bytes) {
                    Ok(()) => (t.rich_image_saved)(&path.display().to_string()),
                    Err(e) => (t.rich_image_not_saved)(&e.to_string()),
                };
                bridge.send(UiMsg::Warn(message));
            });
        });
    }

    pub fn new_editor(&mut self) {
        let id = self.editors.create(None, String::new());
        self.focus(WindowKind::Editor(id));
    }

    /// Cmd+O: a file dialog off the UI thread, then `open_path`.
    pub fn open_file_dialog(&self) {
        let (dir, bridge) = (self.target_dir(), self.bridge.clone());
        self.rt.spawn(async move {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_directory(dir)
                .pick_file()
                .await
            else {
                return;
            };
            bridge.send(UiMsg::FilePicked(file.path().to_path_buf()));
        });
    }

    pub(super) fn on_file_opened(
        &mut self,
        id: EditorId,
        path: PathBuf,
        content: Result<Box<editor::Loaded>, String>,
    ) {
        let restoring = self.restoring.remove(&Saved::File(path.clone()));
        self.finish_restore();
        // A window closed while its file was read waits for nothing.
        let Some(vm) = self.editors.map.get_mut(&id).filter(|vm| vm.loading) else {
            return;
        };
        match content {
            Ok(loaded) => vm.finish_loading(*loaded),
            Err(e) => {
                // Renamed or moved before it was read: it is somewhere else now.
                if let Some(now) = vm.path.clone().filter(|now| *now != path) {
                    self.read_file_for(id, now);
                    return;
                }
                self.close_editor(id);
                if restoring {
                    tracing::warn!(path = %path.display(), error = %e, "skipping restored file that could not be opened");
                    self.report(ErrorReport::new(
                        crate::i18n::t().app.err_restore_window,
                        format!("{}: {e}", path.display()),
                    ));
                } else {
                    self.report(ErrorReport::new(crate::i18n::t().app.err_open_file, e));
                }
            }
        }
    }

    pub(super) fn on_image_reloaded(
        &mut self,
        id: EditorId,
        result: Result<egui::ColorImage, String>,
    ) {
        let Some(vm) = self.editors.map.get_mut(&id) else {
            return;
        };
        match result {
            Ok(pixels) => vm.set_image(pixels),
            Err(e) => {
                if let Some(img) = vm.image.as_mut() {
                    img.reloading = false;
                }
                self.warn(e);
            }
        }
    }

    /// Writes the editor's text, asking for a path first when it has none or `as_new`.
    pub fn save_editor(&mut self, id: EditorId, as_new: bool, close_after: bool) {
        let dir = self.target_dir();
        let Some(vm) = self
            .editors
            .map
            .get_mut(&id)
            // A loading editor holds no text yet: saving it would empty the file.
            .filter(|vm| !vm.busy && !vm.loading && !vm.is_image())
        else {
            return;
        };
        vm.busy = true;
        vm.close_after_save = close_after;
        let (text, revision, name) = (vm.text.clone(), vm.revision, vm.title());
        let known = vm.path.clone().filter(|_| !as_new);
        let start = vm
            .path
            .as_deref()
            .and_then(|p| p.parent())
            .map_or(dir, |p| p.to_path_buf());
        let bridge = self.bridge.clone();
        let format = self.config.format_markdown_on_save;
        let memory_dir = self.memory_dir.clone();
        self.rt.spawn(async move {
            let path = match known {
                Some(p) => p,
                None => {
                    let picked = rfd::AsyncFileDialog::new()
                        .set_directory(start)
                        .set_file_name(name)
                        .save_file()
                        .await;
                    match picked {
                        Some(f) => f.path().to_path_buf(),
                        None => {
                            let outcome = SaveOutcome::Cancelled;
                            bridge.send(UiMsg::Saved {
                                id,
                                revision,
                                outcome,
                            });
                            return;
                        }
                    }
                }
            };
            let target = path.clone();
            let written = tokio::task::spawn_blocking(move || {
                // Memory files have a line format of their own.
                let memory = target.parent().map(file_tree::normalize_path)
                    == Some(file_tree::normalize_path(&memory_dir));
                let (formatted, format_error) = if format && !memory {
                    match editor::format_for_save(&target, &text) {
                        Ok(formatted) => (formatted, None),
                        Err(e) => (None, Some(e)),
                    }
                } else {
                    (None, None)
                };
                editor::write_atomic(&target, formatted.as_deref().unwrap_or(&text))?;
                Ok::<_, std::io::Error>((formatted, format_error))
            })
            .await;
            let outcome = match written {
                Ok(Ok((formatted, format_error))) => SaveOutcome::Saved {
                    path,
                    formatted,
                    format_error,
                },
                Ok(Err(e)) => SaveOutcome::Failed(e.to_string()),
                Err(e) => SaveOutcome::Failed(e.to_string()),
            };
            bridge.send(UiMsg::Saved {
                id,
                revision,
                outcome,
            });
        });
    }

    pub(super) fn on_saved(&mut self, id: EditorId, revision: u64, outcome: SaveOutcome) {
        let Some(vm) = self.editors.map.get_mut(&id) else {
            return;
        };
        vm.busy = false;
        let close = std::mem::take(&mut vm.close_after_save);
        match outcome {
            SaveOutcome::Saved {
                path,
                formatted,
                format_error,
            } => {
                // Text typed since then stays; its next save formats it.
                if vm.revision == revision {
                    if let Some(text) = formatted {
                        vm.apply_formatted(&self.bridge.ctx, &text);
                    }
                    vm.dirty = false;
                }
                vm.disk_mtime = editor::mtime(&path);
                vm.disk_changed = false;
                vm.path = Some(path.clone());
                if close && !vm.dirty {
                    self.close_editor(id);
                }
                if let Some(e) = format_error {
                    self.report(ErrorReport::new(crate::i18n::t().app.err_format_file, e));
                }
                self.refresh_memory(&path);
                // A save may be the first change in a nested repo, or a new repo's first file.
                if let Some(dir) = path.parent().map(Path::to_path_buf) {
                    match self.repo_cache.get(&dir) {
                        Some(RepoEntry::Resolved(Some(repo))) => self.refresh_git(repo.clone()),
                        // No repo of its own (or not looked up yet): the status bar's folder,
                        // which may be a parent repo around the workspace.
                        _ => {
                            if let Some(active) = self.settled_active_dir() {
                                self.refresh_git(active);
                            }
                        }
                    }
                    self.resolve_repo(dir, None, None);
                }
                let root = workspace_root_containing(&self.home.workspaces, &self.sessions, &path)
                    .or_else(|| path.parent().map(Path::to_path_buf));
                if let Some(root) = root {
                    self.note_workspace_edit(root, OffsetDateTime::now_utc());
                }
            }
            SaveOutcome::Cancelled => {}
            SaveOutcome::Failed(e) => {
                self.report(ErrorReport::new(crate::i18n::t().app.err_save_file, e))
            }
        }
    }

    /// Closes at once when clean; a dirty editor asks first.
    pub fn request_close_editor(&mut self, id: EditorId) {
        match self.editors.map.get(&id) {
            Some(vm) if vm.dirty => {
                self.editors.pending_close = Some(id);
                self.focus(WindowKind::Editor(id));
            }
            Some(_) => self.close_editor(id),
            None => {}
        }
    }

    pub(super) fn close_editor(&mut self, id: EditorId) {
        self.editors.map.remove(&id);
        if self.editors.pending_close == Some(id) {
            self.editors.pending_close = None;
        }
        self.drop_window(WindowKind::Editor(id));
    }

    /// Draws the "Save changes?" modal while an editor waits to close.
    pub(super) fn editor_modal(&mut self, ctx: &egui::Context) {
        let Some(id) = self.editors.pending_close else {
            return;
        };
        match self.editors.map.get(&id).map(|vm| vm.title()) {
            Some(name) => {
                if let Some(choice) = editor::close_modal(ctx, &name) {
                    self.resolve_close(id, choice);
                }
            }
            None => self.editors.pending_close = None,
        }
    }

    pub(super) fn resolve_close(&mut self, id: EditorId, choice: CloseChoice) {
        self.editors.pending_close = None;
        match choice {
            CloseChoice::Save => self.save_editor(id, false, true),
            CloseChoice::DontSave => self.close_editor(id),
            CloseChoice::Cancel => {}
        }
    }

    /// Compares open files with disk every `DISK_POLL`, or at once when `force`. The stats and
    /// reads run off the UI thread and come back as `UiMsg::EditorsChecked`.
    pub(super) fn check_editors(&mut self, ctx: &egui::Context, force: bool) {
        if self.editors.map.is_empty() {
            return;
        }
        ctx.request_repaint_after(editor::DISK_POLL);
        let due = self
            .editors
            .checked
            .is_none_or(|t| t.elapsed() >= editor::DISK_POLL);
        if !(due || force) || self.editors.checking {
            return;
        }
        self.editors.checked = Some(Instant::now());
        let mut jobs = Vec::new();
        for (&id, vm) in &mut self.editors.map {
            let Some(path) = vm.path.clone().filter(|_| !vm.busy && !vm.loading) else {
                continue;
            };
            let image = match vm.image.as_mut() {
                Some(img) if img.reloading => continue,
                Some(img) => {
                    img.reloading = true;
                    true
                }
                None => false,
            };
            jobs.push(editor::DiskJob {
                id,
                path,
                known: vm.disk_mtime,
                image,
                dirty: vm.dirty,
            });
        }
        if jobs.is_empty() {
            return;
        }
        self.editors.checking = true;
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            let changed: Vec<_> = jobs.into_iter().filter_map(editor::check_disk).collect();
            if changed.is_empty() {
                bridge.send_silent(UiMsg::EditorsChecked(changed));
            } else {
                bridge.send(UiMsg::EditorsChecked(changed));
            }
        });
    }

    /// Applies what a disk poll found: clean text reloads, dirty text is flagged, images are
    /// re-decoded already. Skips files the editor has caught up with or is saving meanwhile.
    pub(super) fn on_editors_checked(
        &mut self,
        changed: Vec<(EditorId, SystemTime, editor::DiskChange)>,
    ) {
        self.editors.checking = false;
        for img in self
            .editors
            .map
            .values_mut()
            .filter_map(|vm| vm.image.as_mut())
        {
            img.reloading = false;
        }
        for (id, mtime, change) in changed {
            let Some(vm) = self.editors.map.get_mut(&id) else {
                continue;
            };
            if vm.busy || vm.disk_mtime == Some(mtime) {
                continue;
            }
            match change {
                editor::DiskChange::Text { text: Ok(text) } if !vm.dirty => {
                    vm.apply_disk_text(text, Some(mtime));
                }
                editor::DiskChange::Text { text: Ok(_) }
                | editor::DiskChange::ChangedWhileDirty => {
                    vm.disk_changed = true;
                    vm.disk_mtime = Some(mtime);
                }
                editor::DiskChange::Text { text: Err(e) } => self.warn(e),
                editor::DiskChange::Image { pixels } => {
                    vm.disk_mtime = Some(mtime);
                    self.on_image_reloaded(id, pixels);
                }
            }
        }
    }
}
