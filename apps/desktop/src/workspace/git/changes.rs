//! The repo's unpushed and uncommitted changes (upstream merge-base, or HEAD, against the working
//! tree) for the git modal.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::time::timeout;

use crate::workspace::diff::model::DiffData;

/// Bigger or binary files are refused rather than buffered into memory.
const MAX_BYTES: u64 = 512 * 1024;
const GIT_TIMEOUT: Duration = Duration::from_secs(5);
/// Video and audio; images come from `editor::is_image_path`.
const AV_EXTS: [&str; 12] = [
    "mp4", "webm", "mov", "avi", "mkv", "m4v", "mp3", "m4a", "wav", "flac", "ogg", "aac",
];

/// Media never diffs as text, so it is refused by name: `git show` is never spawned and
/// megabytes are never read only to hit the NUL-byte check in [`decode_text`].
pub(crate) fn is_media(path: &Path) -> bool {
    crate::workspace::editor::is_image_path(path)
        || path.extension().is_some_and(|e| {
            AV_EXTS
                .iter()
                .any(|ext| e.to_str().is_some_and(|e| ext.eq_ignore_ascii_case(e)))
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
    Conflict,
}

impl Status {
    pub fn letter(self) -> &'static str {
        match self {
            Status::Modified => "M",
            Status::Added => "A",
            Status::Deleted => "D",
            Status::Renamed => "R",
            Status::Untracked => "U",
            Status::Conflict => "C",
        }
    }
}

/// Where a file's change lives relative to `HEAD` and the upstream base.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Changed in the working tree or index only.
    Uncommitted,
    /// Changed only in unpushed commits (clean in the working tree).
    Committed,
    /// Changed in unpushed commits and also modified in the working tree.
    Both,
}

/// One changed file, relative to the repo root with `/` separators.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedFile {
    pub rel: String,
    pub status: Status,
    /// Where a renamed file came from.
    pub from: Option<String>,
    pub scope: Scope,
    /// Overrides `Changes::base` for this file (e.g. `"HEAD"` when an uncommitted edit reverted
    /// an unpushed commit back to `base`).
    pub base_override: Option<String>,
}

/// The changes under one folder of a repo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changes {
    /// The repo root, which every `ChangedFile::rel` is relative to.
    pub top: PathBuf,
    /// The folder's own path from the root, `/`-terminated (empty at the root): the part of
    /// each `rel` the tree leaves out.
    pub prefix: String,
    /// The git revision each file is diffed against (merge-base with upstream when ahead, else `"HEAD"`).
    pub base: String,
    /// Human-readable base label when diffing against an upstream (e.g. `"vs origin/main"`).
    pub base_label: Option<String>,
    pub files: Vec<ChangedFile>,
}

/// Why listing changes failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListError {
    GitMissing,
    NotARepo,
    Failed(String),
}

pub(crate) fn git_cmd(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    xade_core::proc::LeadGroup::no_window(&mut cmd);
    cmd
}

pub(crate) async fn git_output(dir: &Path, args: &[&str]) -> Result<Output, ListError> {
    let mut cmd = git_cmd(dir, args);
    match timeout(GIT_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => Err(ListError::GitMissing),
        Ok(Err(e)) => Err(ListError::Failed(e.to_string())),
        Err(_) => Err(ListError::Failed(
            crate::i18n::t().workspace.git_timed_out.into(),
        )),
    }
}

/// Returns the first non-empty trimmed line of a successful git command, or `None`.
pub(crate) async fn git_line(dir: &Path, args: &[&str]) -> Option<String> {
    let out = git_output(dir, args).await.ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_string();
    (!line.is_empty()).then_some(line)
}

/// Resolves the pushed base commit when `HEAD` is ahead of its configured upstream (`@{u}`).
/// Returns `(base_sha, "vs <upstream>")`, or `None` when there is no upstream, no unpushed
/// commits, or an unborn `HEAD`.
async fn resolve_base(dir: &Path) -> Option<(String, String)> {
    let (head, upstream) = tokio::join!(
        git_line(dir, &["rev-parse", "--verify", "--quiet", "HEAD"]),
        git_line(
            dir,
            &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
        ),
    );
    let (head, upstream) = (head?, upstream?);
    let base = git_line(dir, &["merge-base", &upstream, "HEAD"]).await?;
    (base != head).then(|| {
        (
            base,
            (crate::i18n::t().workspace.git_vs_upstream)(&upstream),
        )
    })
}

/// The changed files at or below `dir`, sorted by path. Includes unpushed commits when the branch
/// is ahead of its upstream, plus all staged, unstaged and untracked working-tree changes.
pub async fn list(dir: &Path) -> Result<Changes, ListError> {
    let (rev_res, status_res, base_opt) = tokio::join!(
        git_output(dir, &["rev-parse", "--show-toplevel", "--show-prefix"]),
        git_output(
            dir,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--",
                ".",
            ],
        ),
        resolve_base(dir),
    );
    let rev = rev_res?;
    if !rev.status.success() {
        return Err(ListError::NotARepo);
    }
    let rev_text = String::from_utf8_lossy(&rev.stdout);
    let mut lines = rev_text.split('\n');
    let top_line = lines.next().unwrap_or_default().trim_end_matches('\r');
    if top_line.is_empty() {
        return Err(ListError::NotARepo);
    }
    // Preserve leading spaces on folder names; only strip CR/LF.
    let prefix = lines
        .next()
        .unwrap_or_default()
        .trim_end_matches('\r')
        .to_string();
    let status = status_res?;
    if !status.status.success() {
        let stderr = String::from_utf8_lossy(&status.stderr);
        let msg = stderr
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or(crate::i18n::t().workspace.git_status_failed)
            .trim()
            .to_string();
        return Err(ListError::Failed(msg));
    }
    let status_files = parse(&String::from_utf8_lossy(&status.stdout));
    let (base, base_label, files) = match base_opt {
        Some((base, label)) => {
            let diff_args = ["diff", "--name-status", "-z", "-M", &base, "--", "."];
            let comm_args = ["diff", "--name-only", "-z", &base, "HEAD", "--", "."];
            let (diff_res, committed_res) =
                tokio::join!(git_output(dir, &diff_args), git_output(dir, &comm_args),);
            let diff_out = diff_res?;
            if diff_out.status.success() {
                let diff_files = parse_diff_name_status(&String::from_utf8_lossy(&diff_out.stdout));
                let committed_paths: HashSet<String> = committed_res
                    .ok()
                    .filter(|o| o.status.success())
                    .map(|o| parse_nul_paths(&String::from_utf8_lossy(&o.stdout)))
                    .unwrap_or_default();
                (
                    base,
                    Some(label),
                    merge_diff_and_status(diff_files, status_files, &committed_paths),
                )
            } else {
                let err = String::from_utf8_lossy(&diff_out.stderr);
                tracing::debug!(base = %base, stderr = %err.trim(), "git diff against upstream base failed; falling back to HEAD");
                ("HEAD".to_string(), None, status_files)
            }
        }
        None => ("HEAD".to_string(), None, status_files),
    };
    Ok(Changes {
        top: PathBuf::from(top_line),
        prefix,
        base,
        base_label,
        files,
    })
}

/// Parses `git diff --name-status -z -M`: `<status>\0<path>\0`, or `R<score>\0<old>\0<new>\0`
/// (and `C<score>\0<old>\0<new>\0`) for renames/copies.
pub(crate) fn parse_diff_name_status(out: &str) -> Vec<ChangedFile> {
    let mut files = Vec::new();
    let mut parts = out.split('\0');
    while let Some(code) = parts.next() {
        if code.is_empty() {
            continue;
        }
        let first = code.chars().next().unwrap_or(' ');
        let (status, from, raw_path) = if matches!(first, 'R' | 'C') {
            let Some(old) = parts.next() else { break };
            let Some(new) = parts.next() else { break };
            (Status::Renamed, Some(old.to_string()), new)
        } else {
            let Some(path) = parts.next() else { break };
            let status = match first {
                'A' => Status::Added,
                'D' => Status::Deleted,
                'U' => Status::Conflict,
                _ => Status::Modified,
            };
            (status, None, path)
        };
        let path = raw_path.trim_end_matches('/');
        if path.is_empty() {
            continue;
        }
        files.push(ChangedFile {
            rel: path.to_string(),
            status,
            from,
            scope: Scope::Committed,
            base_override: None,
        });
    }
    files
}

fn parse_nul_paths(out: &str) -> HashSet<String> {
    out.split('\0')
        .map(|p| p.trim_end_matches('/'))
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

/// Merges `git diff <base>` (committed + staged + unstaged tracked changes) with `git status`
/// (untracked files and merge conflicts), tagging each file as `Uncommitted`, `Committed`, or
/// `Both`.
fn merge_diff_and_status(
    diff_files: Vec<ChangedFile>,
    status_files: Vec<ChangedFile>,
    committed_paths: &HashSet<String>,
) -> Vec<ChangedFile> {
    let uncommitted_paths: HashSet<String> = status_files.iter().map(|f| f.rel.clone()).collect();
    let mut by_path: BTreeMap<String, ChangedFile> =
        diff_files.into_iter().map(|f| (f.rel.clone(), f)).collect();
    for mut f in status_files {
        match f.status {
            Status::Conflict => {
                by_path.insert(f.rel.clone(), f);
            }
            Status::Untracked => match by_path.get_mut(&f.rel) {
                // Deleted in an unpushed commit and recreated untracked on disk: exists in both
                // `base` and the working tree, so diff against `base` as Modified.
                Some(existing) if existing.status == Status::Deleted => {
                    existing.status = Status::Modified;
                }
                Some(_) => {}
                None => {
                    by_path.insert(f.rel.clone(), f);
                }
            },
            _ => {
                // Working-tree change that reverted an unpushed commit back to `base`: absent from
                // `git diff <base>`, so keep it visible and diff against HEAD.
                if !by_path.contains_key(&f.rel) {
                    f.base_override = Some("HEAD".into());
                    by_path.insert(f.rel.clone(), f);
                }
            }
        }
    }
    by_path
        .into_values()
        .map(|mut f| {
            let in_uncomm = uncommitted_paths.contains(&f.rel);
            let in_comm = committed_paths.contains(&f.rel)
                || f.from
                    .as_deref()
                    .is_some_and(|p| committed_paths.contains(p));
            f.scope = if !in_uncomm {
                Scope::Committed
            } else if in_comm {
                Scope::Both
            } else {
                Scope::Uncommitted
            };
            f
        })
        .collect()
}

/// Parses `git status --porcelain=v1 -z`: `XY path` entries, a renamed or copied one followed
/// by its source path.
fn parse(out: &str) -> Vec<ChangedFile> {
    let mut files = Vec::new();
    let mut parts = out.split('\0');
    while let Some(entry) = parts.next() {
        let (Some(xy), Some(raw_path)) = (entry.get(..2), entry.get(3..)) else {
            continue;
        };
        let mut chars = xy.chars();
        let (x, y) = (chars.next().unwrap_or(' '), chars.next().unwrap_or(' '));
        let renamed = matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C');
        let from = renamed.then(|| parts.next().map(str::to_string)).flatten();
        // Untracked nested git repos end with `/`; strip it so the tree never gets a blank leaf.
        let path = raw_path.trim_end_matches('/');
        if path.is_empty() {
            continue;
        }
        let conflict = matches!(
            (x, y),
            ('D', 'D')
                | ('A', 'U')
                | ('U', 'D')
                | ('U', 'A')
                | ('D', 'U')
                | ('A', 'A')
                | ('U', 'U')
        );
        let status = if x == '?' {
            Status::Untracked
        } else if conflict {
            Status::Conflict
        } else if x == 'D' || y == 'D' {
            Status::Deleted
        } else if renamed {
            Status::Renamed
        } else if x == 'A' {
            Status::Added
        } else {
            Status::Modified
        };
        files.push(ChangedFile {
            rel: path.to_string(),
            status,
            from,
            scope: Scope::Uncommitted,
            base_override: None,
        });
    }
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    files
}

fn decode_text(bytes: Vec<u8>, cap: u64) -> Result<String, String> {
    if bytes.len() as u64 > cap || bytes.contains(&0) {
        return Err(crate::i18n::t().workspace.git_diff_binary.into());
    }
    String::from_utf8(bytes).map_err(|_| crate::i18n::t().workspace.git_diff_binary.into())
}

/// Reads `<rev>:<rel>` capped at `MAX_BYTES` so large or binary blobs are never buffered or
/// silently treated as empty; a file absent from `rev` reads as empty.
pub(crate) async fn read_rev(top: &Path, rev: &str, rel: &str) -> Result<String, String> {
    read_blob(top, rev, rel, MAX_BYTES)
        .await
        .map(Option::unwrap_or_default)
}

/// `<rev>:<rel>` as text of at most `cap` bytes; `Ok(None)` when the file is not in `rev`.
pub(crate) async fn read_blob(
    top: &Path,
    rev: &str,
    rel: &str,
    cap: u64,
) -> Result<Option<String>, String> {
    let spec = format!("{rev}:{rel}");
    let mut cmd = git_cmd(top, &["show", &spec]);
    let mut child = cmd
        .spawn()
        .map_err(|e| (crate::i18n::t().workspace.git_base_failed_why)(&e.to_string()))?;
    let Some(stdout) = child.stdout.take() else {
        return Err(crate::i18n::t().workspace.git_base_failed.into());
    };
    let Some(stderr) = child.stderr.take() else {
        return Err(crate::i18n::t().workspace.git_base_failed.into());
    };
    let fut = async {
        let mut out_buf = Vec::new();
        let mut err_buf = Vec::new();
        let mut out_reader = stdout.take(cap + 1);
        let mut err_reader = stderr.take(4096);
        let (r_out, r_err) = tokio::join!(
            out_reader.read_to_end(&mut out_buf),
            err_reader.read_to_end(&mut err_buf),
        );
        // Stop waiting if the blob already exceeded the cap.
        if out_buf.len() as u64 > cap {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(crate::i18n::t().workspace.git_diff_binary.to_string());
        }
        r_out.map_err(|e| (crate::i18n::t().workspace.git_base_failed_why)(&e.to_string()))?;
        let _ = r_err;
        let status = child
            .wait()
            .await
            .map_err(|e| (crate::i18n::t().workspace.git_base_failed_why)(&e.to_string()))?;
        if !status.success() {
            let err = String::from_utf8_lossy(&err_buf);
            // File absent from base rev (e.g., unborn repo, `AD`, or `AA`/`AU`/`UA` conflict).
            if err.contains("does not exist in")
                || err.contains("exists on disk, but not in")
                || err.contains("invalid object name")
                || err.contains("not a valid object name")
            {
                return Ok(None);
            }
            return Err(crate::i18n::t().workspace.git_base_failed.into());
        }
        decode_text(out_buf, cap).map(Some)
    };
    timeout(GIT_TIMEOUT, fut)
        .await
        .map_err(|_| crate::i18n::t().workspace.git_base_timed_out.to_string())?
}

pub(crate) fn read_worktree(path: &Path, status: Status) -> Result<String, String> {
    if status == Status::Deleted {
        return Ok(String::new());
    }
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if status == Status::Conflict && e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(String::new());
        }
        Err(_) => return Err(crate::i18n::t().workspace.git_diff_binary.into()),
    };
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(path)
            .map_err(|_| crate::i18n::t().workspace.git_diff_binary.to_string())?;
        return Ok(target.to_string_lossy().into_owned());
    }
    if meta.is_dir() {
        return Err(crate::i18n::t().workspace.git_nested_repo.into());
    }
    if meta.len() > MAX_BYTES {
        return Err(crate::i18n::t().workspace.git_diff_binary.into());
    }
    let bytes =
        std::fs::read(path).map_err(|_| crate::i18n::t().workspace.git_diff_binary.to_string())?;
    decode_text(bytes, MAX_BYTES)
}

/// The diff of one file from `base` to the working tree, or why there is none.
pub async fn diff(top: &Path, base: &str, file: &ChangedFile) -> Result<DiffData, String> {
    let path = top.join(&file.rel);
    if file.status != Status::Deleted && std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir())
    {
        return Err(crate::i18n::t().workspace.git_nested_repo.into());
    }
    if is_media(&path) {
        return Err(crate::i18n::t().workspace.git_diff_binary.into());
    }
    let rev = file.base_override.as_deref().unwrap_or(base);
    let old = match file.status {
        Status::Untracked | Status::Added => String::new(),
        _ => {
            let source = file.from.as_deref().unwrap_or(&file.rel);
            read_rev(top, rev, source).await?
        }
    };
    let status = file.status;
    tokio::task::spawn_blocking(move || {
        let new = read_worktree(&path, status)?;
        Ok(DiffData::from_texts(&path, &old, &new))
    })
    .await
    .map_err(|_| crate::i18n::t().workspace.git_diff_cancelled.to_string())?
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_statuses_renames_conflicts_untracked_and_nested_repos() {
        let out = "M  a.rs\0 M b/c.rs\0?? n.txt\0?? nested/\0R  new.rs\0old.rs\0 D gone.rs\0A  add.rs\0DU conf.rs\0UU both.rs\0";
        let got: Vec<_> = parse(out)
            .into_iter()
            .map(|f| (f.rel, f.status, f.from))
            .collect();
        assert_eq!(
            got,
            vec![
                ("a.rs".into(), Status::Modified, None),
                ("add.rs".into(), Status::Added, None),
                ("b/c.rs".into(), Status::Modified, None),
                ("both.rs".into(), Status::Conflict, None),
                ("conf.rs".into(), Status::Conflict, None),
                ("gone.rs".into(), Status::Deleted, None),
                ("n.txt".into(), Status::Untracked, None),
                ("nested".into(), Status::Untracked, None),
                ("new.rs".into(), Status::Renamed, Some("old.rs".into())),
            ]
        );
    }

    #[tokio::test]
    async fn lists_and_diffs_a_real_repo() {
        let dir = std::env::temp_dir().join(format!("xade-gitchg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let git = |cwd: &Path, args: &[&str]| {
            assert!(std::process::Command::new("git")
                .arg("-C")
                .arg(cwd)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success());
        };
        git(&dir, &["init", "-q"]);
        std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(dir.join("d.txt"), "bye\n").unwrap();
        std::fs::write(dir.join("bin.dat"), [0u8, 1, 2, 0xff]).unwrap();
        std::fs::create_dir_all(dir.join("sub/deep")).unwrap();
        std::fs::write(dir.join("sub/s.txt"), "s\n").unwrap();
        std::fs::create_dir_all(dir.join(" lead")).unwrap();
        std::fs::write(dir.join(" lead/x.txt"), "x\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);

        std::fs::write(dir.join("a.txt"), "one\nTWO\n").unwrap();
        std::fs::remove_file(dir.join("d.txt")).unwrap();
        std::fs::remove_file(dir.join("bin.dat")).unwrap();
        std::fs::write(dir.join("n.txt"), "x\n").unwrap();
        std::fs::write(dir.join("sub/s.txt"), "S\n").unwrap();
        std::fs::write(dir.join("sub/deep/new.txt"), "n\n").unwrap();
        std::fs::write(dir.join(" lead/x.txt"), "X\n").unwrap();
        // Untracked nested repo must not create a trailing-slash empty leaf.
        let nested = dir.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        git(&nested, &["init", "-q"]);
        std::fs::write(nested.join("f.txt"), "hi\n").unwrap();

        let scoped = list(&dir.join("sub")).await.expect("a repo");
        let rels: Vec<_> = scoped.files.iter().map(|f| f.rel.as_str()).collect();
        assert_eq!(rels, ["sub/deep/new.txt", "sub/s.txt"]);
        assert_eq!(scoped.prefix, "sub/");

        let lead = list(&dir.join(" lead")).await.expect("a repo");
        assert_eq!(lead.prefix, " lead/");

        let Changes {
            top,
            prefix,
            base,
            base_label,
            files,
        } = list(&dir).await.expect("a repo");
        assert_eq!(prefix, "");
        assert_eq!(base, "HEAD");
        assert_eq!(base_label, None);
        let find = |rel: &str| files.iter().find(|f| f.rel == rel).unwrap();
        let (a, d, n, bin, nest) = (
            find("a.txt"),
            find("d.txt"),
            find("n.txt"),
            find("bin.dat"),
            find("nested"),
        );
        let da = diff(&top, &base, a).await.unwrap();
        let dd = diff(&top, &base, d).await.unwrap();
        let dn = diff(&top, &base, n).await.unwrap();
        let dbin = diff(&top, &base, bin).await;
        let dnest = diff(&top, &base, nest).await;

        let outside = std::env::temp_dir().join(format!("xade-norepo-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&outside).unwrap();
        assert_eq!(list(&outside).await, Err(ListError::NotARepo));

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside);

        assert_eq!((d.status, n.status), (Status::Deleted, Status::Untracked));
        assert_eq!((da.added, da.removed), (1, 1));
        assert_eq!((dd.added, dd.removed), (0, 1));
        assert_eq!((dn.added, dn.removed), (1, 0));
        assert!(dbin.is_err(), "deleted binary must error, not show +0 -0");
        assert_eq!(dnest.unwrap_err(), "Submodule or nested repository");
    }

    #[test]
    fn parses_diff_name_status_and_merges_untracked_and_conflicts() {
        let diff_out = "M\0a.rs\0A\0added.rs\0D\0gone.rs\0D\0reborn.rs\0R100\0old.rs\0new.rs\0";
        let status_out = "?? extra.txt\0?? reborn.rs\0UU a.rs\0";
        let committed: HashSet<String> = ["a.rs", "added.rs", "gone.rs", "reborn.rs", "old.rs"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let merged = merge_diff_and_status(
            parse_diff_name_status(diff_out),
            parse(status_out),
            &committed,
        );
        let got: Vec<_> = merged
            .into_iter()
            .map(|f| (f.rel, f.status, f.from, f.scope))
            .collect();
        assert_eq!(
            got,
            vec![
                ("a.rs".into(), Status::Conflict, None, Scope::Both),
                ("added.rs".into(), Status::Added, None, Scope::Committed),
                (
                    "extra.txt".into(),
                    Status::Untracked,
                    None,
                    Scope::Uncommitted
                ),
                ("gone.rs".into(), Status::Deleted, None, Scope::Committed),
                (
                    "new.rs".into(),
                    Status::Renamed,
                    Some("old.rs".into()),
                    Scope::Committed
                ),
                ("reborn.rs".into(), Status::Modified, None, Scope::Both),
            ]
        );
    }

    #[tokio::test]
    async fn lists_and_diffs_unpushed_commits_plus_uncommitted_changes() {
        let root = std::env::temp_dir().join(format!("xade-unpushed-{}", uuid::Uuid::new_v4()));
        let bare = root.join("origin.git");
        let work = root.join("work");
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        let git = |cwd: &Path, args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .arg("-C")
                    .arg(cwd)
                    .env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                    .args(args)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .unwrap()
                    .success(),
                "git {args:?} failed"
            );
        };
        git(&bare, &["init", "--bare", "-q", "-b", "main"]);
        git(&work, &["init", "-q", "-b", "main"]);
        git(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
        std::fs::write(work.join("base.txt"), "one\ntwo\n").unwrap();
        std::fs::write(work.join("drop.txt"), "bye\n").unwrap();
        git(&work, &["add", "."]);
        git(&work, &["commit", "-qm", "initial"]);
        git(&work, &["push", "-q", "-u", "origin", "main"]);

        // Clean right after push.
        let clean = list(&work).await.unwrap();
        assert!(clean.files.is_empty());
        assert_eq!(clean.base, "HEAD");

        // Unpushed commit: edit base.txt, delete drop.txt, add committed.txt.
        std::fs::write(work.join("base.txt"), "one\nTWO\n").unwrap();
        std::fs::remove_file(work.join("drop.txt")).unwrap();
        std::fs::write(work.join("committed.txt"), "hi\n").unwrap();
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-qm", "unpushed"]);

        // Plus an uncommitted edit on committed.txt and an untracked file.
        std::fs::write(work.join("committed.txt"), "hi\nmore\n").unwrap();
        std::fs::write(work.join("untracked.txt"), "u\n").unwrap();

        let ch = list(&work).await.unwrap();
        assert_ne!(ch.base, "HEAD");
        assert_eq!(ch.base_label.as_deref(), Some("vs origin/main"));
        let statuses: Vec<_> = ch
            .files
            .iter()
            .map(|f| (f.rel.as_str(), f.status, f.scope))
            .collect();
        assert_eq!(
            statuses,
            vec![
                ("base.txt", Status::Modified, Scope::Committed),
                ("committed.txt", Status::Added, Scope::Both),
                ("drop.txt", Status::Deleted, Scope::Committed),
                ("untracked.txt", Status::Untracked, Scope::Uncommitted),
            ]
        );
        let d_base = diff(&ch.top, &ch.base, &ch.files[0]).await.unwrap();
        let d_comm = diff(&ch.top, &ch.base, &ch.files[1]).await.unwrap();
        let d_drop = diff(&ch.top, &ch.base, &ch.files[2]).await.unwrap();
        assert_eq!((d_base.added, d_base.removed), (1, 1));
        assert_eq!((d_comm.added, d_comm.removed), (2, 0));
        assert_eq!((d_drop.added, d_drop.removed), (0, 1));

        // Once pushed, only uncommitted/untracked changes remain.
        git(&work, &["push", "-q"]);
        let after_push = list(&work).await.unwrap();
        assert_eq!(after_push.base, "HEAD");
        let after_rels: Vec<_> = after_push.files.iter().map(|f| f.rel.as_str()).collect();
        assert_eq!(after_rels, vec!["committed.txt", "untracked.txt"]);

        let _ = std::fs::remove_dir_all(&root);
    }
}
