//! Git worktree snapshots for Builder members: private base commits, refreshes, and landing
//! changes back into the main folder without committing there.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tokio::process::Command;
use tokio::sync::Mutex as AsyncMutex;
use tokio::time::timeout;
use uuid::Uuid;
use xade_core::proc::LeadGroup;

const BASE_REF: &str = "refs/worktree/xade-base";

/// Bounds each git command, not a whole operation: waiting for another landing is not a failure.
const TIMEOUT_SECS: u64 = 60;

/// Keeps the user's git settings from changing what a command does or prints.
const CONFIG: [&str; 9] = [
    "user.name=Xade",
    "user.email=xade@localhost",
    "commit.gpgsign=false",
    "core.hooksPath=/dev/null",
    "core.quotePath=false",
    "core.fsmonitor=false",
    "merge.verifySignatures=false",
    "rerere.enabled=false",
    "color.ui=false",
];

/// A failed git worktree operation.
#[derive(Debug, thiserror::Error)]
pub enum WorktreeError {
    #[error("git is not installed")]
    GitMissing,
    #[error("not a git repository: {}", .0.display())]
    NotARepo(PathBuf),
    #[error("git timed out after {0}s")]
    Timeout(u64),
    #[error("git {command} failed{status}: {stderr}", status = .status.map_or(String::new(), |code| format!(" ({code})")))]
    Git {
        command: String,
        status: Option<i32>,
        stderr: String,
    },
    #[error("worktree has unlanded work: {}", .0.display())]
    Unlanded(PathBuf),
    #[error("{}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// One file a landing changed, with git's status letter (`M`, `A`, `D`, ...) and path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LandedFile {
    pub status: char,
    pub path: String,
}

/// What `land` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Land {
    Landed { files: Vec<LandedFile> },
    Nothing,
    Conflict { files: Vec<String> },
    MainChanged,
}

fn repo_locks() -> &'static Mutex<HashMap<PathBuf, Arc<AsyncMutex<()>>>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<AsyncMutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn repo_lock(key: &Path) -> Arc<AsyncMutex<()>> {
    let mut locks = repo_locks()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    locks
        .entry(key.to_path_buf())
        .or_insert_with(|| Arc::new(AsyncMutex::new(())))
        .clone()
}

fn os_args(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

fn command_line(args: &[OsString]) -> String {
    args.iter()
        .map(|arg| arg.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ")
}

fn spawn_error(args: &[OsString], error: &std::io::Error) -> WorktreeError {
    if error.kind() == std::io::ErrorKind::NotFound {
        return WorktreeError::GitMissing;
    }
    WorktreeError::Git {
        command: command_line(args),
        status: None,
        stderr: error.to_string(),
    }
}

fn output_error(dir: &Path, args: &[OsString], out: &Output) -> WorktreeError {
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if stderr.to_ascii_lowercase().contains("not a git repository") {
        return WorktreeError::NotARepo(dir.to_path_buf());
    }
    WorktreeError::Git {
        command: command_line(args),
        status: out.status.code(),
        stderr,
    }
}

async fn run_git(
    dir: &Path,
    args: &[OsString],
    env: Option<(&str, &Path)>,
) -> Result<Output, WorktreeError> {
    let out = git_command(dir, args, env).output();
    match timeout(Duration::from_secs(TIMEOUT_SECS), out).await {
        Ok(out) => out.map_err(|e| spawn_error(args, &e)),
        Err(_) => Err(WorktreeError::Timeout(TIMEOUT_SECS)),
    }
}

fn git_command(dir: &Path, args: &[OsString], env: Option<(&str, &Path)>) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir);
    for setting in CONFIG {
        cmd.args(["-c", setting]);
    }
    cmd.args(args)
        // Errors are matched by their English text.
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .lead_group()
        .no_window();
    if let Some((key, value)) = env {
        cmd.env(key, value);
    }
    cmd
}

async fn git_ok(dir: &Path, args: &[OsString]) -> Result<Output, WorktreeError> {
    let out = run_git(dir, args, None).await?;
    if out.status.success() {
        Ok(out)
    } else {
        Err(output_error(dir, args, &out))
    }
}

async fn git_ok_env(
    dir: &Path,
    args: &[OsString],
    env: (&str, &Path),
) -> Result<Output, WorktreeError> {
    let out = run_git(dir, args, Some(env)).await?;
    if out.status.success() {
        Ok(out)
    } else {
        Err(output_error(dir, args, &out))
    }
}

async fn git_text_raw(dir: &Path, args: &[OsString]) -> Result<String, WorktreeError> {
    let out = git_ok(dir, args).await?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn git_text(dir: &Path, args: &[OsString]) -> Result<String, WorktreeError> {
    Ok(git_text_raw(dir, args).await?.trim().to_string())
}

async fn git_text_env(
    dir: &Path,
    args: &[OsString],
    env: (&str, &Path),
) -> Result<String, WorktreeError> {
    let out = git_ok_env(dir, args, env).await?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn absolute_main(path: &Path) -> Result<PathBuf, WorktreeError> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(path))
        .map_err(|source| WorktreeError::Io {
            path: path.to_path_buf(),
            source,
        })
}

/// The repository's common git directory, used to key the per-repo lock.
async fn common_dir(dir: &Path) -> Result<PathBuf, WorktreeError> {
    let raw = git_text(dir, &os_args(&["rev-parse", "--git-common-dir"])).await?;
    let path = PathBuf::from(raw);
    let path = if path.is_absolute() {
        path
    } else {
        dir.join(path)
    };
    Ok(std::fs::canonicalize(&path).unwrap_or(path))
}

async fn top_level(dir: &Path) -> Result<PathBuf, WorktreeError> {
    let raw = git_text(dir, &os_args(&["rev-parse", "--show-toplevel"])).await?;
    Ok(PathBuf::from(raw))
}

async fn head_commit(dir: &Path) -> Result<Option<String>, WorktreeError> {
    let args = os_args(&["rev-parse", "--verify", "-q", "HEAD"]);
    let out = run_git(dir, &args, None).await?;
    if out.status.success() {
        let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return Ok((!sha.is_empty()).then_some(sha));
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    if stderr.to_ascii_lowercase().contains("not a git repository") {
        return Err(WorktreeError::NotARepo(dir.to_path_buf()));
    }
    Ok(None)
}

async fn base_ref(wt: &Path) -> Result<String, WorktreeError> {
    git_text(wt, &os_args(&["rev-parse", BASE_REF])).await
}

async fn base_tree(wt: &Path) -> Result<String, WorktreeError> {
    let rev = format!("{BASE_REF}^{{tree}}");
    git_text(wt, &os_args(&["rev-parse", &rev])).await
}

/// Copies an index with its modified time: git rereads files as new as the index, so a later time
/// would hide an edit made in the same second.
fn copy_index(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::copy(from, to)?;
    let modified = std::fs::metadata(from)?.modified()?;
    std::fs::File::options()
        .write(true)
        .open(to)?
        .set_modified(modified)
}

async fn tree_inner(dir: &Path) -> Result<String, WorktreeError> {
    let git_dir =
        PathBuf::from(git_text(dir, &os_args(&["rev-parse", "--absolute-git-dir"])).await?);
    let temp = std::env::temp_dir().join(format!("xade-worktree-index-{}", Uuid::new_v4()));
    let real_index = git_dir.join("index");
    if real_index.exists() {
        copy_index(&real_index, &temp).map_err(|source| WorktreeError::Io {
            path: temp.clone(),
            source,
        })?;
    }
    let result = async {
        git_text_env(
            dir,
            &os_args(&["add", "-A", ":/"]),
            ("GIT_INDEX_FILE", &temp),
        )
        .await?;
        git_text_env(dir, &os_args(&["write-tree"]), ("GIT_INDEX_FILE", &temp)).await
    }
    .await;
    let _ = std::fs::remove_file(&temp);
    result
}

/// The tree of everything `dir` holds (staged, unstaged, untracked, committed; ignored left
/// out), without touching the real index.
pub async fn tree(dir: &Path) -> Result<String, WorktreeError> {
    tree_inner(dir).await
}

async fn snapshot_inner(dir: &Path, parent: Option<&str>) -> Result<String, WorktreeError> {
    let tree = tree_inner(dir).await?;
    let mut args = os_args(&["commit-tree", &tree]);
    if let Some(parent) = parent {
        args.push(OsString::from("-p"));
        args.push(OsString::from(parent));
    }
    args.push(OsString::from("-m"));
    args.push(OsString::from("snapshot"));
    git_text(dir, &args).await
}

/// A snapshot commit of `dir`'s working tree, parented by `parent` when given.
pub async fn snapshot(dir: &Path, parent: Option<&str>) -> Result<String, WorktreeError> {
    snapshot_inner(dir, parent).await
}

async fn unlanded_inner(wt: &Path) -> Result<bool, WorktreeError> {
    let current = tree_inner(wt).await?;
    let base = base_tree(wt).await?;
    Ok(current != base)
}

/// Whether `wt` holds anything beyond its saved base tree.
pub async fn unlanded(wt: &Path) -> Result<bool, WorktreeError> {
    unlanded_inner(wt).await
}

async fn create_inner(main: &Path, path: &Path) -> Result<(), WorktreeError> {
    let path = absolute_main(path)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|source| WorktreeError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let parent = head_commit(main).await?;
    let snapshot = snapshot_inner(main, parent.as_deref()).await?;
    // `-f` reuses the entry of a folder deleted by hand. Pruning would also drop the user's own
    // worktrees on a drive that is not connected.
    let mut add = os_args(&["worktree", "add", "-q", "-f", "--detach"]);
    add.push(path.as_os_str().to_os_string());
    add.push(OsString::from(&snapshot));
    git_ok(main, &add).await?;
    git_ok(&path, &os_args(&["update-ref", BASE_REF, &snapshot])).await?;
    Ok(())
}

/// Creates a detached worktree at `path` from `main`'s current state and saves its base.
pub async fn create(main: &Path, path: &Path) -> Result<(), WorktreeError> {
    let lock = repo_lock(&common_dir(main).await?);
    let _guard = lock.lock().await;
    create_inner(main, path).await
}

async fn refresh_inner(main: &Path, wt: &Path) -> Result<(), WorktreeError> {
    if unlanded_inner(wt).await? {
        return Ok(());
    }
    let base = base_ref(wt).await?;
    let snapshot = snapshot_inner(main, Some(&base)).await?;
    git_ok(
        wt,
        &os_args(&["checkout", "-q", "--detach", "-f", &snapshot]),
    )
    .await?;
    git_ok(wt, &os_args(&["update-ref", BASE_REF, &snapshot])).await?;
    Ok(())
}

/// Makes sure `working` exists inside the already-authorized worktree `root`: a missing folder
/// with a live root only needs the subfolder created; otherwise the worktree is recreated under
/// the repo lock, rechecking first so concurrent ensures do not collide.
pub async fn ensure_root(
    main: &Path,
    root: &Path,
    working: &Path,
) -> Result<PathBuf, WorktreeError> {
    if working.exists() {
        return Ok(working.to_path_buf());
    }
    let lock = repo_lock(&common_dir(main).await?);
    let _guard = lock.lock().await;
    if working.exists() {
        return Ok(working.to_path_buf());
    }
    if root.exists() {
        std::fs::create_dir_all(working).map_err(|source| WorktreeError::Io {
            path: working.to_path_buf(),
            source,
        })?;
        return Ok(working.to_path_buf());
    }
    create_inner(main, root).await?;
    let dir = working_dir(root, main).await?;
    std::fs::create_dir_all(&dir).map_err(|source| WorktreeError::Io {
        path: dir.clone(),
        source,
    })?;
    Ok(dir)
}

/// Refreshes a worktree from `main` when nothing in it is unlanded; ignored files stay.
pub async fn refresh(main: &Path, wt: &Path) -> Result<(), WorktreeError> {
    // Not while a landing is halfway through the main folder.
    let lock = repo_lock(&common_dir(main).await?);
    let _guard = lock.lock().await;
    refresh_inner(main, wt).await
}

async fn set_head(dir: &Path, rev: &str) -> Result<(), WorktreeError> {
    git_ok(dir, &os_args(&["update-ref", "--no-deref", "HEAD", rev])).await?;
    git_ok(dir, &os_args(&["reset", "-q"])).await?;
    Ok(())
}

async fn restore_head(dir: &Path, rev: &str) -> Result<(), WorktreeError> {
    git_ok(dir, &os_args(&["update-ref", "--no-deref", "HEAD", rev])).await?;
    git_ok(dir, &os_args(&["reset", "-q", "--hard"])).await?;
    Ok(())
}

/// The `(file, line)` pairs `git diff --check` calls a leftover conflict marker.
fn flagged_lines(output: &str) -> Vec<(&str, usize)> {
    output
        .lines()
        .filter_map(|line| line.strip_suffix(": leftover conflict marker"))
        .filter_map(|line| {
            let (file, number) = line.rsplit_once(':')?;
            Some((file, number.parse().ok()?))
        })
        .collect()
}

/// The files of `tree` still holding conflict markers its base did not have.
async fn marker_files(wt: &Path, base: &str, tree: &str) -> Result<Vec<String>, WorktreeError> {
    let args = os_args(&["diff-tree", "-r", "--no-renames", "--check", base, tree]);
    let out = run_git(wt, &args, None).await?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut flagged: Vec<(&str, Vec<usize>)> = Vec::new();
    for (file, line) in flagged_lines(&text) {
        match flagged.iter_mut().find(|(seen, _)| *seen == file) {
            Some((_, lines)) => lines.push(line),
            None => flagged.push((file, vec![line])),
        }
    }
    let mut files = Vec::new();
    for (file, lines) in flagged {
        let content = git_text_raw(wt, &os_args(&["show", &format!("{tree}:{file}")])).await?;
        let content: Vec<&str> = content.lines().collect();
        // Git also flags a lone `=======`, which underlines a heading in a document.
        if lines.iter().any(|&line| {
            content
                .get(line.saturating_sub(1))
                .is_some_and(|text| text.starts_with("<<<<<<<") || text.starts_with(">>>>>>>"))
        }) {
            files.push(file.to_string());
        }
    }
    Ok(files)
}

/// The files that differ between two trees; a rename is a deletion and a new file.
async fn changed_files(wt: &Path, from: &str, to: &str) -> Result<Vec<LandedFile>, WorktreeError> {
    let args = os_args(&["diff-tree", "-r", "-z", "--no-renames", "--name-status"]);
    let args = [args, os_args(&[from, to])].concat();
    let text = git_text_raw(wt, &args).await?;
    let mut parts = text.split('\0');
    let mut files = Vec::new();
    while let (Some(status), Some(path)) = (parts.next(), parts.next()) {
        if let Some(status) = status.chars().next() {
            files.push(LandedFile {
                status,
                path: path.to_string(),
            });
        }
    }
    Ok(files)
}

async fn conflicted_files(wt: &Path) -> Result<Vec<String>, WorktreeError> {
    let args = os_args(&["diff", "-z", "--name-only", "--diff-filter=U"]);
    Ok(git_text_raw(wt, &args)
        .await?
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect())
}

struct TempPatch {
    path: PathBuf,
}

impl TempPatch {
    fn write(bytes: &[u8]) -> Result<Self, WorktreeError> {
        let path = std::env::temp_dir().join(format!("xade-worktree-patch-{}", Uuid::new_v4()));
        std::fs::write(&path, bytes).map_err(|source| WorktreeError::Io {
            path: path.clone(),
            source,
        })?;
        Ok(Self { path })
    }
}

impl Drop for TempPatch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

async fn land_locked(
    main: &Path,
    wt: &Path,
    before_apply: impl FnOnce(),
) -> Result<Land, WorktreeError> {
    let main_root = top_level(main).await?;
    let base = base_ref(wt).await?;
    let wt_tree = tree_inner(wt).await?;
    let base_tree = base_tree(wt).await?;
    if wt_tree == base_tree {
        return Ok(Land::Nothing);
    }
    let markers = marker_files(wt, &base, &wt_tree).await?;
    if !markers.is_empty() {
        return Ok(Land::Conflict { files: markers });
    }

    let mine = snapshot_inner(wt, Some(&base)).await?;
    let theirs = snapshot_inner(main, Some(&base)).await?;
    set_head(wt, &mine).await?;
    let merge_args = os_args(&["merge", "-q", "--no-ff", "--no-edit", &theirs]);
    let merge = run_git(wt, &merge_args, None).await?;
    if !merge.status.success() {
        let files = conflicted_files(wt).await?;
        if files.is_empty() {
            // Not a conflict: the main folder's changes are not in the files, so moving the base
            // to them would make the next landing undo them.
            restore_head(wt, &mine).await?;
            return Err(output_error(wt, &merge_args, &merge));
        }
        set_head(wt, &theirs).await?;
        git_ok(wt, &os_args(&["update-ref", BASE_REF, &theirs])).await?;
        return Ok(Land::Conflict { files });
    }

    let merged = git_text(wt, &os_args(&["rev-parse", "HEAD"])).await?;
    let files = changed_files(wt, &theirs, &merged).await?;
    if !files.is_empty() {
        // `diff-tree` ignores the user's diff settings, such as a prefix or an external tool.
        let diff = os_args(&["diff-tree", "-r", "-p", "--binary", "--no-renames"]);
        let diff = [diff, os_args(&[&theirs, &merged])].concat();
        let patch = TempPatch::write(&git_ok(wt, &diff).await?.stdout)?;
        before_apply();
        let mut apply = os_args(&["apply", "--whitespace=nowarn"]);
        apply.push(patch.path.as_os_str().to_os_string());
        // No timeout: killed halfway, it would leave some files written and others not.
        let out = git_command(&main_root, &apply, None)
            .output()
            .await
            .map_err(|e| spawn_error(&apply, &e))?;
        if !out.status.success() {
            restore_head(wt, &mine).await?;
            let now = tree_inner(main).await?;
            let before = os_args(&["rev-parse", &format!("{theirs}^{{tree}}")]);
            return if now == git_text(wt, &before).await? {
                // Nobody changed the folder, so trying again would fail the same way.
                Err(output_error(&main_root, &apply, &out))
            } else {
                Ok(Land::MainChanged)
            };
        }
    }
    git_ok(wt, &os_args(&["update-ref", BASE_REF, &merged])).await?;
    Ok(if files.is_empty() {
        Land::Nothing
    } else {
        Land::Landed { files }
    })
}

/// Merges `wt`'s work into `main`'s working tree without committing, or reports nothing,
/// leftover conflict markers, conflicts or a main folder that changed underneath the landing.
pub async fn land(main: &Path, wt: &Path) -> Result<Land, WorktreeError> {
    let lock = repo_lock(&common_dir(main).await?);
    let _guard = lock.lock().await;
    land_locked(main, wt, || {}).await
}

async fn remove_inner(main: &Path, wt: &Path) -> Result<(), WorktreeError> {
    let path = absolute_main(wt)?;
    let exists = path.exists();
    if exists && unlanded_inner(&path).await? {
        return Err(WorktreeError::Unlanded(path));
    }
    let mut args = os_args(&["worktree", "remove", "--force"]);
    args.push(path.as_os_str().to_os_string());
    let out = run_git(main, &args, None).await?;
    // Without the folder git may have no entry left either: then it is already removed.
    if exists && !out.status.success() {
        return Err(output_error(main, &args, &out));
    }
    Ok(())
}

/// Removes `wt`, ignored files included, only when nothing in it is unlanded. Does nothing when it
/// is already gone.
pub async fn remove(main: &Path, wt: &Path) -> Result<(), WorktreeError> {
    let lock = repo_lock(&common_dir(main).await?);
    let _guard = lock.lock().await;
    remove_inner(main, wt).await
}

/// Removes an orphan worktree when no workspace is known, finding its repo from the worktree
/// itself (`--git-common-dir`). A folder with no Xade base ref, or no repo, fails and stays.
pub async fn remove_orphan(wt: &Path) -> Result<(), WorktreeError> {
    let wt = absolute_main(wt)?;
    if !wt.exists() {
        return Ok(());
    }
    if !wt.join(".git").exists() {
        return Err(WorktreeError::NotARepo(wt));
    }
    let common = common_dir(&wt).await?;
    let lock = repo_lock(&common);
    let _guard = lock.lock().await;
    if unlanded_inner(&wt).await? {
        return Err(WorktreeError::Unlanded(wt));
    }
    let mut args = os_args(&["worktree", "remove", "--force"]);
    args.push(wt.as_os_str().to_os_string());
    // Not from inside the folder: Windows cannot delete a process's own folder.
    git_ok(&common, &args).await?;
    Ok(())
}

/// Disk space used by `path`, summing nested files without following symlinks; missing or
/// unreadable entries count as 0.
pub fn size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        return 0;
    }
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| size(&entry.path()))
        .fold(0u64, u64::saturating_add)
}

/// The folder inside the worktree at `worktree_root` matching `workspace`, which may be a
/// subfolder of the main repository.
pub async fn working_dir(worktree_root: &Path, workspace: &Path) -> Result<PathBuf, WorktreeError> {
    let root = top_level(workspace).await?;
    let workspace = std::fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let root = std::fs::canonicalize(&root).unwrap_or(root);
    let relative = workspace.strip_prefix(&root).unwrap_or(Path::new(""));
    Ok(if relative.as_os_str().is_empty() {
        worktree_root.to_path_buf()
    } else {
        worktree_root.join(relative)
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::process::Stdio;

    fn git_output(dir: &Path, args: &[&str]) -> Output {
        std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=Xade",
                "-c",
                "user.email=xade@localhost",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .unwrap()
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = git_output(dir, args);
        assert!(
            out.status.success(),
            "git {args:?} in {}: {}",
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn repo_bytes(files: &[(&str, &[u8])]) -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q"]);
        for (name, data) in files {
            let path = root.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, data).unwrap();
        }
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-qm", "init"]);
        (tmp, root)
    }

    fn repo(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
        let bytes: Vec<(&str, &[u8])> = files.iter().map(|(n, t)| (*n, t.as_bytes())).collect();
        repo_bytes(&bytes)
    }

    fn worktree(tmp: &tempfile::TempDir, name: &str) -> PathBuf {
        tmp.path().canonicalize().unwrap().join(name)
    }

    fn write(path: &Path, text: &str) {
        std::fs::write(path, text).unwrap();
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    fn status(dir: &Path) -> String {
        git(dir, &["status", "--porcelain=v2", "--untracked-files=all"])
    }

    fn landed(result: Land) -> Vec<LandedFile> {
        match result {
            Land::Landed { files } => files,
            other => panic!("not landed: {other:?}"),
        }
    }

    fn has_file(files: &[LandedFile], status: char, path: &str) -> bool {
        files.iter().any(|f| f.status == status && f.path == path)
    }

    #[tokio::test]
    async fn create_preserves_main_and_copies_staged_unstaged_and_untracked_not_ignored() {
        let (tmp, main) = repo(&[(".gitignore", "ignored.txt\n"), ("base.txt", "base\n")]);
        write(&main.join("base.txt"), "base\nunstaged\n");
        write(&main.join("staged.txt"), "staged\n");
        git(&main, &["add", "staged.txt"]);
        write(&main.join("untracked.txt"), "untracked\n");
        write(&main.join("ignored.txt"), "ignored\n");

        let head_before = git(&main, &["rev-parse", "HEAD"]);
        let index_before = std::fs::read(main.join(".git/index")).unwrap();
        let status_before = status(&main);
        let wt = worktree(&tmp, "wt");

        create(&main, &wt).await.unwrap();

        assert_eq!(git(&main, &["rev-parse", "HEAD"]), head_before);
        assert_eq!(
            std::fs::read(main.join(".git/index")).unwrap(),
            index_before
        );
        assert_eq!(status(&main), status_before);
        assert_eq!(read(&wt.join("base.txt")), "base\nunstaged\n");
        assert_eq!(read(&wt.join("staged.txt")), "staged\n");
        assert_eq!(read(&wt.join("untracked.txt")), "untracked\n");
        assert!(!wt.join("ignored.txt").exists());
        assert!(!unlanded(&wt).await.unwrap());
        assert_eq!(working_dir(&wt, &main).await.unwrap(), wt);
        assert_eq!(land(&main, &wt).await.unwrap(), Land::Nothing);
    }

    #[tokio::test]
    async fn refresh_brings_main_changes_and_keeps_ignored_files() {
        let (tmp, main) = repo(&[(".gitignore", "ignored.log\n"), ("a.txt", "one\n")]);
        let wt = worktree(&tmp, "wt");
        create(&main, &wt).await.unwrap();
        write(&wt.join("ignored.log"), "keep\n");
        write(&main.join("a.txt"), "main update\n");
        write(&main.join("main-new.txt"), "new\n");

        refresh(&main, &wt).await.unwrap();

        assert_eq!(read(&wt.join("a.txt")), "main update\n");
        assert_eq!(read(&wt.join("main-new.txt")), "new\n");
        assert_eq!(read(&wt.join("ignored.log")), "keep\n");
        assert!(!unlanded(&wt).await.unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failing_hooks_do_not_break_create_or_land() {
        use std::os::unix::fs::PermissionsExt;
        let (tmp, main) = repo(&[("a.txt", "one\n")]);
        let hooks = main.join(".git/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        for hook in ["post-checkout", "pre-commit", "pre-merge-commit"] {
            let path = hooks.join(hook);
            std::fs::write(&path, "#!/bin/sh\nexit 1\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let wt = worktree(&tmp, "wt");
        create(&main, &wt).await.unwrap();
        write(&wt.join("a.txt"), "two\n");
        let files = landed(land(&main, &wt).await.unwrap());
        assert!(has_file(&files, 'M', "a.txt"), "{files:?}");
        assert_eq!(read(&main.join("a.txt")), "two\n");
    }

    #[tokio::test]
    async fn builder_branch_commits_and_more_edits_survive_refresh_and_land() {
        let (tmp, main) = repo(&[("a.txt", "one\n")]);
        let wt = worktree(&tmp, "wt");
        create(&main, &wt).await.unwrap();
        write(&wt.join("a.txt"), "two\n");
        git(&wt, &["checkout", "-q", "-b", "builder"]);
        git(&wt, &["add", "a.txt"]);
        git(&wt, &["commit", "-qm", "builder work"]);
        let branch = git(&wt, &["rev-parse", "builder"]);
        write(&wt.join("a.txt"), "two\nmore\n");
        write(&wt.join("new.txt"), "new\n");

        assert!(unlanded(&wt).await.unwrap());
        refresh(&main, &wt).await.unwrap();
        assert!(unlanded(&wt).await.unwrap());
        assert_eq!(read(&wt.join("a.txt")), "two\nmore\n");
        assert_eq!(read(&wt.join("new.txt")), "new\n");
        assert_eq!(git(&wt, &["rev-parse", "builder"]), branch);

        let files = landed(land(&main, &wt).await.unwrap());
        assert!(has_file(&files, 'M', "a.txt"), "{files:?}");
        assert!(has_file(&files, 'A', "new.txt"), "{files:?}");
        assert_eq!(read(&main.join("a.txt")), "two\nmore\n");
        assert_eq!(read(&main.join("new.txt")), "new\n");
        assert_eq!(git(&wt, &["rev-parse", "builder"]), branch);
        assert!(!unlanded(&wt).await.unwrap());
    }

    #[tokio::test]
    async fn land_applies_edits_new_delete_and_binary_alongside_dirty_main_without_committing() {
        let binary = b"\x00\x01\x02base";
        let (tmp, main) = repo_bytes(&[
            ("edit.txt", b"line1\nline2\nline3\nline4\n"),
            ("delete.txt", b"bye\n"),
            ("binary.bin", binary),
        ]);
        let initial_head = git(&main, &["rev-parse", "HEAD"]);
        let wt = worktree(&tmp, "wt");
        create(&main, &wt).await.unwrap();

        write(&wt.join("edit.txt"), "builder line1\nline2\nline3\nline4\n");
        write(&wt.join("new.txt"), "new\n");
        std::fs::remove_file(wt.join("delete.txt")).unwrap();
        let new_binary = b"\x00\xff\x00builder\x00";
        std::fs::write(wt.join("binary.bin"), new_binary).unwrap();
        write(&main.join("edit.txt"), "line1\nline2\nline3\nmain line4\n");

        let files = landed(land(&main, &wt).await.unwrap());
        assert!(has_file(&files, 'M', "edit.txt"), "{files:?}");
        assert!(has_file(&files, 'A', "new.txt"), "{files:?}");
        assert!(has_file(&files, 'D', "delete.txt"), "{files:?}");
        assert!(has_file(&files, 'M', "binary.bin"), "{files:?}");
        assert_eq!(
            read(&main.join("edit.txt")),
            "builder line1\nline2\nline3\nmain line4\n"
        );
        assert_eq!(read(&main.join("new.txt")), "new\n");
        assert!(!main.join("delete.txt").exists());
        assert_eq!(std::fs::read(main.join("binary.bin")).unwrap(), new_binary);
        assert_eq!(git(&main, &["rev-parse", "HEAD"]), initial_head);
        assert_eq!(git(&main, &["rev-list", "--count", "HEAD"]), "1");
    }

    #[tokio::test]
    async fn conflict_keeps_main_unchanged_refuses_markers_and_lands_after_fix() {
        let (tmp, main) = repo(&[("shared.txt", "base\n")]);
        let head = git(&main, &["rev-parse", "HEAD"]);
        let wt = worktree(&tmp, "wt");
        create(&main, &wt).await.unwrap();
        write(&wt.join("shared.txt"), "builder\n");
        write(&main.join("shared.txt"), "main\n");
        let status_before = status(&main);

        let first = land(&main, &wt).await.unwrap();
        assert_eq!(
            first,
            Land::Conflict {
                files: vec!["shared.txt".into()]
            }
        );
        assert_eq!(read(&main.join("shared.txt")), "main\n");
        assert_eq!(status(&main), status_before);
        assert_eq!(git(&main, &["rev-parse", "HEAD"]), head);
        let marked = read(&wt.join("shared.txt"));
        assert!(marked.contains("<<<<<<<"), "{marked}");
        assert!(marked.contains("======="), "{marked}");
        assert!(marked.contains(">>>>>>>"), "{marked}");
        assert!(unlanded(&wt).await.unwrap());

        let second = land(&main, &wt).await.unwrap();
        assert_eq!(
            second,
            Land::Conflict {
                files: vec!["shared.txt".into()]
            }
        );
        assert_eq!(read(&main.join("shared.txt")), "main\n");
        assert_eq!(status(&main), status_before);
        assert_eq!(read(&wt.join("shared.txt")), marked);

        write(&wt.join("shared.txt"), "fixed\n");
        let files = landed(land(&main, &wt).await.unwrap());
        assert!(has_file(&files, 'M', "shared.txt"), "{files:?}");
        assert_eq!(read(&main.join("shared.txt")), "fixed\n");
        assert_eq!(git(&main, &["rev-parse", "HEAD"]), head);
        assert!(!unlanded(&wt).await.unwrap());
    }

    #[tokio::test]
    async fn main_changed_during_landing_applies_nothing_and_retries_cleanly() {
        let original = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n";
        let (tmp, main) = repo(&[("f.txt", original)]);
        let wt = worktree(&tmp, "wt");
        create(&main, &wt).await.unwrap();
        write(
            &wt.join("f.txt"),
            "ONE\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n",
        );
        let main_file = main.join("f.txt");

        let result = land_locked(&main, &wt, || {
            write(
                &main_file,
                "one\ntwo\nthree\nFOUR\nfive\nsix\nseven\neight\n",
            );
        })
        .await
        .unwrap();
        assert_eq!(result, Land::MainChanged);
        assert_eq!(
            read(&main_file),
            "one\ntwo\nthree\nFOUR\nfive\nsix\nseven\neight\n"
        );
        assert_eq!(
            read(&wt.join("f.txt")),
            "ONE\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n"
        );
        assert!(unlanded(&wt).await.unwrap());

        let files = landed(land(&main, &wt).await.unwrap());
        assert!(has_file(&files, 'M', "f.txt"), "{files:?}");
        assert_eq!(
            read(&main_file),
            "ONE\ntwo\nthree\nFOUR\nfive\nsix\nseven\neight\n"
        );
        assert!(!unlanded(&wt).await.unwrap());
    }

    #[tokio::test]
    async fn repo_with_no_commits_creates_worktree_and_lands() {
        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().canonicalize().unwrap().join("repo");
        std::fs::create_dir_all(&main).unwrap();
        git(&main, &["init", "-q"]);
        write(&main.join("first.txt"), "hello\n");
        let wt = worktree(&tmp, "wt");

        create(&main, &wt).await.unwrap();
        assert_eq!(read(&wt.join("first.txt")), "hello\n");
        write(&wt.join("first.txt"), "changed\n");
        write(&wt.join("second.txt"), "two\n");
        let files = landed(land(&main, &wt).await.unwrap());
        assert!(has_file(&files, 'M', "first.txt"), "{files:?}");
        assert!(has_file(&files, 'A', "second.txt"), "{files:?}");
        assert_eq!(read(&main.join("first.txt")), "changed\n");
        assert_eq!(read(&main.join("second.txt")), "two\n");
        assert!(!git_output(&main, &["rev-parse", "--verify", "HEAD"])
            .status
            .success());
        assert!(!unlanded(&wt).await.unwrap());
    }

    #[tokio::test]
    async fn workspace_subfolder_uses_matching_worktree_folder_and_lands_outside_changes() {
        let (tmp, root) = repo(&[("root.txt", "root\n"), ("sub/inside.txt", "inside\n")]);
        let sub = root.join("sub");
        let wt = worktree(&tmp, "wt");
        create(&sub, &wt).await.unwrap();
        let sub_wt = working_dir(&wt, &sub).await.unwrap();
        assert_eq!(sub_wt, wt.join("sub"));
        assert_eq!(read(&sub_wt.join("inside.txt")), "inside\n");
        assert_eq!(read(&wt.join("root.txt")), "root\n");

        write(&wt.join("root.txt"), "root builder\n");
        write(&sub_wt.join("inside.txt"), "inside builder\n");
        write(&wt.join("root-new.txt"), "new outside\n");
        let files = landed(land(&sub, &wt).await.unwrap());
        assert!(has_file(&files, 'M', "root.txt"), "{files:?}");
        assert!(has_file(&files, 'M', "sub/inside.txt"), "{files:?}");
        assert!(has_file(&files, 'A', "root-new.txt"), "{files:?}");
        assert_eq!(read(&root.join("root.txt")), "root builder\n");
        assert_eq!(read(&root.join("sub/inside.txt")), "inside builder\n");
        assert_eq!(read(&root.join("root-new.txt")), "new outside\n");
    }

    #[tokio::test]
    async fn a_worktree_folder_deleted_by_hand_can_be_created_again_at_the_same_path() {
        let (tmp, main) = repo(&[("a.txt", "a\n")]);
        let wt = worktree(&tmp, "wt");
        create(&main, &wt).await.unwrap();
        write(&wt.join("work.txt"), "kept?\n");
        std::fs::remove_dir_all(&wt).unwrap();
        assert!(!wt.exists());

        create(&main, &wt).await.unwrap();
        assert_eq!(read(&wt.join("a.txt")), "a\n");
        assert!(!wt.join("work.txt").exists());
        assert!(!unlanded(&wt).await.unwrap());
    }

    #[tokio::test]
    async fn remove_refuses_unlanded_work_and_removes_clean_worktrees() {
        let (tmp, main) = repo(&[("a.txt", "a\n")]);
        let wt = worktree(&tmp, "wt");
        create(&main, &wt).await.unwrap();
        write(&wt.join("a.txt"), "builder\n");
        let err = remove(&main, &wt).await.unwrap_err();
        assert!(matches!(err, WorktreeError::Unlanded(_)), "{err:?}");
        assert!(wt.exists());
        assert_eq!(read(&wt.join("a.txt")), "builder\n");

        land(&main, &wt).await.unwrap();
        remove(&main, &wt).await.unwrap();
        assert!(!wt.exists());
    }

    #[tokio::test]
    async fn an_edit_in_the_same_second_as_a_refresh_is_not_missed() {
        let (tmp, main) = repo(&[("a.txt", "1\n")]);
        let wt = worktree(&tmp, "wt");
        create(&main, &wt).await.unwrap();
        for text in ["2\n", "3\n"] {
            // Same size, right after git wrote the index, and read a second later.
            write(&wt.join("a.txt"), text);
            tokio::time::sleep(Duration::from_millis(1100)).await;
            assert!(unlanded(&wt).await.unwrap(), "missed {text:?}");
            refresh(&main, &wt).await.unwrap();
            assert_eq!(read(&wt.join("a.txt")), text);
            assert!(has_file(
                &landed(land(&main, &wt).await.unwrap()),
                'M',
                "a.txt"
            ));
            assert_eq!(read(&main.join("a.txt")), text);
        }
    }

    #[tokio::test]
    async fn a_merge_that_fails_without_conflicts_never_undoes_the_main_folder() {
        let (tmp, main) = repo(&[("a.txt", "1\n2\n3\n4\n5\n"), ("b.txt", "b\n")]);
        let wt = worktree(&tmp, "wt");
        create(&main, &wt).await.unwrap();
        write(&main.join("b.txt"), "the user's edit\n");
        write(&wt.join("a.txt"), "one\n2\n3\n4\n5\n");
        // A setting no flag covers makes git refuse the merge itself.
        git(&main, &["config", "merge.renames", "nonsense"]);
        git(&main, &["config", "merge.conflictStyle", "nonsense"]);

        let failed = land(&main, &wt).await;
        assert!(
            matches!(failed, Err(WorktreeError::Git { .. })),
            "{failed:?}"
        );
        assert_eq!(read(&wt.join("a.txt")), "one\n2\n3\n4\n5\n");

        git(&main, &["config", "--unset", "merge.renames"]);
        git(&main, &["config", "--unset", "merge.conflictStyle"]);
        landed(land(&main, &wt).await.unwrap());
        assert_eq!(read(&main.join("b.txt")), "the user's edit\n");
        assert_eq!(read(&main.join("a.txt")), "one\n2\n3\n4\n5\n");
    }

    #[tokio::test]
    async fn the_users_git_settings_do_not_change_a_landing() {
        let (tmp, main) = repo(&[("a.txt", "a\n")]);
        for (key, value) in [
            ("diff.noprefix", "true"),
            ("diff.external", "false"),
            ("color.ui", "always"),
            ("merge.verifySignatures", "true"),
            ("merge.ff", "only"),
            ("rerere.enabled", "true"),
            ("core.quotePath", "true"),
        ] {
            git(&main, &["config", key, value]);
        }
        let wt = worktree(&tmp, "wt");
        create(&main, &wt).await.unwrap();
        write(&main.join("main.txt"), "main\n");
        std::fs::create_dir(wt.join("dir")).unwrap();
        write(&wt.join("dir/año nuevo.txt"), "new\n");
        std::fs::rename(wt.join("a.txt"), wt.join("b.txt")).unwrap();

        let files = landed(land(&main, &wt).await.unwrap());

        assert_eq!(files.len(), 3, "{files:?}");
        assert!(has_file(&files, 'A', "dir/año nuevo.txt"), "{files:?}");
        assert!(has_file(&files, 'D', "a.txt"), "{files:?}");
        assert!(has_file(&files, 'A', "b.txt"), "{files:?}");
        assert_eq!(read(&main.join("dir/año nuevo.txt")), "new\n");
        assert_eq!(read(&main.join("main.txt")), "main\n");
        assert!(!main.join("a.txt").exists());
    }

    #[tokio::test]
    async fn an_underlined_heading_is_not_a_conflict_marker() {
        let (tmp, main) = repo(&[("a.txt", "a\n")]);
        let wt = worktree(&tmp, "wt");
        create(&main, &wt).await.unwrap();
        write(&wt.join("guide.md"), "Install\n=======\n");
        assert!(has_file(
            &landed(land(&main, &wt).await.unwrap()),
            'A',
            "guide.md"
        ));
    }

    #[tokio::test]
    async fn work_the_main_folder_already_has_lands_as_nothing() {
        let (tmp, main) = repo(&[("a.txt", "a\n")]);
        let wt = worktree(&tmp, "wt");
        create(&main, &wt).await.unwrap();
        write(&wt.join("a.txt"), "same\n");
        write(&main.join("a.txt"), "same\n");
        assert_eq!(land(&main, &wt).await.unwrap(), Land::Nothing);
        assert!(!unlanded(&wt).await.unwrap());
    }

    #[tokio::test]
    async fn a_file_in_the_way_is_an_error_and_nothing_is_lost() {
        let (tmp, main) = repo(&[(".gitignore", "*.log\n")]);
        let wt = worktree(&tmp, "wt");
        create(&main, &wt).await.unwrap();
        write(&main.join("out.log"), "the user's\n");
        write(&wt.join("out.log"), "the builder's\n");
        git(&wt, &["add", "-f", "out.log"]);

        let failed = land(&main, &wt).await;
        assert!(
            matches!(failed, Err(WorktreeError::Git { .. })),
            "{failed:?}"
        );
        assert_eq!(read(&main.join("out.log")), "the user's\n");
        assert_eq!(read(&wt.join("out.log")), "the builder's\n");
        assert!(unlanded(&wt).await.unwrap());
    }

    #[tokio::test]
    async fn the_users_own_missing_worktrees_are_left_alone() {
        let (tmp, main) = repo(&[("a.txt", "a\n")]);
        let theirs = worktree(&tmp, "theirs");
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                theirs.to_str().unwrap(),
            ],
        );
        // As when it lives on a drive that is not connected.
        std::fs::rename(&theirs, worktree(&tmp, "away")).unwrap();
        let wt = worktree(&tmp, "wt");
        create(&main, &wt).await.unwrap();
        std::fs::remove_dir_all(&wt).unwrap();
        create(&main, &wt).await.unwrap();
        std::fs::remove_dir_all(&wt).unwrap();
        remove(&main, &wt).await.unwrap();
        remove(&main, &wt).await.unwrap();
        let list = git(&main, &["worktree", "list", "--porcelain"]);
        assert!(list.contains("/theirs"), "{list}");
        assert!(!list.contains("/wt"), "{list}");
    }

    #[test]
    fn size_sums_nested_files_without_following_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("tree");
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("one"), vec![0u8; 10]).unwrap();
        std::fs::write(root.join("a/b/two"), vec![0u8; 25]).unwrap();
        assert_eq!(size(&root), 35);
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("big"), vec![0u8; 1000]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        #[cfg(unix)]
        assert_eq!(size(&root), 35);
        assert_eq!(size(&tmp.path().join("missing")), 0);
    }
}
