//! Pure lexical folder resolution for checks, Claude's carried shell folder, and foreign-folder
//! detection. Disk reads are limited to `.git` pointers inside the session folder.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use time::OffsetDateTime;
use xade_core::{Message, ProviderId, Role};

use crate::detect::segment_check;
use crate::resolve::is_neutral_step;
use crate::shell::{
    call_command, is_command_segment, is_shell_tool, matching_tokens, split_segments,
};

/// Where a check command ran, or that its folder could not be resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckDir {
    Known(PathBuf),
    Unknown,
}

impl CheckDir {
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Known(path) => Some(path),
            Self::Unknown => None,
        }
    }
}

/// Lexically resolves `.` and `..`; never touches the disk.
pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out: Vec<Component<'_>> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match out.last() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir) | Some(Component::Prefix(_)) => {}
                _ => out.push(comp),
            },
            other => out.push(other),
        }
    }
    out.iter().collect()
}

/// `path` without the `/private` that macOS puts before `/tmp`, `/var` and `/etc`, so both
/// spellings of a folder compare equal without touching the disk. Other paths are unchanged.
fn without_private(path: &Path) -> Cow<'_, Path> {
    if cfg!(target_os = "macos") {
        if let Ok(rest) = path.strip_prefix("/private") {
            if ["tmp", "var", "etc"]
                .iter()
                .any(|dir| rest.starts_with(dir))
            {
                return Cow::Owned(Path::new("/").join(rest));
            }
        }
    }
    Cow::Borrowed(path)
}

/// Resolves a shell `cd` target from `base`, expanding leading `~` only when `home_dir` is known.
/// Variables, `-`, backticks and unreadable `~` never fall back to the base folder.
pub fn resolve_dir(base: &CheckDir, target: &str, home_dir: Option<&Path>) -> CheckDir {
    let target = target.trim();
    if target.is_empty() || target == "-" || target.contains('$') || target.contains('`') {
        return CheckDir::Unknown;
    }
    let expanded;
    let path = if target == "~" || target.starts_with("~/") {
        let Some(home) = home_dir else {
            return CheckDir::Unknown;
        };
        expanded = if target == "~" {
            normalize_lexical(home)
        } else {
            normalize_lexical(&home.join(&target[2..]))
        };
        expanded.as_path()
    } else if target.starts_with('~') {
        return CheckDir::Unknown;
    } else {
        Path::new(target)
    };
    if path.is_absolute() {
        CheckDir::Known(normalize_lexical(path))
    } else {
        match base {
            CheckDir::Known(base) => CheckDir::Known(normalize_lexical(&base.join(path))),
            CheckDir::Unknown => CheckDir::Unknown,
        }
    }
}

/// The payload directory field of a shell tool call, if present and non-empty.
pub fn payload_dir(payload_json: &str) -> Option<String> {
    let payload: serde_json::Value = serde_json::from_str(payload_json).ok()?;
    ["cwd", "workdir", "Cwd", "working_directory"]
        .into_iter()
        .find_map(|key| {
            payload
                .get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
}

/// Parenthesis nesting of one raw shell segment, used to keep subshell `cd` local.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SegmentDepth {
    pub start: i32,
    pub exec: i32,
    pub end: i32,
}

/// One parsed command segment with its parenthesis depths.
#[derive(Clone, Debug)]
pub(crate) struct Segment {
    pub tokens: Vec<String>,
    pub depth: SegmentDepth,
}

/// Scans `raw` updating `depth` and returning the nesting at the command position and at the end.
pub(crate) fn scan_segment_depth(raw: &str, depth: &mut i32) -> SegmentDepth {
    let start = *depth;
    let mut exec = None;
    let mut subst = 0i32;
    let mut quote: Option<char> = None;
    let mut chars = raw.chars().peekable();
    let mut prev = '\0';
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if q == '"' && c == '\\' {
                let _ = chars.next();
            } else if c == q {
                quote = None;
            }
            prev = c;
            continue;
        }
        match c {
            '\'' | '"' => {
                if exec.is_none() {
                    exec = Some(*depth);
                }
                quote = Some(c);
            }
            '\\' => {
                if exec.is_none() {
                    exec = Some(*depth);
                }
                let _ = chars.next();
            }
            '(' => {
                if prev == '$' {
                    subst += 1;
                } else {
                    *depth += 1;
                }
            }
            ')' => {
                if subst > 0 {
                    subst -= 1;
                } else {
                    *depth = (*depth - 1).max(0);
                }
            }
            c if c.is_whitespace() => {}
            _ => {
                if exec.is_none() {
                    exec = Some(*depth);
                }
            }
        }
        prev = c;
    }
    SegmentDepth {
        start,
        exec: exec.unwrap_or(start),
        end: *depth,
    }
}

/// Parsed command segments filtered exactly like observed shell segments, so reported commands
/// match observed ones even when they share prose/status steps such as `git fetch`.
pub(crate) fn parsed_segments_filtered(command: &str) -> Vec<Segment> {
    let mut depth = 0i32;
    let mut out = Vec::new();
    for raw in split_segments(command) {
        let seg_depth = scan_segment_depth(raw, &mut depth);
        let tokens = matching_tokens(raw);
        if tokens.is_empty() || !is_command_segment(raw) {
            continue;
        }
        out.push(Segment {
            tokens,
            depth: seg_depth,
        });
    }
    out
}

pub(crate) fn parsed_segments_detailed(command: &str) -> Vec<Segment> {
    let mut depth = 0i32;
    let mut out = Vec::new();
    for raw in split_segments(command) {
        let seg_depth = scan_segment_depth(raw, &mut depth);
        let tokens = matching_tokens(raw);
        if !tokens.is_empty() {
            out.push(Segment {
                tokens,
                depth: seg_depth,
            });
        }
    }
    out
}

fn segments_from_parts(tokens: &[Vec<String>], depths: &[SegmentDepth]) -> Vec<Segment> {
    tokens
        .iter()
        .enumerate()
        .map(|(i, tokens)| Segment {
            tokens: tokens.clone(),
            depth: depths.get(i).copied().unwrap_or_default(),
        })
        .collect()
}

fn cd_target(segment: &[String]) -> Option<String> {
    if segment.first().map(String::as_str) != Some("cd") {
        return None;
    }
    let mut i = 1;
    while i < segment.len() {
        match segment[i].as_str() {
            "--" => {
                i += 1;
                break;
            }
            "-" => return Some("-".to_string()),
            "-L" | "-P" | "-e" => i += 1,
            _ => break,
        }
    }
    Some(segment.get(i).cloned().unwrap_or_else(|| "~".to_string()))
}

enum DirStep {
    Cd(String),
    Unknown(String),
}

fn dir_step(segment: &[String]) -> Option<DirStep> {
    match segment.first().map(String::as_str) {
        Some("cd") => Some(DirStep::Cd(
            cd_target(segment).unwrap_or_else(|| "~".into()),
        )),
        Some("pushd" | "popd") => Some(DirStep::Unknown(segment.join(" "))),
        _ => None,
    }
}

fn step_display(step: &DirStep) -> String {
    match step {
        DirStep::Cd(target) => target.clone(),
        DirStep::Unknown(key) => key.clone(),
    }
}

fn step_key(step: &DirStep) -> String {
    step_display(step)
}

/// The folder at the first recognized check step, or at the last non-neutral step when none is
/// recognized; all-neutral commands resolve after their last step.
fn check_step_index(segments: &[Segment]) -> usize {
    segments
        .iter()
        .position(|segment| segment_check(&segment.tokens).is_some())
        .or_else(|| {
            segments
                .iter()
                .rposition(|segment| !is_neutral_step(&segment.tokens))
        })
        .unwrap_or(segments.len())
}

fn prepare_layers(layers: &mut Vec<CheckDir>, start: &CheckDir, depth: SegmentDepth) {
    let start_depth = depth.start.max(0) as usize;
    let exec_depth = depth.exec.max(0) as usize;
    if layers.len() > start_depth + 1 {
        layers.truncate(start_depth + 1);
    }
    while layers.len() <= exec_depth {
        let inherit = layers.last().cloned().unwrap_or_else(|| start.clone());
        layers.push(inherit);
    }
}

fn finish_layers(layers: &mut Vec<CheckDir>, start: &CheckDir, end: i32) {
    let end = end.max(0) as usize;
    if layers.len() > end + 1 {
        layers.truncate(end + 1);
    }
    while layers.len() <= end {
        let inherit = layers.last().cloned().unwrap_or_else(|| start.clone());
        layers.push(inherit);
    }
}

fn simulate(
    scope: &Scope,
    start: &CheckDir,
    segments: &[Segment],
    upto: usize,
) -> (Vec<CheckDir>, Option<String>) {
    let mut layers = vec![start.clone()];
    let mut last_bad = None;
    for segment in &segments[..upto.min(segments.len())] {
        prepare_layers(&mut layers, start, segment.depth);
        if let Some(step) = dir_step(&segment.tokens) {
            let exec = segment.depth.exec.max(0) as usize;
            let next = match &step {
                DirStep::Cd(target) => scope.resolve(&layers[exec], target),
                DirStep::Unknown(_) => CheckDir::Unknown,
            };
            if matches!(next, CheckDir::Unknown) {
                last_bad = Some(step_display(&step));
            }
            layers[exec] = next;
        }
        finish_layers(&mut layers, start, segment.depth.end);
    }
    (layers, last_bad)
}

fn dir_at_step(scope: &Scope, start: &CheckDir, segments: &[Segment], index: usize) -> CheckDir {
    let (mut layers, _) = simulate(scope, start, segments, index);
    if index < segments.len() {
        prepare_layers(&mut layers, start, segments[index].depth);
        let exec = segments[index].depth.exec.max(0) as usize;
        return layers.get(exec).cloned().unwrap_or_else(|| start.clone());
    }
    layers.first().cloned().unwrap_or_else(|| start.clone())
}

fn dir_after_all(scope: &Scope, start: &CheckDir, segments: &[Segment]) -> CheckDir {
    let (layers, _) = simulate(scope, start, segments, segments.len());
    layers.first().cloned().unwrap_or_else(|| start.clone())
}

fn command_dir_from(scope: &Scope, command: &str, start: &CheckDir) -> CheckDir {
    let segments = parsed_segments_detailed(command);
    let index = check_step_index(&segments);
    dir_at_step(scope, start, &segments, index)
}

pub(crate) fn dir_for_observed_segments(
    scope: &Scope,
    start: &CheckDir,
    tokens: &[Vec<String>],
    depths: &[SegmentDepth],
) -> CheckDir {
    let segments = segments_from_parts(tokens, depths);
    let index = check_step_index(&segments);
    dir_at_step(scope, start, &segments, index)
}

pub(crate) fn dir_for_window(
    scope: &Scope,
    start: &CheckDir,
    tokens: &[Vec<String>],
    depths: &[SegmentDepth],
    window_start: usize,
) -> CheckDir {
    let segments = segments_from_parts(tokens, depths);
    dir_at_step(scope, start, &segments, window_start)
}

/// The raw dir-changing step text before segment `index`, for matching unknown folders.
pub(crate) fn raw_dir_key_to(
    tokens: &[Vec<String>],
    depths: &[SegmentDepth],
    index: usize,
) -> Vec<String> {
    let segments = segments_from_parts(tokens, depths);
    let mut key = Vec::new();
    for segment in &segments[..index.min(segments.len())] {
        if let Some(step) = dir_step(&segment.tokens) {
            key.push(step_key(&step));
        }
    }
    key
}

pub(crate) fn raw_dir_key_before(tokens: &[Vec<String>], depths: &[SegmentDepth]) -> Vec<String> {
    let segments = segments_from_parts(tokens, depths);
    let index = check_step_index(&segments);
    raw_dir_key_to(tokens, depths, index)
}

pub(crate) fn has_dir_step_to(
    tokens: &[Vec<String>],
    depths: &[SegmentDepth],
    index: usize,
) -> bool {
    let segments = segments_from_parts(tokens, depths);
    segments[..index.min(segments.len())]
        .iter()
        .any(|segment| dir_step(&segment.tokens).is_some())
}

pub(crate) fn has_dir_step_before(tokens: &[Vec<String>], depths: &[SegmentDepth]) -> bool {
    let segments = segments_from_parts(tokens, depths);
    let index = check_step_index(&segments);
    has_dir_step_to(tokens, depths, index)
}

pub(crate) fn command_dir_in_scope(scope: &Scope, command: &str) -> CheckDir {
    command_dir_from(scope, command, &scope.session_dir())
}

/// Lexically checked folders, canonical session root, and the home directory for `~`.
#[derive(Clone, Debug)]
pub(crate) struct Scope {
    session_cwd: PathBuf,
    canonical_cwd: Option<PathBuf>,
    home_dir: Option<PathBuf>,
}

impl Scope {
    pub(crate) fn new(session_cwd: &Path, home_dir: Option<&Path>) -> Self {
        let session_cwd = normalize_lexical(session_cwd);
        let canonical_cwd = std::fs::canonicalize(&session_cwd)
            .ok()
            .map(|path| normalize_lexical(&path))
            .filter(|path| *path != session_cwd);
        Self {
            session_cwd,
            canonical_cwd,
            home_dir: home_dir.map(normalize_lexical),
        }
    }

    pub(crate) fn session_dir(&self) -> CheckDir {
        CheckDir::Known(self.session_cwd.clone())
    }

    pub(crate) fn session_path(&self) -> &Path {
        &self.session_cwd
    }

    pub(crate) fn map_to_session(&self, path: PathBuf) -> PathBuf {
        let path = normalize_lexical(&path);
        if path.starts_with(&self.session_cwd) {
            return path;
        }
        let plain = without_private(&path);
        for root in std::iter::once(&self.session_cwd).chain(&self.canonical_cwd) {
            if let Ok(rest) = plain.strip_prefix(without_private(root)) {
                return normalize_lexical(&self.session_cwd.join(rest));
            }
        }
        path
    }

    pub(crate) fn resolve(&self, base: &CheckDir, target: &str) -> CheckDir {
        match resolve_dir(base, target, self.home_dir.as_deref()) {
            CheckDir::Known(path) => CheckDir::Known(self.map_to_session(path)),
            CheckDir::Unknown => CheckDir::Unknown,
        }
    }

    fn inside_root<'a>(&'a self, path: &Path) -> Option<&'a Path> {
        if path.starts_with(&self.session_cwd) {
            Some(&self.session_cwd)
        } else {
            self.canonical_cwd
                .as_deref()
                .filter(|canon| path.starts_with(canon))
        }
    }

    fn is_ancestor_of_session(&self, path: &Path) -> bool {
        let path = without_private(path);
        std::iter::once(&self.session_cwd)
            .chain(&self.canonical_cwd)
            .map(|root| without_private(root))
            .any(|root| path != root && root.starts_with(&path))
    }

    fn is_session_root(&self, path: &Path) -> bool {
        path == self.session_cwd
            || self
                .canonical_cwd
                .as_deref()
                .is_some_and(|canon| path == canon)
    }

    /// Whether a folder runs in a linked worktree nested under the session folder, returning it.
    pub(crate) fn nested_worktree_root(&self, path: &Path) -> Option<PathBuf> {
        self.inside_root(path).and_then(|root| {
            let mut dir = Some(path);
            while let Some(current) = dir {
                if current == root || !current.starts_with(root) {
                    break;
                }
                if is_linked_worktree_git(current) {
                    return Some(current.to_path_buf());
                }
                dir = current.parent();
            }
            None
        })
    }

    /// Whether a full edit path lies in a nested linked worktree under the session folder.
    pub(crate) fn nested_worktree_of(&self, path: &Path) -> Option<PathBuf> {
        self.nested_worktree_root(&normalize_lexical(path))
    }

    fn session_is_worktree(&self) -> bool {
        linked_worktree_at_or_above(&self.session_cwd)
            || self
                .canonical_cwd
                .as_deref()
                .is_some_and(linked_worktree_at_or_above)
    }

    /// Whether `dir` is outside the session, a nested worktree, or (when the session itself
    /// is a worktree) an ancestor like the main checkout. Unknown always counts as foreign.
    pub(crate) fn is_foreign(&self, dir: &CheckDir) -> bool {
        let CheckDir::Known(path) = dir else {
            return true;
        };
        let path = self.map_to_session(path.clone());
        if let Some(root) = self.inside_root(&path) {
            if path == root {
                return false;
            }
            return self.nested_worktree_root(&path).is_some();
        }
        if self.is_ancestor_of_session(&path) {
            return self.session_is_worktree();
        }
        true
    }

    pub(crate) fn is_root_check(&self, dir: &CheckDir) -> bool {
        matches!(dir, CheckDir::Known(path) if self.is_session_root(&normalize_lexical(path)))
    }
}

/// A successful edit-tool call's file path and the call's time.
#[derive(Clone, Debug)]
pub(crate) struct EditEvent {
    pub path: PathBuf,
    pub created_at: OffsetDateTime,
}

fn is_linked_worktree_git(dir: &Path) -> bool {
    let git = dir.join(".git");
    if !std::fs::metadata(&git).is_ok_and(|meta| meta.is_file()) {
        return false;
    }
    let pointer = std::fs::read_to_string(&git).unwrap_or_default();
    pointer
        .lines()
        .filter_map(|line| line.strip_prefix("gitdir:"))
        .any(|target| target.replace('\\', "/").contains("/worktrees/"))
}

/// Whether `dir` or an ancestor up to its repo root is a linked worktree (a subfolder of one).
fn linked_worktree_at_or_above(dir: &Path) -> bool {
    let mut current = Some(dir);
    while let Some(dir) = current {
        if std::fs::metadata(dir.join(".git")).is_ok() {
            return is_linked_worktree_git(dir);
        }
        current = dir.parent();
    }
    false
}

/// Whether `dir` is foreign relative to `session_cwd`.
pub fn is_foreign_dir(dir: &CheckDir, session_cwd: &Path) -> bool {
    let scope = Scope::new(session_cwd, xade_core::proc::home_dir().as_deref());
    scope.is_foreign(dir)
}

/// The folder a check command runs in from `session_cwd`, honoring an explicit `cd` before its
/// check segment.
pub fn command_dir(command: &str, session_cwd: &Path) -> CheckDir {
    let scope = Scope::new(session_cwd, xade_core::proc::home_dir().as_deref());
    command_dir_from(&scope, command, &scope.session_dir())
}

/// The unresolved `cd` target when `command_dir` returned `Unknown`, for an honest error.
pub fn unresolved_cd_text(command: &str, session_cwd: &Path) -> Option<String> {
    let scope = Scope::new(session_cwd, xade_core::proc::home_dir().as_deref());
    let segments = parsed_segments_detailed(command);
    let index = check_step_index(&segments);
    let (mut layers, last_bad) = simulate(&scope, &scope.session_dir(), &segments, index);
    if index < segments.len() {
        prepare_layers(&mut layers, &scope.session_dir(), segments[index].depth);
    }
    let dir = if index < segments.len() {
        layers
            .get(segments[index].depth.exec.max(0) as usize)
            .cloned()
            .unwrap_or(CheckDir::Unknown)
    } else {
        layers.first().cloned().unwrap_or(CheckDir::Unknown)
    };
    matches!(dir, CheckDir::Unknown)
        .then_some(last_bad)
        .flatten()
}

/// Incremental session state: Claude's carried shell folder, its entered worktree, and the
/// foreign folders this session has used. Advances one turn at a time so evaluation stays linear.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckState {
    carried: Option<CheckDir>,
    worktree: Option<CheckDir>,
    used_foreign: Vec<PathBuf>,
}

#[derive(Clone, Copy)]
pub(crate) struct ToolResultInfo<'a> {
    pub output: &'a str,
    pub is_error: bool,
    pub structured_json: Option<&'a str>,
}

impl CheckState {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn carried_dir(&self, scope: &Scope) -> CheckDir {
        self.carried.clone().unwrap_or_else(|| scope.session_dir())
    }

    pub(crate) fn used_foreign(&self) -> &[PathBuf] {
        &self.used_foreign
    }

    pub(crate) fn note_used(&mut self, dir: &CheckDir, scope: &Scope) {
        let CheckDir::Known(path) = dir else {
            return;
        };
        if !scope.is_foreign(dir) {
            return;
        }
        let path = scope.map_to_session(path.clone());
        if self
            .used_foreign
            .iter()
            .any(|existing| path_inside(&path, existing))
        {
            return;
        }
        self.used_foreign.push(path);
    }

    pub(crate) fn apply_claude_call(
        &mut self,
        tool: &str,
        payload: Option<&str>,
        result: Option<ToolResultInfo<'_>>,
        scope: &Scope,
    ) {
        if tool.eq_ignore_ascii_case("EnterWorktree") {
            if let Some(result) = result.filter(|result| !result.is_error) {
                let dir = extract_worktree_path(result, scope);
                self.note_used(&dir, scope);
                self.worktree = Some(dir.clone());
                self.carried = Some(dir);
            }
            return;
        }
        if tool.eq_ignore_ascii_case("ExitWorktree") {
            if result.is_none_or(|result| !result.is_error) {
                self.carried = None;
                self.worktree = None;
            }
            return;
        }
        if !is_shell_tool(tool) {
            return;
        }
        let Some(result) = result.filter(|result| !result.is_error) else {
            return;
        };
        let Some(payload) = payload else {
            return;
        };
        let Some((command, background)) = call_command(tool, payload) else {
            return;
        };
        if background || xade_core::is_background_result(result.structured_json) {
            return;
        }
        if result.output.contains("Shell cwd was reset to") {
            self.carried = self.worktree.clone();
            return;
        }
        let segments = parsed_segments_detailed(&command);
        let start = self.carried_dir(scope);
        self.carried = Some(dir_after_all(scope, &start, &segments));
    }

    /// Rebuilds state from a whole transcript once (after a load or rewind).
    pub fn replay(messages: &[Message], provider: ProviderId, session_cwd: &Path) -> Self {
        let results: HashMap<&str, &Message> = messages
            .iter()
            .filter(|m| m.role == Role::ToolResult)
            .filter_map(|m| Some((m.tool_use_id.as_deref()?, m)))
            .collect();
        let mut state = Self::default();
        for call in messages.iter().filter(|m| m.role == Role::ToolCall) {
            let Some(tool) = call.tool_name.as_deref() else {
                continue;
            };
            let Some(result) = call
                .tool_use_id
                .as_deref()
                .and_then(|id| results.get(id).copied())
            else {
                continue;
            };
            let payload = call.tool_payload_json.as_deref().unwrap_or_default();
            state.observe_tool_result(
                call.provider_id.unwrap_or(provider),
                tool,
                payload,
                &result.content_text,
                result.is_error,
                result.tool_payload_json.as_deref(),
                session_cwd,
            );
        }
        state
    }

    /// Updates incremental state from one finished live tool call (used by the event loop).
    #[allow(clippy::too_many_arguments)]
    pub fn observe_tool_result(
        &mut self,
        provider: ProviderId,
        tool: &str,
        payload_json: &str,
        output: &str,
        is_error: bool,
        structured_json: Option<&str>,
        session_cwd: &Path,
    ) {
        let scope = Scope::new(session_cwd, xade_core::proc::home_dir().as_deref());
        let result = ToolResultInfo {
            output,
            is_error,
            structured_json,
        };
        if xade_core::is_check_tool(tool) {
            return;
        }
        if is_shell_tool(tool) {
            if let Some((command, _)) = call_command(tool, payload_json) {
                let start = if let Some(raw) = payload_dir(payload_json) {
                    let dir = scope.resolve(&scope.session_dir(), &raw);
                    self.note_used(&dir, &scope);
                    dir
                } else if provider == ProviderId::Claude {
                    self.carried_dir(&scope)
                } else {
                    scope.session_dir()
                };
                let dir = command_dir_from(&scope, &command, &start);
                self.note_used(&dir, &scope);
            }
        }
        if provider == ProviderId::Claude {
            self.apply_claude_call(tool, Some(payload_json), Some(result), &scope);
        }
    }
}

/// The folder a shell or check-tool call runs its check in, resolving payload folders and
/// Claude's carried folder before any explicit `cd` in the command.
pub fn tool_check_dir(
    provider: ProviderId,
    tool: &str,
    payload_json: &str,
    command: &str,
    session_cwd: &Path,
    state: &CheckState,
) -> CheckDir {
    let scope = Scope::new(session_cwd, xade_core::proc::home_dir().as_deref());
    // `xade_check` MCP calls always run in the session folder, never Claude's carried folder.
    if xade_core::is_check_tool(tool) {
        return scope.session_dir();
    }
    let start = if let Some(raw) = payload_dir(payload_json) {
        scope.resolve(&scope.session_dir(), &raw)
    } else if provider == ProviderId::Claude {
        state.carried_dir(&scope)
    } else {
        scope.session_dir()
    };
    command_dir_from(&scope, command, &start)
}

fn extract_json_path(value: &serde_json::Value, depth: usize) -> Option<String> {
    if depth > 4 {
        return None;
    }
    if let Some(map) = value.as_object() {
        for key in ["worktreePath", "path", "cwd"] {
            if let Some(path) = map
                .get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(path.to_string());
            }
        }
        for child in map.values() {
            if let Some(path) = extract_json_path(child, depth + 1) {
                return Some(path);
            }
        }
    } else if let Some(items) = value.as_array() {
        for child in items {
            if let Some(path) = extract_json_path(child, depth + 1) {
                return Some(path);
            }
        }
    }
    None
}

fn looks_like_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    text.starts_with('/')
        || text.starts_with("~/")
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'/' | b'\\'))
}

fn clean_path_token(text: &str) -> &str {
    text.trim_matches(|c: char| {
        matches!(
            c,
            '\'' | '"'
                | '`'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '<'
                | '>'
                | ','
                | ';'
                | ':'
                | '.'
                | '!'
        )
    })
}

fn extract_text_path(text: &str) -> Option<String> {
    for quote in ['\'', '"', '`'] {
        let mut rest = text;
        while let Some(start) = rest.find(quote) {
            let after = &rest[start + quote.len_utf8()..];
            let Some(end) = after.find(quote) else {
                break;
            };
            let candidate = clean_path_token(&after[..end]);
            if looks_like_path(candidate) {
                return Some(candidate.to_string());
            }
            rest = &after[end + quote.len_utf8()..];
        }
    }
    for token in text.split_whitespace() {
        let candidate = clean_path_token(token);
        if looks_like_path(candidate) {
            return Some(candidate.to_string());
        }
    }
    None
}

fn extract_worktree_path(result: ToolResultInfo<'_>, scope: &Scope) -> CheckDir {
    let from_json = result
        .structured_json
        .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
        .and_then(|value| extract_json_path(&value, 0));
    let raw = from_json.or_else(|| extract_text_path(result.output));
    match raw {
        Some(raw) => scope.resolve(&scope.session_dir(), &raw),
        None => CheckDir::Unknown,
    }
}

/// Whether `path` is inside `dir` (pure lexical check).
pub(crate) fn path_inside(path: &Path, dir: &Path) -> bool {
    normalize_lexical(path).starts_with(normalize_lexical(dir))
}

pub fn is_edit_tool(tool: &str) -> bool {
    matches!(
        tool.trim().to_ascii_lowercase().as_str(),
        "edit"
            | "multiedit"
            | "write"
            | "notebookedit"
            | "edit_file"
            | "write_file"
            | "apply_patch"
    )
}

/// File paths a tool payload names: path fields, a `changes` map/array (Codex), patch headers.
pub fn payload_paths(payload: &str) -> Vec<String> {
    let mut out = Vec::new();
    match serde_json::from_str::<serde_json::Value>(payload) {
        Ok(value) => {
            if let Some(obj) = value.as_object() {
                const KEYS: &[&str] =
                    &["file_path", "notebook_path", "path", "Path", "target_file"];
                for key in KEYS {
                    if let Some(path) = obj.get(*key).and_then(serde_json::Value::as_str) {
                        out.push(path.to_string());
                    }
                }
                match obj.get("changes") {
                    Some(serde_json::Value::Object(changes)) => {
                        out.extend(changes.keys().cloned());
                    }
                    Some(serde_json::Value::Array(changes)) => {
                        out.extend(changes.iter().filter_map(|change| {
                            match change {
                                serde_json::Value::String(path) => Some(path.clone()),
                                change => change
                                    .get("path")
                                    .or_else(|| change.get("file_path"))
                                    .and_then(serde_json::Value::as_str)
                                    .map(str::to_string),
                            }
                        }));
                    }
                    _ => {}
                }
            }
            patch_paths_in(&value, &mut out);
        }
        Err(_) => patch_header_paths(payload, &mut out),
    }
    out.retain(|path| !path.trim().is_empty());
    out
}

fn patch_paths_in(value: &serde_json::Value, out: &mut Vec<String>) {
    match value {
        serde_json::Value::String(text) => patch_header_paths(text, out),
        serde_json::Value::Array(items) => {
            for item in items {
                patch_paths_in(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for item in map.values() {
                patch_paths_in(item, out);
            }
        }
        _ => {}
    }
}

fn patch_header_paths(text: &str, out: &mut Vec<String>) {
    const MARKERS: &[&str] = &[
        "*** Update File:",
        "*** Add File:",
        "*** Delete File:",
        "*** Move to:",
    ];
    for line in text.lines() {
        let line = line.trim();
        if let Some(path) = MARKERS.iter().find_map(|marker| line.strip_prefix(marker)) {
            out.push(path.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("diff --git a/") {
            if let Some((old, new)) = rest.rsplit_once(" b/") {
                out.push(old.to_string());
                out.push(new.to_string());
            }
        }
    }
}

/// Lexically resolved absolute paths of changed files named by an edit tool call. Never reads the
/// disk.
pub fn edit_paths(tool: &str, payload: &str, cwd: &Path) -> Vec<PathBuf> {
    if !is_edit_tool(tool) {
        return Vec::new();
    }
    let home = xade_core::proc::home_dir();
    payload_paths(payload)
        .into_iter()
        .filter_map(|raw| {
            match resolve_dir(
                &CheckDir::Known(cwd.to_path_buf()),
                raw.trim(),
                home.as_deref(),
            ) {
                CheckDir::Known(path) => Some(path),
                CheckDir::Unknown => None,
            }
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn lexical_paths_resolve_dots_and_home() {
        let base = CheckDir::Known(PathBuf::from("/w/proj"));
        let home = Path::new("/home/me");
        assert_eq!(
            resolve_dir(&base, "../other", Some(home)),
            CheckDir::Known(PathBuf::from("/w/other"))
        );
        assert_eq!(
            resolve_dir(&base, "./a/../b/c", Some(home)),
            CheckDir::Known(PathBuf::from("/w/proj/b/c"))
        );
        assert_eq!(
            resolve_dir(&base, "~/src", Some(home)),
            CheckDir::Known(PathBuf::from("/home/me/src"))
        );
        assert_eq!(
            resolve_dir(&base, "~", Some(home)),
            CheckDir::Known(PathBuf::from("/home/me"))
        );
        assert_eq!(resolve_dir(&base, "~", None), CheckDir::Unknown);
        assert_eq!(resolve_dir(&base, "~/src", None), CheckDir::Unknown);
        assert_eq!(
            resolve_dir(&base, "/abs/../x", Some(home)),
            CheckDir::Known(PathBuf::from("/x"))
        );
    }

    #[test]
    fn variables_dash_and_backticks_are_unknown() {
        let base = CheckDir::Known(PathBuf::from("/w/proj"));
        for target in ["$VAR", "${VAR}/x", "-", "`pwd`/x", "$(pwd)"] {
            assert_eq!(
                resolve_dir(&base, target, None),
                CheckDir::Unknown,
                "{target}"
            );
        }
        assert_eq!(
            resolve_dir(&CheckDir::Unknown, "/abs", None),
            CheckDir::Known(PathBuf::from("/abs")),
            "an absolute cd still resolves from an unknown folder"
        );
    }

    #[test]
    fn nested_worktrees_are_foreign_but_submodules_and_nested_repos_are_not() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::create_dir_all(root.join("wt/src")).unwrap();
        std::fs::write(root.join("wt/.git"), "gitdir: /r/.git/worktrees/wt\n").unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/.git"), "gitdir: /r/.git/modules/sub\n").unwrap();
        std::fs::create_dir_all(root.join("nested")).unwrap();
        std::fs::write(root.join("nested/.git"), "gitdir: /r/.git\n").unwrap();
        std::fs::create_dir_all(root.join("plain")).unwrap();
        let scope = Scope::new(root, None);
        assert!(!scope.is_foreign(&CheckDir::Known(root.to_path_buf())));
        assert!(scope.is_foreign(&CheckDir::Known(root.join("wt"))));
        assert!(scope.is_foreign(&CheckDir::Known(root.join("wt/src"))));
        assert!(!scope.is_foreign(&CheckDir::Known(root.join("sub"))));
        assert!(!scope.is_foreign(&CheckDir::Known(root.join("nested"))));
        assert!(!scope.is_foreign(&CheckDir::Known(root.join("plain"))));
        assert!(scope.is_foreign(&CheckDir::Known(PathBuf::from("/elsewhere"))));
        assert!(scope.is_foreign(&CheckDir::Unknown));
        assert_eq!(
            scope.nested_worktree_root(&root.join("wt/src")),
            Some(root.join("wt"))
        );
    }

    #[test]
    fn a_session_inside_a_worktree_treats_its_parent_checkout_as_foreign() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let session = root.join("repo/.claude/worktrees/x");
        std::fs::create_dir_all(&session).unwrap();
        std::fs::write(
            session.join(".git"),
            "gitdir: /somewhere/.git/worktrees/x\n",
        )
        .unwrap();
        let scope = Scope::new(&session, None);
        assert!(!scope.is_foreign(&CheckDir::Known(session.clone())));
        assert!(scope.is_foreign(&CheckDir::Known(root.join("repo"))));
        assert!(scope.is_foreign(&CheckDir::Known(PathBuf::from("/elsewhere"))));

        // A subfolder of the worktree is still the worktree, so the main checkout is foreign.
        let sub = session.join("src");
        std::fs::create_dir_all(&sub).unwrap();
        let sub_scope = Scope::new(&sub, None);
        assert!(!sub_scope.is_foreign(&CheckDir::Known(sub.clone())));
        assert!(sub_scope.is_foreign(&CheckDir::Known(root.join("repo"))));

        let normal = root.join("plain");
        std::fs::create_dir_all(&normal).unwrap();
        let normal_scope = Scope::new(&normal, None);
        assert!(!normal_scope.is_foreign(&CheckDir::Known(root.to_path_buf())));
    }

    #[test]
    fn codex_change_maps_and_patches_name_every_path() {
        assert_eq!(
            payload_paths(r#"{"changes":[{"path":"c.rs"},"d.rs"]}"#),
            ["c.rs", "d.rs"]
        );
        assert_eq!(
            payload_paths(r#"{"changes":{"src/a.rs":{},"b.rs":{}}}"#).len(),
            2
        );
        let patch =
            "*** Begin Patch\n*** Update File: src/a.rs\n*** Move to: src/b.rs\n*** End Patch";
        assert_eq!(payload_paths(patch), ["src/a.rs", "src/b.rs"]);
    }

    #[cfg(unix)]
    #[test]
    fn canonical_paths_under_the_session_are_inside() {
        let real = tempfile::tempdir().unwrap();
        let holder = tempfile::tempdir().unwrap();
        let alias = holder.path().join("link");
        std::os::unix::fs::symlink(real.path(), &alias).unwrap();
        let canonical = std::fs::canonicalize(real.path()).unwrap();
        let scope = Scope::new(&alias, None);
        assert!(!scope.is_foreign(&CheckDir::Known(canonical.join("sub"))));
        assert!(!scope.is_foreign(&CheckDir::Known(real.path().to_path_buf())));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn both_spellings_of_a_private_folder_are_the_same_session() {
        for (session, other) in [
            ("/private/tmp/xade-w", "/tmp"),
            ("/tmp/xade-w", "/private/tmp"),
        ] {
            let scope = Scope::new(Path::new(session), None);
            let known = |rest: &str| CheckDir::Known(Path::new(other).join(rest));
            assert!(!scope.is_foreign(&known("xade-w")));
            assert!(!scope.is_foreign(&known("xade-w/sub")));
            assert!(scope.is_foreign(&known("xade-other")));
            assert_eq!(
                scope.map_to_session(Path::new(other).join("xade-w/sub")),
                Path::new(session).join("sub")
            );
        }
    }
}
