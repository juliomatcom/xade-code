//! Git status of a directory via the user's `git`; read-only, no library.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;
use tokio::time::timeout;
use xade_core::proc::LeadGroup;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitState {
    Repo {
        branch: Option<String>,
        /// Short sha when HEAD is detached.
        detached_sha: Option<String>,
        has_upstream: bool,
        ahead: u32,
        behind: u32,
        staged: u32,
        modified: u32,
        untracked: u32,
        /// Files with changes (untracked included) and their parent folders, as absolute
        /// paths once `git_status` has rebased them onto the repo root.
        changed: HashSet<PathBuf>,
        /// The changed files (no folders) with their dominant status letter (`M` modified, `A`
        /// added, `D` deleted, `R` renamed or copied, `?` untracked, `U` conflicted), paths
        /// relative to the repo root and in git's order; at most `MAX_FILES`.
        files: Vec<(PathBuf, char)>,
        /// More files changed than `files` holds.
        files_truncated: bool,
        /// The commit HEAD points at; `None` before the first commit.
        head_oid: Option<String>,
    },
    NotARepo,
    GitMissing,
    /// The read took too long, so nothing is known about the folder.
    TimedOut,
}

/// Runs `git status --porcelain=v2 --branch` limited to `dir`, so a repo around it (dotfiles
/// in the home folder) is never walked; never takes the index lock.
pub async fn git_status(dir: &Path) -> GitState {
    let mut cmd = Command::new("git");
    // Paths relative to the repository root, whichever folder `dir` is in: they are joined
    // to its top level below (porcelain v2 would otherwise make them relative to `dir`).
    cmd.arg("-C")
        .arg(dir)
        .args([
            "-c",
            "status.relativePaths=false",
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=all",
            "--",
            ".",
        ])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .no_window();
    match timeout(Duration::from_secs(2), cmd.output()).await {
        Ok(Ok(out)) if out.status.success() => {
            let mut state = parse_porcelain_v2(&String::from_utf8_lossy(&out.stdout));
            if let GitState::Repo { changed, .. } = &mut state {
                if !changed.is_empty() {
                    if let Some(top) = toplevel(dir).await {
                        *changed = changed.iter().map(|p| top.join(p)).collect();
                    }
                }
            }
            state
        }
        Ok(Ok(_)) => GitState::NotARepo,
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => GitState::GitMissing,
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "git status failed");
            GitState::GitMissing
        }
        Err(_) => {
            tracing::warn!("git status timed out");
            GitState::TimedOut
        }
    }
}

pub async fn toplevel(dir: &Path) -> Option<PathBuf> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(["rev-parse", "--show-toplevel"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .no_window();
    let out = timeout(Duration::from_secs(2), cmd.output())
        .await
        .ok()?
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.trim_end_matches(['\r', '\n']);
    (out.status.success() && !line.is_empty()).then(|| PathBuf::from(line))
}

/// Whether `dir` is inside a git work tree according to the filesystem (`.git` in an ancestor
/// of its canonical path, so a symlinked workspace is recognized).
pub fn is_inside_repo(dir: &Path) -> bool {
    repo_root(dir).is_some()
}

/// The canonical root of the innermost git work tree around `dir`, read from the filesystem.
pub fn repo_root(dir: &Path) -> Option<PathBuf> {
    let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    dir.ancestors()
        .find(|a| a.join(".git").exists())
        .map(Path::to_path_buf)
}

/// The innermost repository around `dir`: the nearest ancestor holding `.git` (a folder, or a
/// file for a submodule or worktree), so a nested repo beats the folder around it. Never looks
/// above `stop_at` (a workspace folder), and touches no disk when `dir` is not under it.
pub fn find_repo_root(dir: &Path, stop_at: &Path) -> Option<PathBuf> {
    if !dir.starts_with(stop_at) {
        return None;
    }
    for ancestor in dir.ancestors() {
        if ancestor.join(".git").exists() {
            return Some(ancestor.to_path_buf());
        }
        if ancestor == stop_at {
            break;
        }
    }
    None
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = Vec::new();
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

/// The git branch checked out at `target`, read from `session_cwd` with `git for-each-ref` over
/// all worktrees. Never falls back to the live branch; detached or unknown folders give `None`.
/// A nested repo or submodule inside the session folder is not attributed to its parent checkout.
pub async fn branch_for_dir(session_cwd: &Path, target: &Path) -> Option<String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(session_cwd)
        .args([
            "for-each-ref",
            "--format=%(worktreepath)%09%(refname:short)",
            "refs/heads",
        ])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .no_window();
    let out = timeout(Duration::from_secs(2), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let session_lex = normalize_lexical(session_cwd);
    let session_canon = std::fs::canonicalize(session_cwd)
        .ok()
        .map(|path| normalize_lexical(&path));
    let target_lex = normalize_lexical(target);
    let mut targets = vec![target_lex.clone()];
    if let Some(canon) = &session_canon {
        if let Ok(rest) = target_lex.strip_prefix(&session_lex) {
            let mapped = normalize_lexical(&canon.join(rest));
            if mapped != target_lex {
                targets.push(mapped);
            }
        }
    }
    let inside_session = target_lex.starts_with(&session_lex)
        || session_canon
            .as_ref()
            .is_some_and(|canon| target_lex.starts_with(canon));
    let text = String::from_utf8_lossy(&out.stdout);
    let mut best: Option<(PathBuf, String, PathBuf)> = None;
    for line in text.lines() {
        let Some((worktree, branch)) = line.split_once('\t') else {
            continue;
        };
        let (worktree, branch) = (worktree.trim(), branch.trim());
        if worktree.is_empty() || branch.is_empty() {
            continue;
        }
        let worktree = normalize_lexical(Path::new(worktree));
        let Some(matched) = targets.iter().find(|target| target.starts_with(&worktree)) else {
            continue;
        };
        let longer = best
            .as_ref()
            .is_none_or(|(old, _, _)| worktree.components().count() > old.components().count());
        if longer {
            best = Some((worktree, branch.to_string(), matched.clone()));
        }
    }
    let (worktree, branch, matched) = best?;
    if inside_session {
        if !matched.exists() {
            return None;
        }
        let mut current = matched.as_path();
        while current != worktree.as_path() && current.starts_with(&worktree) {
            if current.join(".git").exists() {
                return None;
            }
            current = current.parent()?;
        }
    }
    Some(branch)
}

/// Why the working-tree diff could not be produced.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DiffError {
    #[error("git is not installed")]
    GitMissing,
    #[error("this folder is not a git repository")]
    NotARepo,
    #[error("there are no uncommitted changes")]
    Empty,
    #[error("could not read the changes: {0}")]
    Failed(String),
}

/// How long the whole diff may take.
const DIFF_TIMEOUT: Duration = Duration::from_secs(5);
/// An untracked file larger than this is left out of the diff.
const UNTRACKED_MAX_BYTES: u64 = 64 * 1024;
/// A file with a NUL byte in its first bytes is binary.
const BINARY_SNIFF_BYTES: usize = 8 * 1024;
const TRUNCATED: &str = "\n\n... [diff truncated]\n";

/// All uncommitted changes under `dir` as one unified diff, paths relative to `dir`: tracked
/// files (staged and unstaged) against `HEAD`, plus untracked files that are text and small, as
/// new files. Read-only, never takes the index lock; at most `max_bytes`, cut on a character
/// boundary with a note.
pub async fn git_working_tree_diff(dir: &Path, max_bytes: usize) -> Result<String, DiffError> {
    git_working_tree_diff_for(dir, &[], max_bytes).await
}

/// Like `git_working_tree_diff`, scoped to `only_paths` (relative to `dir`) when non-empty.
pub async fn git_working_tree_diff_for(
    dir: &Path,
    only_paths: &[PathBuf],
    max_bytes: usize,
) -> Result<String, DiffError> {
    match timeout(DIFF_TIMEOUT, working_tree_diff(dir, only_paths, max_bytes)).await {
        Ok(result) => result,
        Err(_) => Err(DiffError::Failed("git took too long".into())),
    }
}

fn git_cmd<S: AsRef<std::ffi::OsStr>>(dir: &Path, args: &[S]) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(["-c", "core.quotepath=false"])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        // Paths are file names, not patterns: `[id].tsx` is that file, not a character class.
        .env("GIT_LITERAL_PATHSPECS", "1")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .no_window();
    cmd
}

/// stdout of a git run when it succeeded; `Ok(None)` when git exited with an error.
async fn git_stdout<S: AsRef<std::ffi::OsStr>>(
    dir: &Path,
    args: &[S],
) -> Result<Option<Vec<u8>>, DiffError> {
    match git_cmd(dir, args).output().await {
        Ok(out) if out.status.success() => Ok(Some(out.stdout)),
        Ok(_) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(DiffError::GitMissing),
        Err(e) => Err(DiffError::Failed(e.to_string())),
    }
}

async fn working_tree_diff(
    dir: &Path,
    only_paths: &[PathBuf],
    max_bytes: usize,
) -> Result<String, DiffError> {
    let inside = git_stdout(dir, &["rev-parse", "--is-inside-work-tree"]).await?;
    if !inside.is_some_and(|o| String::from_utf8_lossy(&o).trim() == "true") {
        return Err(DiffError::NotARepo);
    }
    // A repository with no commit has no `HEAD` to compare against: the index stands in.
    let born = git_stdout(dir, &["rev-parse", "--verify", "--quiet", "HEAD"])
        .await?
        .is_some();
    let base = if born { "HEAD" } else { "--cached" };
    let mut diff_args: Vec<std::ffi::OsString> = [
        "diff",
        "--no-ext-diff",
        "--no-color",
        // The user's config may ask for `c/` and `w/` or no prefixes at all.
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--relative",
        base,
        "--",
    ]
    .into_iter()
    .map(std::ffi::OsString::from)
    .collect();
    if only_paths.is_empty() {
        diff_args.push(std::ffi::OsString::from("."));
    } else {
        diff_args.extend(only_paths.iter().map(|p| p.as_os_str().to_os_string()));
    }
    let tracked = git_stdout(dir, &diff_args)
        .await?
        .ok_or_else(|| DiffError::Failed("git diff failed".into()))?;
    let mut text = String::from_utf8_lossy(&tracked).into_owned();
    let mut ls_args: Vec<std::ffi::OsString> =
        ["ls-files", "--others", "--exclude-standard", "-z", "--"]
            .into_iter()
            .map(std::ffi::OsString::from)
            .collect();
    if only_paths.is_empty() {
        ls_args.push(std::ffi::OsString::from("."));
    } else {
        ls_args.extend(only_paths.iter().map(|p| p.as_os_str().to_os_string()));
    }
    let untracked = git_stdout(dir, &ls_args)
        .await?
        .ok_or_else(|| DiffError::Failed("git ls-files failed".into()))?;
    let paths: Vec<String> = String::from_utf8_lossy(&untracked)
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(String::from)
        .collect();
    if !paths.is_empty() {
        let (dir, room) = (dir.to_path_buf(), max_bytes.saturating_sub(text.len()));
        let added = tokio::task::spawn_blocking(move || untracked_diffs(&dir, &paths, room))
            .await
            .map_err(|e| DiffError::Failed(e.to_string()))?;
        if !text.is_empty() && !added.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&added);
    }
    if text.trim().is_empty() {
        return Err(DiffError::Empty);
    }
    Ok(truncate(text, max_bytes))
}

/// Cuts `text` to `max` bytes on a character boundary and says so.
fn truncate(mut text: String, max: usize) -> String {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str(TRUNCATED);
    text
}

/// New-file diffs for the untracked `paths` (relative to `dir`) that are small regular text
/// files, until about `room` bytes are collected; links, binaries and large files are skipped.
fn untracked_diffs(dir: &Path, paths: &[String], room: usize) -> String {
    let mut out = String::new();
    for rel in paths {
        if out.len() > room {
            break;
        }
        let path = dir.join(rel);
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > UNTRACKED_MAX_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes.iter().take(BINARY_SNIFF_BYTES).any(|b| *b == 0) {
            continue;
        }
        let Ok(content) = String::from_utf8(bytes) else {
            continue;
        };
        out.push_str(&new_file_diff(rel, &content));
    }
    out
}

/// `content` as the unified diff of a file added at `rel`.
fn new_file_diff(rel: &str, content: &str) -> String {
    let mut out = format!("diff --git a/{rel} b/{rel}\nnew file mode 100644\n");
    if content.is_empty() {
        return out;
    }
    let lines: Vec<&str> = content.split_inclusive('\n').collect();
    out.push_str(&format!(
        "--- /dev/null\n+++ b/{rel}\n@@ -0,0 +1,{} @@\n",
        lines.len()
    ));
    for line in &lines {
        out.push('+');
        out.push_str(line);
        if !line.ends_with('\n') {
            out.push_str("\n\\ No newline at end of file\n");
        }
    }
    out
}

/// The path of a porcelain v2 entry line; renames keep the new path.
fn entry_path(line: &str) -> Option<&str> {
    let (fields, tab) = match line.as_bytes().first()? {
        b'1' => (9, false),
        b'2' => (10, true),
        b'u' => (11, false),
        _ => return None,
    };
    let path = line.splitn(fields, ' ').nth(fields - 1)?;
    Some(if tab { path.split('\t').next()? } else { path })
}

fn mark_changed(set: &mut HashSet<PathBuf>, rel: &str) {
    let mut p = PathBuf::from(rel.trim_end_matches('/'));
    while !p.as_os_str().is_empty() && set.insert(p.clone()) {
        p.pop();
    }
}

/// How many changed files `GitState::Repo::files` keeps.
pub const MAX_FILES: usize = 500;

/// The status letter of a `1` or `2` line's `XY` pair: what the working tree did, except that a
/// file added to the index stays `A` and a rename or copy stays `R`.
fn status_letter(x: char, y: char) -> char {
    match (x, y) {
        ('A', _) => 'A',
        ('R' | 'C', _) => 'R',
        (_, '.') => letter(x),
        _ => letter(y),
    }
}

fn letter(c: char) -> char {
    match c {
        'A' | 'D' | 'R' => c,
        'C' => 'R',
        _ => 'M',
    }
}

pub fn parse_porcelain_v2(out: &str) -> GitState {
    let mut oid = None;
    let mut head = None;
    let (mut has_upstream, mut ahead, mut behind) = (false, 0, 0);
    let (mut staged, mut modified, mut untracked) = (0, 0, 0);
    let mut changed = HashSet::new();
    let mut files = Vec::new();
    let mut files_truncated = false;
    for line in out.lines() {
        if let Some(h) = line.strip_prefix("# branch.oid ") {
            oid = Some(h.to_string());
        } else if let Some(h) = line.strip_prefix("# branch.head ") {
            head = Some(h.to_string());
        } else if line.starts_with("# branch.upstream ") {
            has_upstream = true;
        } else if let Some(ab) = line.strip_prefix("# branch.ab ") {
            let mut it = ab.split_whitespace();
            ahead = count(it.next(), '+');
            behind = count(it.next(), '-');
        }
        let mut file_letter = None;
        if line.starts_with("1 ") || line.starts_with("2 ") {
            let mut xy = line[2..].chars();
            let (x, y) = (xy.next().unwrap_or('.'), xy.next().unwrap_or('.'));
            staged += u32::from(x != '.');
            modified += u32::from(y != '.');
            file_letter = Some(status_letter(x, y));
        } else if line.starts_with("u ") {
            modified += 1;
            file_letter = Some('U');
        } else if line.starts_with("? ") {
            untracked += 1;
            file_letter = Some('?');
        }
        if let Some(path) = entry_path(line).or_else(|| line.strip_prefix("? ")) {
            mark_changed(&mut changed, path);
            if let Some(l) = file_letter {
                if files.len() < MAX_FILES {
                    files.push((PathBuf::from(path.trim_end_matches('/')), l));
                } else {
                    files_truncated = true;
                }
            }
        }
    }
    let detached = head.as_deref() == Some("(detached)");
    let oid = oid.filter(|o| o != "(initial)");
    GitState::Repo {
        branch: head.filter(|_| !detached),
        detached_sha: oid
            .as_ref()
            .filter(|_| detached)
            .map(|s| s.chars().take(7).collect()),
        has_upstream,
        ahead,
        behind,
        staged,
        modified,
        untracked,
        changed,
        files,
        files_truncated,
        head_oid: oid,
    }
}

fn count(s: Option<&str>, sign: char) -> u32 {
    s.and_then(|s| s.strip_prefix(sign))
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OID: &str = "# branch.oid 0123456789abcdef0123456789abcdef01234567\n";

    fn repo(
        branch: Option<&str>,
        sha: Option<&str>,
        up: bool,
        ab: (u32, u32),
        counts: (u32, u32, u32),
    ) -> GitState {
        GitState::Repo {
            branch: branch.map(String::from),
            detached_sha: sha.map(String::from),
            has_upstream: up,
            ahead: ab.0,
            behind: ab.1,
            staged: counts.0,
            modified: counts.1,
            untracked: counts.2,
            changed: HashSet::new(),
            files: Vec::new(),
            files_truncated: false,
            head_oid: Some("0123456789abcdef0123456789abcdef01234567".into()),
        }
    }

    /// `parse_porcelain_v2` without the file list, which has tests of its own.
    fn parsed(out: &str) -> GitState {
        let mut state = parse_porcelain_v2(out);
        if let GitState::Repo {
            files,
            files_truncated,
            ..
        } = &mut state
        {
            files.clear();
            *files_truncated = false;
        }
        state
    }

    fn files_of(out: &str) -> (Vec<(String, char)>, bool) {
        match parse_porcelain_v2(out) {
            GitState::Repo {
                files,
                files_truncated,
                ..
            } => (
                files
                    .into_iter()
                    .map(|(p, c)| (p.to_string_lossy().into_owned(), c))
                    .collect(),
                files_truncated,
            ),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn files_carry_their_status_letter_and_leave_folders_out() {
        let out = format!(
            "{OID}# branch.head main\n\
             1 .M N... 100644 100644 100644 aaa bbb src/mod.rs\n\
             1 M. N... 100644 100644 100644 aaa bbb src/staged.rs\n\
             1 A. N... 000000 100644 100644 000 bbb src/new.rs\n\
             1 AM N... 000000 100644 100644 000 bbb src/new_edited.rs\n\
             1 .D N... 100644 100644 000000 aaa bbb gone.rs\n\
             1 D. N... 100644 000000 000000 aaa 000 gone_staged.rs\n\
             1 .T N... 100644 100644 120000 aaa bbb typed.rs\n\
             2 R. N... 100644 100644 100644 aaa bbb R100 moved.rs\torig.rs\n\
             2 C. N... 100644 100644 100644 aaa bbb C100 copy.rs\torig.rs\n\
             u UU N... 100644 100644 100644 100644 aaa bbb ccc clash.rs\n\
             ? notes/todo.md\n\
             ? nested_repo/\n"
        );
        let (files, truncated) = files_of(&out);
        assert!(!truncated);
        let want = [
            ("src/mod.rs", 'M'),
            ("src/staged.rs", 'M'),
            ("src/new.rs", 'A'),
            ("src/new_edited.rs", 'A'),
            ("gone.rs", 'D'),
            ("gone_staged.rs", 'D'),
            ("typed.rs", 'M'),
            ("moved.rs", 'R'),
            ("copy.rs", 'R'),
            ("clash.rs", 'U'),
            ("notes/todo.md", '?'),
            ("nested_repo", '?'),
        ]
        .map(|(p, c)| (p.to_string(), c));
        assert_eq!(files, want);
    }

    #[test]
    fn the_file_list_is_capped_and_says_so() {
        let mut out = format!("{OID}# branch.head main\n");
        for i in 0..MAX_FILES + 3 {
            out.push_str(&format!("? f{i}.txt\n"));
        }
        let (files, truncated) = files_of(&out);
        assert_eq!(files.len(), MAX_FILES);
        assert!(truncated);
        match parse_porcelain_v2(&out) {
            // The counts and the folder marks still cover every file.
            GitState::Repo {
                untracked, changed, ..
            } => assert!(untracked as usize == MAX_FILES + 3 && changed.len() == MAX_FILES + 3),
            other => panic!("{other:?}"),
        }
    }

    fn with_changed(mut state: GitState, files: &[&str]) -> GitState {
        if let GitState::Repo { changed, .. } = &mut state {
            *changed = files.iter().map(PathBuf::from).collect();
        }
        state
    }

    #[test]
    fn clean_with_upstream() {
        let out =
            format!("{OID}# branch.head main\n# branch.upstream origin/main\n# branch.ab +0 -0\n");
        assert_eq!(
            parsed(&out),
            repo(Some("main"), None, true, (0, 0), (0, 0, 0))
        );
    }

    #[test]
    fn dirty_counts() {
        let out = format!(
            "{OID}# branch.head main\n\
             1 M. N... 100644 100644 100644 aaa bbb staged.rs\n\
             1 .M N... 100644 100644 100644 aaa bbb modified.rs\n\
             1 MM N... 100644 100644 100644 aaa bbb both.rs\n\
             2 R. N... 100644 100644 100644 aaa bbb R100 new.rs\told.rs\n\
             u UU N... 100644 100644 100644 100644 aaa bbb ccc conflict.rs\n\
             ? new.txt\n? other.txt\n! ignored.log\n"
        );
        assert_eq!(
            parsed(&out),
            with_changed(
                repo(Some("main"), None, false, (0, 0), (3, 3, 2)),
                &[
                    "staged.rs",
                    "modified.rs",
                    "both.rs",
                    "new.rs",
                    "conflict.rs",
                    "new.txt",
                    "other.txt"
                ]
            )
        );
    }

    #[test]
    fn nested_paths_mark_their_parent_folders() {
        let out = format!("{OID}# branch.head main\n1 .M N... 100644 100644 100644 a b src/ui/a b.rs\n? docs/x.md\n");
        assert_eq!(
            parsed(&out),
            with_changed(
                repo(Some("main"), None, false, (0, 0), (0, 1, 1)),
                &["src", "src/ui", "src/ui/a b.rs", "docs", "docs/x.md"]
            )
        );
    }

    #[test]
    fn detached_head() {
        let out = format!("{OID}# branch.head (detached)\n");
        assert_eq!(
            parsed(&out),
            repo(None, Some("0123456"), false, (0, 0), (0, 0, 0))
        );
    }

    #[test]
    fn no_upstream() {
        let out = format!("{OID}# branch.head feature\n? a\n");
        assert_eq!(
            parsed(&out),
            with_changed(
                repo(Some("feature"), None, false, (0, 0), (0, 0, 1)),
                &["a"]
            )
        );
    }

    #[test]
    fn ahead_and_behind() {
        let out =
            format!("{OID}# branch.head dev\n# branch.upstream origin/dev\n# branch.ab +3 -12\n");
        assert_eq!(
            parsed(&out),
            repo(Some("dev"), None, true, (3, 12), (0, 0, 0))
        );
    }

    #[test]
    fn initial_commit() {
        let out = "# branch.oid (initial)\n# branch.head main\n";
        let mut want = repo(Some("main"), None, false, (0, 0), (0, 0, 0));
        if let GitState::Repo { head_oid, .. } = &mut want {
            // No commit yet: no HEAD to compare a file with.
            *head_oid = None;
        }
        assert_eq!(parsed(out), want);
    }

    /// A fresh repo with untracked files only (no commit yet) still reports its branch.
    #[tokio::test]
    async fn real_unborn_repo_with_untracked_files_has_a_branch() {
        let dir = std::env::temp_dir().join(format!("xade-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let init = std::process::Command::new("git")
            .arg("-C")
            .arg(&dir)
            .args(["init", "-q"])
            .status();
        if init.is_ok_and(|s| s.success()) {
            for f in ["a", "b", "c"] {
                std::fs::write(dir.join(f), "").expect("file");
            }
            match git_status(&dir).await {
                GitState::Repo {
                    branch, untracked, ..
                } => assert!(branch.is_some_and(|b| !b.is_empty()) && untracked == 3),
                other => panic!("{other:?}"),
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn run_git(dir: &Path, args: &[&str]) -> bool {
        std::process::Command::new("git")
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
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    /// A fresh repository; `None` when git is not available, which skips the test.
    fn fresh_repo() -> Option<tempfile::TempDir> {
        let dir = tempfile::tempdir().expect("temp dir");
        run_git(dir.path(), &["init", "-q"]).then_some(dir)
    }

    fn commit_all(dir: &Path) {
        assert!(run_git(dir, &["add", "-A"]));
        assert!(run_git(dir, &["commit", "-q", "-m", "init"]));
    }

    #[tokio::test]
    async fn diff_has_tracked_unstaged_staged_and_untracked_text() {
        let Some(dir) = fresh_repo() else { return };
        let p = dir.path();
        std::fs::write(p.join("a.txt"), "one\n").expect("write");
        std::fs::write(p.join("gone.txt"), "bye\n").expect("write");
        commit_all(p);
        std::fs::write(p.join("a.txt"), "one\nchanged\n").expect("write");
        std::fs::remove_file(p.join("gone.txt")).expect("remove");
        std::fs::write(p.join("staged.txt"), "staged\n").expect("write");
        assert!(run_git(p, &["add", "staged.txt"]));
        std::fs::write(p.join("new.txt"), "hello\nno newline").expect("write");
        let diff = git_working_tree_diff(p, 100_000).await.expect("diff");
        assert!(diff.contains("diff --git a/a.txt b/a.txt") && diff.contains("+changed"));
        assert!(diff.contains("-bye"), "{diff}");
        assert!(diff.contains("+staged"), "{diff}");
        assert!(diff.contains("diff --git a/new.txt b/new.txt"), "{diff}");
        assert!(diff.contains(
            "--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1,2 @@\n+hello\n+no newline\n\\ No newline"
        ));
    }

    #[tokio::test]
    async fn untracked_binary_large_ignored_and_linked_files_are_skipped() {
        let Some(dir) = fresh_repo() else { return };
        let p = dir.path();
        std::fs::write(p.join(".gitignore"), "ignored.txt\n").expect("write");
        commit_all(p);
        std::fs::write(p.join("bin.dat"), b"abc\0def").expect("write");
        std::fs::write(p.join("big.txt"), "x".repeat(70 * 1024)).expect("write");
        std::fs::write(p.join("ignored.txt"), "secret\n").expect("write");
        std::fs::write(p.join("ok.txt"), "fine\n").expect("write");
        #[cfg(unix)]
        std::os::unix::fs::symlink("ok.txt", p.join("link.txt")).expect("symlink");
        let diff = git_working_tree_diff(p, 100_000).await.expect("diff");
        assert!(diff.contains("b/ok.txt"), "{diff}");
        for skipped in ["bin.dat", "big.txt", "ignored.txt", "link.txt"] {
            assert!(!diff.contains(skipped), "{skipped} in {diff}");
        }
    }

    #[tokio::test]
    async fn clean_repo_is_empty_and_an_empty_unborn_repo_too() {
        let Some(dir) = fresh_repo() else { return };
        assert_eq!(
            git_working_tree_diff(dir.path(), 1000).await,
            Err(DiffError::Empty)
        );
        std::fs::write(dir.path().join("a"), "a\n").expect("write");
        commit_all(dir.path());
        assert_eq!(
            git_working_tree_diff(dir.path(), 1000).await,
            Err(DiffError::Empty)
        );
    }

    #[tokio::test]
    async fn a_repo_with_no_commit_shows_staged_and_untracked_files() {
        let Some(dir) = fresh_repo() else { return };
        let p = dir.path();
        std::fs::write(p.join("staged.txt"), "s\n").expect("write");
        assert!(run_git(p, &["add", "staged.txt"]));
        std::fs::write(p.join("loose.txt"), "l\n").expect("write");
        let diff = git_working_tree_diff(p, 100_000).await.expect("diff");
        assert!(
            diff.contains("b/staged.txt") && diff.contains("b/loose.txt"),
            "{diff}"
        );
    }

    #[tokio::test]
    async fn a_long_diff_is_cut_on_a_char_boundary_with_a_note() {
        let Some(dir) = fresh_repo() else { return };
        let p = dir.path();
        std::fs::write(p.join("a.txt"), "é".repeat(500)).expect("write");
        let diff = git_working_tree_diff(p, 101).await.expect("diff");
        assert!(diff.ends_with(TRUNCATED), "{diff}");
        assert!(diff.len() <= 101 + TRUNCATED.len());
    }

    #[tokio::test]
    async fn paths_are_relative_to_the_folder_asked_about() {
        let Some(dir) = fresh_repo() else { return };
        let p = dir.path();
        std::fs::create_dir_all(p.join("sub")).expect("dir");
        std::fs::write(p.join("sub/a.txt"), "1\n").expect("write");
        std::fs::write(p.join("top.txt"), "1\n").expect("write");
        commit_all(p);
        std::fs::write(p.join("sub/a.txt"), "2\n").expect("write");
        std::fs::write(p.join("top.txt"), "2\n").expect("write");
        std::fs::write(p.join("sub/n.txt"), "n\n").expect("write");
        let diff = git_working_tree_diff(&p.join("sub"), 100_000)
            .await
            .expect("diff");
        assert!(diff.contains("diff --git a/a.txt b/a.txt"), "{diff}");
        assert!(
            diff.contains("b/n.txt") && !diff.contains("top.txt"),
            "{diff}"
        );
    }

    #[tokio::test]
    async fn scoped_paths_are_literal_names_not_patterns() {
        let Some(dir) = fresh_repo() else { return };
        let p = dir.path();
        // `[id].tsx` as a pattern would also match `i.tsx` and `d.tsx`.
        for name in ["[id].tsx", "i.tsx", "d.tsx", ":(top)x.txt"] {
            std::fs::write(p.join(name), "1\n").expect("write");
        }
        commit_all(p);
        for name in ["[id].tsx", "i.tsx", "d.tsx", ":(top)x.txt"] {
            std::fs::write(p.join(name), "2\n").expect("write");
        }
        std::fs::write(p.join("[new].tsx"), "fresh\n").expect("write");
        std::fs::write(p.join("n.tsx"), "unrelated\n").expect("write");
        let only = [
            PathBuf::from("[id].tsx"),
            PathBuf::from("[new].tsx"),
            PathBuf::from(":(top)x.txt"),
        ];
        let diff = git_working_tree_diff_for(p, &only, 100_000)
            .await
            .expect("diff");
        assert!(diff.contains("diff --git a/[id].tsx b/[id].tsx"), "{diff}");
        assert!(
            diff.contains("b/[new].tsx") && diff.contains("+fresh"),
            "{diff}"
        );
        assert!(diff.contains("b/:(top)x.txt"), "{diff}");
        for other in ["i.tsx", "d.tsx", "n.tsx"] {
            assert!(!diff.contains(&format!("b/{other}")), "{other} in {diff}");
        }
    }

    #[tokio::test]
    async fn a_folder_that_is_not_a_repo_is_reported() {
        if fresh_repo().is_none() {
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        assert_eq!(
            git_working_tree_diff(dir.path(), 1000).await,
            Err(DiffError::NotARepo)
        );
    }

    #[test]
    fn a_repo_is_found_from_a_deep_subfolder() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        std::fs::create_dir_all(root.join(".git")).expect("git dir");
        let deep = root.join("a/b/c");
        std::fs::create_dir_all(&deep).expect("deep");
        assert_eq!(find_repo_root(&deep, root), Some(root.to_path_buf()));
        // A folder that does not exist yet still resolves through its parents.
        assert_eq!(
            find_repo_root(&deep.join("new/er"), root),
            Some(root.to_path_buf())
        );
    }

    #[test]
    fn nested_repos_under_a_plain_folder_win_over_it() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        let one = root.join("one");
        let two = root.join("group/two");
        for r in [&one, &two] {
            std::fs::create_dir_all(r.join(".git")).expect("git dir");
            std::fs::create_dir_all(r.join("src")).expect("src");
        }
        std::fs::create_dir_all(root.join("loose")).expect("loose");
        assert_eq!(find_repo_root(&one.join("src"), root), Some(one.clone()));
        assert_eq!(find_repo_root(&two.join("src"), root), Some(two.clone()));
        assert_eq!(find_repo_root(&root.join("loose"), root), None);
        assert_eq!(find_repo_root(root, root), None);
    }

    #[test]
    fn a_submodule_wins_over_its_superproject() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        std::fs::create_dir_all(root.join(".git")).expect("git dir");
        let sub = root.join("libs/sub");
        std::fs::create_dir_all(sub.join("src")).expect("sub");
        // A submodule's `.git` is a file pointing into the superproject.
        std::fs::write(sub.join(".git"), "gitdir: ../../.git/modules/sub\n").expect("file");
        assert_eq!(find_repo_root(&sub.join("src"), root), Some(sub));
        assert_eq!(
            find_repo_root(&root.join("libs"), root),
            Some(root.to_path_buf())
        );
    }

    #[test]
    fn nothing_outside_the_stop_folder_is_looked_at() {
        let dir = tempfile::tempdir().expect("temp dir");
        let outer = dir.path();
        std::fs::create_dir_all(outer.join(".git")).expect("git dir");
        let ws = outer.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        // The repo is above the workspace: the walk stops at the workspace.
        assert_eq!(find_repo_root(&ws, &ws), None);
        // A path outside the stop folder is refused without a lookup.
        assert_eq!(find_repo_root(outer, &ws), None);
        assert_eq!(find_repo_root(Path::new("/no/such/place"), &ws), None);
    }

    async fn worktree_repo() -> Option<(tempfile::TempDir, PathBuf)> {
        let dir = fresh_repo()?;
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("a.txt"), "one\n").expect("write");
        commit_all(&root);
        Some((dir, root))
    }

    #[tokio::test]
    async fn branch_for_dir_reads_main_subfolder_and_linked_worktree() {
        let Some((_dir, root)) = worktree_repo().await else {
            return;
        };
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).expect("sub");
        assert_eq!(branch_for_dir(&root, &root).await.as_deref(), Some("main"));
        assert_eq!(branch_for_dir(&root, &sub).await.as_deref(), Some("main"));
        let wt = root.join("wt");
        assert!(run_git(
            &root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "wt-branch",
                wt.to_str().unwrap()
            ]
        ));
        let wt_sub = wt.join("sub");
        std::fs::create_dir_all(&wt_sub).expect("wt sub");
        assert_eq!(
            branch_for_dir(&root, &wt).await.as_deref(),
            Some("wt-branch")
        );
        assert_eq!(
            branch_for_dir(&root, &wt_sub).await.as_deref(),
            Some("wt-branch")
        );
        assert_eq!(
            branch_for_dir(&root, &root.join("sub")).await.as_deref(),
            Some("main"),
            "the nested worktree does not take over the main checkout"
        );
    }

    #[tokio::test]
    async fn branch_for_dir_rejects_detached_unknown_nested_and_deleted_folders() {
        let Some((_dir, root)) = worktree_repo().await else {
            return;
        };
        let outside = tempfile::tempdir().expect("outside");
        assert_eq!(
            branch_for_dir(&root, outside.path()).await,
            None,
            "an unrelated folder never falls back to the live branch"
        );

        let nested = root.join("nested");
        std::fs::create_dir_all(&nested).expect("nested");
        std::fs::write(nested.join(".git"), "gitdir: /elsewhere\n").expect("nested git");
        assert_eq!(
            branch_for_dir(&root, &nested).await,
            None,
            "a nested repo or submodule is not attributed to the parent checkout"
        );
        let nested_inside = nested.join("src");
        std::fs::create_dir_all(&nested_inside).expect("nested src");
        assert_eq!(branch_for_dir(&root, &nested_inside).await, None);

        let wt = root.join("wt-gone");
        assert!(run_git(
            &root,
            &["worktree", "add", "-q", "-b", "gone", wt.to_str().unwrap()]
        ));
        assert!(run_git(
            &root,
            &["worktree", "remove", "--force", wt.to_str().unwrap()]
        ));
        assert_eq!(branch_for_dir(&root, &wt).await, None);

        assert!(run_git(&root, &["checkout", "-q", "--detach", "HEAD"]));
        assert_eq!(branch_for_dir(&root, &root).await, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn branch_for_dir_maps_a_symlinked_session_folder() {
        let Some((_dir, root)) = worktree_repo().await else {
            return;
        };
        let holder = tempfile::tempdir().expect("holder");
        let link = holder.path().join("link");
        std::os::unix::fs::symlink(&root, &link).expect("symlink");
        let sub = link.join("sub");
        std::fs::create_dir_all(&sub).expect("sub");
        assert_eq!(branch_for_dir(&link, &sub).await.as_deref(), Some("main"));
        let canonical_sub = std::fs::canonicalize(&sub).expect("canonical");
        assert_eq!(
            branch_for_dir(&link, &canonical_sub).await.as_deref(),
            Some("main")
        );
    }
}
