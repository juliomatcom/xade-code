//! Automatic complementary `xade check` runs for clean finished turns.

use super::*;

use crate::chat::turn_files::TurnChanges;
use xade_core::TurnCheckRun;
use xade_proof::{PrintError, TreePrint};

/// Starts an automatic check for `session`'s `anchor` turn when every guard allows it.
#[allow(clippy::too_many_arguments)]
pub(super) fn maybe_start(
    workspaces: &[Workspace],
    tree_print_timeouts: &std::sync::Mutex<HashSet<PathBuf>>,
    throwaways: &HashSet<String>,
    bridge: &Bridge,
    session: SessionId,
    anchor: uuid::Uuid,
    turn_clean: Option<bool>,
    turn_check_state: Option<xade_proof::CheckState>,
    vm: &mut SessionVm,
    changes: &TurnChanges,
) {
    if !vm.session.checks_enabled || turn_clean != Some(true) || vm.status == SessionStatus::Closed
    {
        return;
    }
    if vm
        .session
        .provider_session_id
        .as_deref()
        .is_some_and(|id| throwaways.contains(id))
    {
        return;
    }
    let Some(anchor_index) = vm.messages.iter().position(|m| m.id == anchor) else {
        return;
    };
    let turn_start = vm.messages[..=anchor_index]
        .iter()
        .rposition(crate::chat::conversation::starts_card_turn)
        .unwrap_or(anchor_index);
    let turn = &vm.messages[turn_start..=anchor_index];
    if turn
        .iter()
        .rev()
        .find(|m| m.role == Role::Assistant)
        .is_none_or(crate::chat::conversation::is_diff_review)
    {
        return;
    }
    if turn
        .iter()
        .any(|m| m.role == Role::Assistant && crate::chat::conversation::is_diff_review(m))
    {
        return;
    }
    let block = turn
        .iter()
        .rev()
        .filter(|m| m.role == Role::Assistant)
        .find_map(|m| xade_core::checks::last_block(&m.content_text));
    if matches!(
        block,
        Some(xade_core::checks::ChecksBlock::View) | Some(xade_core::checks::ChecksBlock::Off)
    ) {
        return;
    }
    let mut candidates: Vec<PathBuf> = if changes.untracked && changes.files.is_empty() {
        edit_tool_paths(turn, &vm.cwd)
    } else {
        changes.files.iter().map(|f| f.path.clone()).collect()
    };
    let mut seen = HashSet::new();
    candidates.retain(|path| seen.insert(path.clone()));
    if candidates.is_empty() {
        return;
    }
    let root = super::check_root(workspaces, vm);
    let take_prints = vm.cwd == root
        && !tree_print_timeouts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&root);
    let cwd = vm.cwd.clone();
    let provider = vm.session.provider_id;
    let state = turn_check_state.unwrap_or_default();
    let turn = turn.to_vec();
    let thread_bridge = bridge.clone();
    let spawned = std::thread::Builder::new()
        .name("xade-auto-check".into())
        .spawn(move || {
            let (run, timed_out) = run_auto_check(
                session,
                anchor,
                &cwd,
                &candidates,
                &turn,
                provider,
                state,
                take_prints,
            );
            thread_bridge.send(UiMsg::AutoCheckDone {
                session,
                anchor,
                run,
                timed_out,
            });
        });
    if spawned.is_err() {
        bridge.send(UiMsg::AutoCheckDone {
            session,
            anchor,
            run: None,
            timed_out: false,
        });
    }
}

fn edit_tool_paths(turn: &[Message], cwd: &Path) -> Vec<PathBuf> {
    let results: HashMap<&str, &Message> = turn
        .iter()
        .filter(|m| m.role == Role::ToolResult)
        .filter_map(|m| Some((m.tool_use_id.as_deref()?, m)))
        .collect();
    let mut out = Vec::new();
    for call in turn.iter().filter(|m| m.role == Role::ToolCall) {
        let Some(tool) = call.tool_name.as_deref() else {
            continue;
        };
        if !xade_proof::is_edit_tool(tool) {
            continue;
        }
        let Some(id) = call.tool_use_id.as_deref() else {
            continue;
        };
        if results.get(id).is_none_or(|result| result.is_error) {
            continue;
        }
        let payload = call.tool_payload_json.as_deref().unwrap_or_default();
        out.extend(xade_proof::edit_paths(tool, payload, cwd));
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn run_auto_check(
    session: SessionId,
    anchor: uuid::Uuid,
    cwd: &Path,
    candidates: &[PathBuf],
    turn: &[Message],
    provider: ProviderId,
    mut state: xade_proof::CheckState,
    take_prints: bool,
) -> (Option<TurnCheckRun>, bool) {
    let Ok(canonical_cwd) = std::fs::canonicalize(cwd) else {
        return (None, false);
    };
    if !canonical_cwd.is_dir() {
        return (None, false);
    }
    let mut paths: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut seen = HashSet::new();
    for raw in candidates {
        let candidate = if raw.is_absolute() {
            raw.clone()
        } else {
            cwd.join(raw)
        };
        let Ok(canon) = std::fs::canonicalize(&candidate) else {
            continue;
        };
        if canon == canonical_cwd || !canon.starts_with(&canonical_cwd) {
            continue;
        }
        if !seen.insert(canon.clone()) {
            continue;
        }
        if !xade_tools::is_supported_file(&canon) {
            continue;
        }
        let Ok(rel) = canon.strip_prefix(&canonical_cwd) else {
            continue;
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let rel = rel.to_path_buf();
        paths.push((canon, rel));
    }
    if paths.is_empty() {
        return (None, false);
    }
    let checked = xade_proof::checked_xade_paths(turn, provider, cwd, &mut state);
    let mut checked_canon: HashMap<PathBuf, OffsetDateTime> = HashMap::new();
    for (path, at) in checked {
        let candidate = if path.is_absolute() {
            path
        } else {
            canonical_cwd.join(path)
        };
        let Ok(canon) = std::fs::canonicalize(&candidate) else {
            continue;
        };
        checked_canon
            .entry(canon)
            .and_modify(|old| {
                if at > *old {
                    *old = at;
                }
            })
            .or_insert(at);
    }
    let uncovered: Vec<(PathBuf, PathBuf)> = paths
        .into_iter()
        .filter(|(canon, _)| {
            let Some(checked_at) = checked_canon.get(canon) else {
                return true;
            };
            let Some(modified) = std::fs::metadata(canon)
                .ok()
                .and_then(|meta| meta.modified().ok())
            else {
                return true;
            };
            OffsetDateTime::from(modified) > *checked_at
        })
        .collect();
    if uncovered.is_empty() || uncovered.len() > xade_tools::MAX_PATHS {
        return (None, false);
    }
    let displays: Vec<String> = uncovered
        .iter()
        .map(|(_, rel)| rel.to_string_lossy().into_owned())
        .collect();
    let command = xade_core::check_command(&displays);
    let mut args: Vec<std::ffi::OsString> = Vec::with_capacity(uncovered.len() + 1);
    args.push(std::ffi::OsString::from("--"));
    args.extend(
        uncovered
            .iter()
            .map(|(_, rel)| rel.as_os_str().to_os_string()),
    );
    let runtime = local_check::build_runtime();
    let before = if take_prints {
        local_check::tree_print_with(&runtime, cwd)
    } else {
        Err(PrintError::Unsupported)
    };
    let before_timed_out = matches!(&before, Err(PrintError::TimedOut));
    let started_at = OffsetDateTime::now_utc();
    let result = xade_tools::cli::check(cwd, &args);
    let ended_at = OffsetDateTime::now_utc();
    let mut output = result.stdout;
    if !result.stderr.is_empty() {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str(&result.stderr);
    }
    let (output, output_cut) = local_check::capped_output(output);
    let branch = local_check::branch_with(&runtime, cwd, cwd);
    let after = if take_prints && !before_timed_out {
        local_check::tree_print_with(&runtime, cwd)
    } else {
        Err(PrintError::Unsupported)
    };
    let after_timed_out = matches!(&after, Err(PrintError::TimedOut));
    let tree_print = match (before, after) {
        (Ok(before), Ok(after)) if before.files == after.files => Some(after.to_text()),
        _ => None,
    };
    (
        Some(TurnCheckRun {
            id: uuid::Uuid::new_v4().to_string(),
            session_id: session,
            anchor_id: anchor,
            command,
            exit_code: Some(result.code),
            output,
            started_at,
            ended_at,
            tree_print,
            output_cut,
            branch,
        }),
        before_timed_out || after_timed_out,
    )
}

impl App {
    /// Reads a session's stored automatic turn checks off the UI thread.
    pub(crate) fn load_turn_checks(&self, id: SessionId) {
        let (reader, bridge) = (self.reader.clone(), self.bridge.clone());
        self.rt.spawn(async move {
            match reader.turn_checks(id).await {
                Ok(runs) => bridge.send(UiMsg::TurnChecks { session: id, runs }),
                Err(error) => tracing::warn!(error = %error, "could not read turn checks"),
            }
        });
    }

    pub(super) fn on_turn_checks(&mut self, session: SessionId, runs: Vec<TurnCheckRun>) {
        let multi = {
            let Some(vm) = self.sessions.get_mut(&session) else {
                return;
            };
            vm.has_tree_print |= runs.iter().any(|run| run.tree_print.is_some());
            vm.turn_checks = runs.into_iter().map(|run| (run.anchor_id, run)).collect();
            vm.session.multi_session_id
        };
        if let Some(mid) = multi {
            if let Some(mvm) = self.multi_sessions.get_mut(&mid) {
                mvm.feed.invalidate();
            }
        }
    }

    pub(super) fn on_auto_check_done(
        &mut self,
        session: SessionId,
        anchor: uuid::Uuid,
        run: Option<TurnCheckRun>,
        timed_out: bool,
    ) {
        let root = self
            .sessions
            .get(&session)
            .map(|vm| super::check_root(&self.home.workspaces, vm));
        if timed_out {
            if let Some(root) = &root {
                self.note_tree_print_timeout(root.clone());
            }
        }
        let Some(run) = run else {
            return;
        };
        let Some(vm) = self.sessions.get(&session) else {
            return;
        };
        if vm.status == SessionStatus::Closed || !vm.messages.iter().any(|m| m.id == anchor) {
            return;
        }
        let root = root.unwrap_or_else(|| super::check_root(&self.home.workspaces, vm));
        let multi = vm.session.multi_session_id;
        if let Err(error) = self.writer.send(WriteOp::SaveTurnCheck(run.clone())) {
            tracing::error!(error = %error, "could not save turn check");
        }
        let print = run.tree_print.as_deref().and_then(TreePrint::parse);
        let ended_at = run.ended_at;
        if let Some(vm) = self.sessions.get_mut(&session) {
            if vm.status == SessionStatus::Closed || !vm.messages.iter().any(|m| m.id == anchor) {
                return;
            }
            vm.has_tree_print |= run.tree_print.is_some();
            vm.turn_checks.insert(anchor, run);
        }
        if let Some(mid) = multi {
            if let Some(mvm) = self.multi_sessions.get_mut(&mid) {
                mvm.feed.invalidate();
            }
        }
        if let Some(print) = print {
            self.merge_workspace_edit(
                root,
                LastEdit {
                    tree: Some((print, ended_at)),
                    ..Default::default()
                },
            );
        }
    }
}
