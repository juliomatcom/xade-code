//! Files a turn changed, found by comparing the working tree before and after it, including
//! edits made through Bash and commits made during the turn. Each file keeps its exact state
//! before and after, so standalone rewinds can put the tree back as it was.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime};

use similar::{ChangeTag, TextDiff};
use tokio::process::Command;
use tokio::time::timeout;
use xade_core::proc::LeadGroup;
use xade_core::SessionId;

use crate::git::{git_status, toplevel, GitState};
use crate::write_ledger::{ledger, written_at, Owner};

/// Bigger or non-UTF-8 files are left out.
const MAX_BYTES: u64 = 512 * 1024;
/// Most files a commit range may list before its union is skipped.
const MAX_COMMIT_FILES: usize = 100;
const GIT_TIMEOUT: Duration = Duration::from_secs(2);

/// What one path held at one moment. `Unreadable` (over the size limit or not UTF-8) can be
/// neither diffed nor restored.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FileState {
    /// Not there.
    #[default]
    Missing,
    Text(String),
    Unreadable,
}

impl FileState {
    pub fn text(&self) -> &str {
        match self {
            FileState::Text(t) => t,
            _ => "",
        }
    }
}

/// What the changed files of a repo held at one moment.
#[derive(Clone, Debug)]
pub struct Snapshot {
    top: PathBuf,
    /// When the snapshot was taken, read before asking git.
    taken_at: SystemTime,
    /// `HEAD` at the snapshot, or `None` for an unborn repository or an unreadable HEAD.
    head: Option<String>,
    /// `HEAD` is absent because the repository has no commits yet (not because git failed).
    unborn: bool,
    files: HashMap<PathBuf, FileState>,
}

/// What a finished turn changed in the working tree.
#[derive(Clone, Debug, Default)]
pub struct TurnChanges {
    /// The user message that started the turn.
    pub prompt_id: Option<uuid::Uuid>,
    /// The turn ended with no snapshot to compare against, so what it changed is unknown:
    /// nothing before it can be rewound without leaving its edits behind.
    pub untracked: bool,
    pub files: Vec<TurnFile>,
}

impl TurnChanges {
    /// Keeps only the files this session changed, alone or with another.
    pub fn drop_others(&mut self) {
        self.files.retain(|f| f.owner != Owner::Other);
    }
}

/// One file a turn changed, with both versions for the diff.
#[derive(Clone, Debug, Default)]
pub struct TurnFile {
    pub path: PathBuf,
    pub added: usize,
    pub removed: usize,
    /// The text before and after; empty when the file was missing or unreadable then.
    pub old: String,
    pub new: String,
    pub old_state: FileState,
    pub new_state: FileState,
    /// Found only through the commit range between the two snapshots; never rewound.
    pub committed: bool,
    /// Whose change it is, as the session that asks sees it.
    pub owner: Owner,
}

impl TurnFile {
    /// The git-style status letter for the change.
    pub fn status_letter(&self) -> char {
        match (&self.old_state, &self.new_state) {
            (FileState::Missing, FileState::Missing) => 'M',
            (FileState::Missing, _) => 'A',
            (_, FileState::Missing) => 'D',
            _ => 'M',
        }
    }
}

/// The result of comparing a snapshot with the working tree now.
#[derive(Debug)]
pub struct TurnDiff {
    pub files: Vec<TurnFile>,
    /// The tree as the comparison ended: where the next turn starts.
    pub next: Option<Snapshot>,
    /// `HEAD` moved in a way the commit-range union could not cover (non-ancestor history, too
    /// many files, or a failed git command): a handoff digest must be omitted.
    pub commit_range_skipped: bool,
}

/// The state of `path` on disk now.
pub fn read_state(path: &Path) -> FileState {
    let Ok(meta) = std::fs::metadata(path) else {
        return FileState::Missing;
    };
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return FileState::Unreadable;
    }
    match std::fs::read(path).map(String::from_utf8) {
        Ok(Ok(text)) => FileState::Text(text),
        Ok(Err(_)) => FileState::Unreadable,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => FileState::Missing,
        Err(_) => FileState::Unreadable,
    }
}

fn git_cmd<S: AsRef<std::ffi::OsStr>>(dir: &Path, args: &[S]) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(["-c", "core.quotepath=false"])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .no_window();
    cmd
}

enum Head {
    Commit(String),
    Unborn,
    Unknown,
}

async fn head(top: &Path) -> Head {
    let out = timeout(
        GIT_TIMEOUT,
        git_cmd(top, &["rev-parse", "--verify", "-q", "HEAD"]).output(),
    )
    .await;
    match out {
        Ok(Ok(o)) if o.status.success() => {
            let sha = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if sha.is_empty() {
                Head::Unknown
            } else {
                Head::Commit(sha)
            }
        }
        // `rev-parse --verify -q HEAD` exits 1 when the repository has no commits yet.
        Ok(Ok(o)) if o.status.code() == Some(1) => Head::Unborn,
        _ => Head::Unknown,
    }
}

/// The repo's changed files and their state; `None` outside a git repo.
pub async fn snapshot(dir: &Path) -> Option<Snapshot> {
    let taken_at = SystemTime::now();
    let GitState::Repo { changed, .. } = git_status(dir).await else {
        return None;
    };
    let top = toplevel(dir).await?;
    // A workspace may be a folder of a bigger repo: only its own files count.
    let root = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    // `changed` also lists parent folders and deleted files: folders are no file, a deleted one
    // is `Missing`.
    let in_root: Vec<PathBuf> = changed
        .into_iter()
        .filter(|p| p.starts_with(&root))
        .collect();
    // A deleted folder is no longer a directory to ask, but it is the parent of a listed path.
    let parents: BTreeSet<&Path> = in_root.iter().flat_map(|p| p.ancestors().skip(1)).collect();
    let files = in_root
        .iter()
        .filter(|p| !p.is_dir() && !parents.contains(p.as_path()))
        .map(|p| (p.clone(), read_state(p)))
        .collect();
    let (head, unborn) = match head(&top).await {
        Head::Commit(sha) => (Some(sha), false),
        Head::Unborn => (None, true),
        Head::Unknown => (None, false),
    };
    Some(Snapshot {
        top,
        taken_at,
        head,
        unborn,
        files,
    })
}

/// The state of `path` at `head`: `Missing` when it is not there (a new file), `Unreadable` when
/// git could not say, so nothing is ever deleted on a guess.
async fn committed(top: &Path, head: Option<&str>, unborn: bool, path: &Path) -> FileState {
    if unborn {
        return FileState::Missing;
    }
    let Some(head) = head else {
        return FileState::Unreadable;
    };
    let Ok(rel) = path.strip_prefix(top) else {
        return FileState::Unreadable;
    };
    let git_rel = if cfg!(windows) {
        rel.to_string_lossy().replace('\\', "/")
    } else {
        rel.to_string_lossy().into_owned()
    };
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(top)
        .arg("show")
        .arg(format!("{head}:{git_rel}"))
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .no_window();
    match timeout(GIT_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) if out.status.success() => {
            if out.stdout.len() as u64 > MAX_BYTES {
                return FileState::Unreadable;
            }
            match String::from_utf8(out.stdout) {
                Ok(text) => FileState::Text(text),
                Err(_) => FileState::Unreadable,
            }
        }
        // Git ran and does not have it: a file the repo has never had.
        Ok(Ok(_)) => FileState::Missing,
        _ => FileState::Unreadable,
    }
}

pub fn count(old: &str, new: &str) -> (usize, usize) {
    let diff = TextDiff::from_lines(old, new);
    diff.iter_all_changes()
        .fold((0, 0), |(a, r), c| match c.tag() {
            ChangeTag::Insert => (a + 1, r),
            ChangeTag::Delete => (a, r + 1),
            ChangeTag::Equal => (a, r),
        })
}

async fn is_ancestor(top: &Path, base: &str, now: &str) -> bool {
    timeout(
        GIT_TIMEOUT,
        git_cmd(top, &["merge-base", "--is-ancestor", base, now]).output(),
    )
    .await
    .is_ok_and(|out| out.is_ok_and(|o| o.status.success()))
}

/// The files the commits from `base` to `now` touched; `None` when the range is larger than
/// `MAX_COMMIT_FILES` or git could not list it. `--no-renames` turns a rename into `D` + `A`.
async fn commit_files(top: &Path, base: &str, now: &str) -> Option<Vec<PathBuf>> {
    let range = format!("{base}..{now}");
    let out = timeout(
        GIT_TIMEOUT,
        git_cmd(
            top,
            &["diff", "--no-renames", "--name-status", "-z", &range],
        )
        .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    let mut parts = raw.split('\0');
    let mut entries = Vec::new();
    while let Some(status) = parts.next() {
        if status.is_empty() {
            continue;
        }
        let path = parts.next()?;
        if path.is_empty() {
            return None;
        }
        entries.push(PathBuf::from(path));
        if entries.len() > MAX_COMMIT_FILES {
            return None;
        }
    }
    Some(entries)
}

/// How long after its commit a file's change time may still be its own commit, not a later write.
const COMMIT_GRACE: Duration = Duration::from_secs(2);

/// The newest commit time touching each file in `base..now`; `None` when git could not list them.
async fn commit_times(top: &Path, base: &str, now: &str) -> Option<HashMap<PathBuf, SystemTime>> {
    let range = format!("{base}..{now}");
    let out = timeout(
        GIT_TIMEOUT,
        git_cmd(
            top,
            &[
                "log",
                "--no-renames",
                "--name-only",
                "-z",
                "--format=%x01%ct",
                &range,
            ],
        )
        .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    let mut times: HashMap<PathBuf, SystemTime> = HashMap::new();
    let mut at = None;
    for token in raw.split('\0') {
        let token = token.strip_prefix('\n').unwrap_or(token);
        if token.is_empty() {
            continue;
        }
        if let Some(secs) = token.strip_prefix('\x01') {
            let secs: u64 = secs.parse().ok()?;
            at = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs));
        } else if let Some(t) = at {
            times.entry(top.join(token)).or_insert(t);
        }
    }
    Some(times)
}

/// Whether a committed file was changed locally (its ctime is at its commit) or came in with a
/// pull or checkout (it is missing, or written well after its commit).
fn commit_owner(path: &Path, commit_time: Option<SystemTime>) -> Owner {
    let Some(commit_time) = commit_time else {
        return Owner::Other;
    };
    match written_at(path) {
        Some(written)
            if written
                .duration_since(commit_time)
                .is_ok_and(|d| d >= COMMIT_GRACE) =>
        {
            Owner::Other
        }
        Some(_) => Owner::Own,
        None => Owner::Other,
    }
}

/// Files whose state differs from `base`, by path. A file that was clean at `base` is compared
/// with `base.head` (or `now.head` when the commit range was skipped); one dirty then, with its
/// state then. Created and deleted files are included, as are files changed only by commits
/// between the two snapshots (marked `committed`). Returns the snapshot it took, which can start
/// the next comparison.
pub async fn since(base: &Snapshot, dir: &Path) -> TurnDiff {
    let Some(now) = snapshot(dir).await else {
        return TurnDiff {
            files: Vec::new(),
            next: None,
            commit_range_skipped: false,
        };
    };

    // Work out the commit range before the main loop: a skipped range falls back to `now.head`
    // for the old side of working-tree changes (the current branch), while a valid ancestor
    // range keeps `base.head`.
    let mut commit_range_skipped = false;
    let mut commit_entries = Vec::new();
    let mut commit_times_by_path = None;
    if base.head != now.head {
        let union = match (base.head.as_deref(), now.head.as_deref()) {
            (Some(old), Some(new)) if is_ancestor(&base.top, old, new).await => {
                match commit_files(&base.top, old, new).await {
                    Some(entries) => {
                        commit_times_by_path = commit_times(&base.top, old, new).await;
                        Some(entries)
                    }
                    None => None,
                }
            }
            _ => None,
        };
        match union {
            Some(entries) => commit_entries = entries,
            None => commit_range_skipped = true,
        }
    }
    let (old_head, old_unborn) = if commit_range_skipped {
        (now.head.as_deref(), now.unborn)
    } else {
        (base.head.as_deref(), base.unborn)
    };

    // A file dirty at the start and clean now (committed, reverted, or created and removed) is
    // not in `now`: what it holds is on disk.
    let paths: BTreeSet<&PathBuf> = now.files.keys().chain(base.files.keys()).collect();
    let mut out = Vec::new();
    for path in paths {
        let new_state = match now.files.get(path) {
            Some(state) => state.clone(),
            None => read_state(path),
        };
        let old_state = match base.files.get(path) {
            Some(state) => state.clone(),
            None => committed(&base.top, old_head, old_unborn, path).await,
        };
        // Two unreadable states cannot be told apart, except for a file that was clean at the
        // start: it is dirty now, so it changed.
        let hidden_change = old_state == FileState::Unreadable
            && new_state == FileState::Unreadable
            && !base.files.contains_key(path);
        if old_state == new_state && !hidden_change {
            continue;
        }
        let (added, removed) = count(old_state.text(), new_state.text());
        out.push(TurnFile {
            path: path.clone(),
            added,
            removed,
            old: old_state.text().to_string(),
            new: new_state.text().to_string(),
            old_state,
            new_state,
            committed: false,
            owner: Owner::Own,
        });
    }

    if !commit_entries.is_empty() {
        let root = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        let existing: HashSet<PathBuf> = out
            .iter()
            .map(|f| f.path.clone())
            .chain(base.files.keys().cloned())
            .collect();
        let pending: Vec<PathBuf> = commit_entries
            .into_iter()
            .map(|rel| base.top.join(rel))
            .filter(|path| path.starts_with(&root) && !existing.contains(path))
            .collect();
        let mut fetched: Vec<(PathBuf, FileState)> = Vec::with_capacity(pending.len());
        for chunk in pending.chunks(8) {
            let mut set = tokio::task::JoinSet::new();
            for path in chunk {
                let (top, head, unborn, path) = (
                    base.top.clone(),
                    old_head.map(str::to_string),
                    old_unborn,
                    path.clone(),
                );
                set.spawn(async move {
                    let old = committed(&top, head.as_deref(), unborn, &path).await;
                    (path, old)
                });
            }
            while let Some(joined) = set.join_next().await {
                if let Ok(item) = joined {
                    fetched.push(item);
                }
            }
        }
        fetched.sort_by(|a, b| a.0.cmp(&b.0));
        for (path, old_state) in fetched {
            let new_state = read_state(&path);
            if old_state == new_state && new_state != FileState::Unreadable {
                continue;
            }
            let (added, removed) = count(old_state.text(), new_state.text());
            let owner = commit_owner(
                &path,
                commit_times_by_path
                    .as_ref()
                    .and_then(|times| times.get(&path).copied()),
            );
            out.push(TurnFile {
                path,
                added,
                removed,
                old: old_state.text().to_string(),
                new: new_state.text().to_string(),
                old_state,
                new_state,
                committed: true,
                owner,
            });
        }
    }
    TurnDiff {
        files: out,
        next: Some(now),
        commit_range_skipped,
    }
}

/// [`since`], with each file's owner as `session` sees it.
pub async fn since_owned(base: &Snapshot, dir: &Path, session: SessionId) -> TurnDiff {
    let mut diff = since(base, dir).await;
    if let Some(root) = crate::git::repo_root(dir) {
        for f in diff.files.iter_mut().filter(|f| f.owner != Owner::Other) {
            f.owner = ledger().owner(session, &root, &f.path, base.taken_at);
        }
    }
    diff
}

/// `[Changed in the workspace during @handle's turn: M path, A path]`, capped at ~15 paths.
pub fn format_change_digest(handle: &str, entries: &[(char, String)]) -> Option<String> {
    listed_change_digest(handle, entries, |handle, listed| {
        format!("[Changed in the workspace during @{handle}'s turn: {listed}]")
    })
}

/// `[Changed in @handle's worktree, not in the main folder yet: M path, A path]`, capped at ~15
/// paths.
pub fn format_worktree_change_digest(handle: &str, entries: &[(char, String)]) -> Option<String> {
    listed_change_digest(handle, entries, |handle, listed| {
        format!("[Changed in @{handle}'s worktree, not in the main folder yet: {listed}]")
    })
}

fn listed_change_digest(
    handle: &str,
    entries: &[(char, String)],
    format_line: impl FnOnce(&str, String) -> String,
) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    const MAX_PATHS: usize = 15;
    let mut listed: Vec<String> = entries
        .iter()
        .take(MAX_PATHS)
        .map(|(status, path)| format!("{status} {path}"))
        .collect();
    if entries.len() > MAX_PATHS {
        listed.push(format!("… (+{} more)", entries.len() - MAX_PATHS));
    }
    Some(format_line(handle, listed.join(", ")))
}

/// A workspace-relative path with forward slashes for a digest.
pub fn digest_path(cwd: &Path, path: &Path) -> String {
    let raw_cwd = cwd;
    let canon_cwd = std::fs::canonicalize(raw_cwd).unwrap_or_else(|_| raw_cwd.to_path_buf());
    let rel = path
        .strip_prefix(&canon_cwd)
        .ok()
        .or_else(|| path.strip_prefix(raw_cwd).ok())
        .unwrap_or(path);
    rel.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    fn repo(files: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xade-turn-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        git(&dir, &["init", "-q"]);
        for (name, text) in files {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        dir
    }

    #[tokio::test]
    async fn a_turn_lists_edited_new_and_already_dirty_files_but_not_untouched_ones() {
        let dir = repo(&[
            ("a.txt", "one\ntwo\n"),
            ("b.txt", "one\ntwo\n"),
            ("c.txt", "one\ntwo\n"),
        ]);
        // Dirty before the turn: only a change during it counts.
        std::fs::write(dir.join("b.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(dir.join("c.txt"), "one\ntwo\nbefore\n").unwrap();
        let base = snapshot(&dir).await.expect("a repo");

        std::fs::write(dir.join("a.txt"), "one\nTWO\n").unwrap();
        std::fs::write(dir.join("c.txt"), "one\ntwo\nbefore\nafter\n").unwrap();
        std::fs::write(dir.join("new.txt"), "x\ny\nz\n").unwrap();
        let files = since(&base, &dir).await.files;
        let _ = std::fs::remove_dir_all(&dir);

        let got: Vec<_> = files
            .iter()
            .map(|f| {
                (
                    f.path.file_name().unwrap().to_str().unwrap(),
                    f.added,
                    f.removed,
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![("a.txt", 1, 1), ("c.txt", 1, 0), ("new.txt", 3, 0)]
        );
    }

    #[tokio::test]
    async fn a_workspace_inside_a_bigger_repo_lists_only_its_own_files() {
        let dir = std::env::temp_dir().join(format!("xade-turn-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("sub_a")).unwrap();
        std::fs::create_dir_all(dir.join("sub_b")).unwrap();
        let dir = dir.canonicalize().unwrap();
        git(&dir, &["init", "-q"]);
        for f in ["sub_a/a.txt", "sub_b/b.txt"] {
            std::fs::write(dir.join(f), "one\n").unwrap();
        }
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        let base = snapshot(&dir.join("sub_a")).await.expect("a repo");

        std::fs::write(dir.join("sub_a/a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(dir.join("sub_b/b.txt"), "one\ntwo\n").unwrap();
        let files = since(&base, &dir.join("sub_a")).await.files;
        let _ = std::fs::remove_dir_all(&dir);

        let got: Vec<_> = files
            .iter()
            .map(|f| f.path.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(got, ["a.txt"]);
    }

    #[tokio::test]
    async fn the_snapshot_since_returns_starts_the_next_turn_without_double_counting() {
        let dir = repo(&[("a.txt", "a\n"), ("b.txt", "b\n")]);
        let base = snapshot(&dir).await.unwrap();
        std::fs::write(dir.join("a.txt"), "a1\n").unwrap();
        let first = since(&base, &dir).await;
        assert_eq!(first.files.len(), 1);
        // The next turn begins where the first ended: only b.txt is its edit.
        std::fs::write(dir.join("b.txt"), "b1\n").unwrap();
        let second = since(&first.next.unwrap(), &dir).await;
        let names: Vec<_> = second
            .files
            .iter()
            .map(|f| f.path.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(names, ["b.txt"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn outside_a_repo_there_is_no_snapshot() {
        let dir = std::env::temp_dir().join(format!("xade-turn-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(snapshot(&dir).await.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_commit_during_the_turn_is_listed_and_marked_committed() {
        let dir = repo(&[("a.txt", "one\n")]);
        let base = snapshot(&dir).await.unwrap();
        assert!(base.head.is_some());
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        git(&dir, &["add", "a.txt"]);
        git(&dir, &["commit", "-qm", "edit a"]);
        std::fs::write(dir.join("new.txt"), "new\n").unwrap();
        git(&dir, &["add", "new.txt"]);
        git(&dir, &["commit", "-qm", "add new"]);

        let diff = since(&base, &dir).await;
        assert!(!diff.commit_range_skipped);
        let got: Vec<_> = diff
            .files
            .iter()
            .map(|f| {
                (
                    f.path.file_name().unwrap().to_str().unwrap().to_string(),
                    f.status_letter(),
                    f.committed,
                    f.added,
                    f.removed,
                    f.old.clone(),
                    f.new.clone(),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                (
                    "a.txt".to_string(),
                    'M',
                    true,
                    1,
                    1,
                    "one\n".to_string(),
                    "two\n".to_string()
                ),
                (
                    "new.txt".to_string(),
                    'A',
                    true,
                    1,
                    0,
                    String::new(),
                    "new\n".to_string()
                )
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_new_file_in_an_unborn_repo_has_a_missing_old_state() {
        let dir = std::env::temp_dir().join(format!("xade-turn-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        git(&dir, &["init", "-q"]);
        let base = snapshot(&dir).await.expect("a repo");
        assert!(base.head.is_none() && base.unborn);
        std::fs::write(dir.join("new.txt"), "x\n").unwrap();
        let diff = since(&base, &dir).await;
        assert!(!diff.commit_range_skipped);
        let file = diff
            .files
            .iter()
            .find(|f| f.path.ends_with("new.txt"))
            .unwrap();
        assert_eq!(file.old_state, FileState::Missing);
        assert_eq!(file.new_state, FileState::Text("x\n".into()));
        assert_eq!((file.added, file.removed), (1, 0));
        assert!(!file.committed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_branch_switch_then_edit_uses_the_new_branch_text_as_old() {
        let dir = repo(&[("a.txt", "main\n")]);
        git(&dir, &["checkout", "-q", "-b", "other"]);
        std::fs::write(dir.join("a.txt"), "other\n").unwrap();
        git(&dir, &["add", "a.txt"]);
        git(&dir, &["commit", "-qm", "other"]);
        let base = snapshot(&dir).await.unwrap();
        git(&dir, &["checkout", "-q", "main"]);
        std::fs::write(dir.join("a.txt"), "edited\n").unwrap();

        let diff = since(&base, &dir).await;
        assert!(diff.commit_range_skipped);
        let file = diff
            .files
            .iter()
            .find(|f| f.path.ends_with("a.txt"))
            .unwrap();
        assert_eq!(file.old_state, FileState::Text("main\n".into()));
        assert_eq!(file.new, "edited\n");
        assert!(!file.committed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_dirty_file_committed_unchanged_is_not_listed() {
        let dir = repo(&[("a.txt", "one\n")]);
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        let base = snapshot(&dir).await.unwrap();
        assert!(base.files.contains_key(&dir.join("a.txt")));
        git(&dir, &["add", "a.txt"]);
        git(&dir, &["commit", "-qm", "commit dirty file"]);
        let diff = since(&base, &dir).await;
        assert!(diff.files.is_empty(), "{:?}", diff.files.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_committed_rename_lists_as_deleted_and_added() {
        let dir = repo(&[("a.txt", "one\n")]);
        let base = snapshot(&dir).await.unwrap();
        git(&dir, &["mv", "a.txt", "b.txt"]);
        git(&dir, &["commit", "-qm", "rename"]);
        let diff = since(&base, &dir).await;
        assert!(!diff.commit_range_skipped);
        let got: Vec<_> = diff
            .files
            .iter()
            .map(|f| {
                (
                    f.path.file_name().unwrap().to_str().unwrap().to_string(),
                    f.status_letter(),
                    f.committed,
                    f.added,
                    f.removed,
                    f.old_state.clone(),
                    f.new_state.clone(),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                (
                    "a.txt".to_string(),
                    'D',
                    true,
                    0,
                    1,
                    FileState::Text("one\n".into()),
                    FileState::Missing
                ),
                (
                    "b.txt".to_string(),
                    'A',
                    true,
                    1,
                    0,
                    FileState::Missing,
                    FileState::Text("one\n".into())
                )
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn committed_state_uses_the_base_head_not_the_current_head() {
        let dir = repo(&[("a.txt", "one\n")]);
        let base = snapshot(&dir).await.unwrap();
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        git(&dir, &["add", "a.txt"]);
        git(&dir, &["commit", "-qm", "committed in turn"]);
        std::fs::write(dir.join("a.txt"), "three\n").unwrap();

        let diff = since(&base, &dir).await;
        let file = diff
            .files
            .iter()
            .find(|f| f.path.ends_with("a.txt"))
            .unwrap();
        assert_eq!(file.old_state, FileState::Text("one\n".into()));
        assert_eq!(file.new, "three\n");
        assert!(!file.committed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_non_ancestor_head_skips_the_commit_union() {
        let dir = repo(&[("a.txt", "a\n")]);
        std::fs::write(dir.join("a.txt"), "b\n").unwrap();
        git(&dir, &["add", "a.txt"]);
        git(&dir, &["commit", "-qm", "second"]);
        let base = snapshot(&dir).await.unwrap();
        // A checkout/pull onto an unrelated or older history: HEAD moves backwards, so base is
        // not an ancestor of now.
        git(&dir, &["reset", "--hard", "HEAD~1"]);
        let diff = since(&base, &dir).await;
        assert!(diff.commit_range_skipped);
        assert!(diff.files.iter().all(|f| !f.committed));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_commit_range_file_with_the_same_state_before_and_after_is_skipped() {
        let dir = repo(&[("keep.txt", "a\n")]);
        let base = snapshot(&dir).await.unwrap();
        std::fs::write(dir.join("gone.txt"), "x\n").unwrap();
        git(&dir, &["add", "gone.txt"]);
        git(&dir, &["commit", "-qm", "add gone"]);
        git(&dir, &["rm", "-q", "gone.txt"]);
        git(&dir, &["commit", "-qm", "remove gone"]);

        let diff = since(&base, &dir).await;
        assert!(!diff.commit_range_skipped);
        assert!(diff.files.is_empty(), "{:?}", diff.files);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_commit_range_over_one_hundred_files_skips_the_union() {
        let dir = repo(&[("keep.txt", "a\n")]);
        let base = snapshot(&dir).await.unwrap();
        for i in 0..=MAX_COMMIT_FILES {
            std::fs::write(dir.join(format!("f{i}.txt")), "x\n").unwrap();
        }
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "many"]);
        let diff = since(&base, &dir).await;
        assert!(diff.commit_range_skipped);
        assert!(diff.files.iter().all(|f| !f.committed));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn git_at(dir: &Path, date: &str, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .env("GIT_COMMITTER_DATE", date)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    #[tokio::test]
    async fn a_committed_local_edit_is_not_owned_by_another() {
        let dir = repo(&[("a.txt", "one\n")]);
        let base = snapshot(&dir).await.unwrap();
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        git(&dir, &["add", "a.txt"]);
        git(&dir, &["commit", "-qm", "local edit"]);
        let diff = since(&base, &dir).await;
        let file = diff
            .files
            .iter()
            .find(|f| f.path.ends_with("a.txt"))
            .unwrap();
        assert!(file.committed);
        assert_eq!(file.owner, crate::write_ledger::Owner::Own);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_pulled_file_is_owned_by_another() {
        let dir = repo(&[("a.txt", "one\n")]);
        let base = snapshot(&dir).await.unwrap();
        std::fs::write(dir.join("pulled.txt"), "from remote\n").unwrap();
        git(&dir, &["add", "pulled.txt"]);
        git_at(
            &dir,
            "Tue Feb 3 04:05:06 2001 +0000",
            &["commit", "-qm", "pulled"],
        );
        let diff = since(&base, &dir).await;
        let file = diff
            .files
            .iter()
            .find(|f| f.path.ends_with("pulled.txt"))
            .unwrap();
        assert!(file.committed);
        assert_eq!(file.owner, crate::write_ledger::Owner::Other);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn drop_others_keeps_own_shared_and_unknown_files() {
        type Owner = crate::write_ledger::Owner;
        let file = |name: &str, owner: Owner| TurnFile {
            path: PathBuf::from(name),
            owner,
            ..Default::default()
        };
        let mut changes = TurnChanges {
            files: vec![
                file("own.rs", Owner::Own),
                file("shared.rs", Owner::Shared),
                file("unknown.rs", Owner::Unknown),
                file("other.rs", Owner::Other),
            ],
            ..Default::default()
        };
        changes.drop_others();
        let kept: Vec<&str> = changes
            .files
            .iter()
            .map(|f| f.path.to_str().unwrap())
            .collect();
        assert_eq!(kept, ["own.rs", "shared.rs", "unknown.rs"]);
    }
}
