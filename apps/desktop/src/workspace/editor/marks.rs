//! Lines changed since the last commit, marked beside the line numbers. Git and the diff run off
//! the UI thread; `ChangeMarks` only records what they gave back and says what to run next.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use similar::{Algorithm, DiffOp};

use crate::workspace::git::changes::{git_line, is_media, read_blob};

/// A file larger than this at HEAD shows no marks.
pub const MAX_BASE_BYTES: u64 = 2 * 1024 * 1024;
/// Typing is compared with HEAD this long after the last keystroke.
pub const DEBOUNCE: Duration = Duration::from_millis(250);
/// One comparison may take this long; past it the file shows no marks.
pub const DIFF_BUDGET: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkKind {
    Added,
    Modified,
    /// Lines removed between two lines that remain.
    Deleted,
}

/// 0-based lines `start..end` of the text. A `Deleted` mark is empty and sits on the top edge of
/// line `start`; at the line count it sits below the last line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineMark {
    pub start: usize,
    pub end: usize,
    pub kind: MarkKind,
}

/// The file as committed at HEAD, as one load found it.
#[derive(Debug, Default)]
pub struct HeadBase {
    /// The repo around the file, inside its workspace.
    pub repo: Option<PathBuf>,
    /// The commit read; `None` before the first commit.
    pub oid: Option<String>,
    /// `None` when there is nothing to compare with: not in HEAD (new or untracked), binary,
    /// too large, not a repo, git missing.
    pub text: Option<Arc<str>>,
}

/// Reads `path` as committed at HEAD in the nearest repo around it, never above `stop_at` (its
/// workspace root; a file outside every workspace gets no marks). Spawns git: off the UI thread.
pub async fn load_base(path: PathBuf, stop_at: Option<PathBuf>) -> HeadBase {
    let Some(stop_at) = stop_at.filter(|_| !is_media(&path)) else {
        return HeadBase::default();
    };
    let Some(dir) = path.parent().map(Path::to_path_buf) else {
        return HeadBase::default();
    };
    let found =
        tokio::task::spawn_blocking(move || xade_runtime::git::find_repo_root(&dir, &stop_at))
            .await;
    let Ok(Some(repo)) = found else {
        return HeadBase::default();
    };
    let Some(rel) = repo_relative(&path, &repo) else {
        return HeadBase::default();
    };
    let oid = git_line(&repo, &["rev-parse", "--verify", "--quiet", "HEAD"]).await;
    let text = match &oid {
        Some(oid) => match read_blob(&repo, oid, &rel, MAX_BASE_BYTES).await {
            Ok(text) => text.map(Arc::from),
            Err(e) => {
                tracing::debug!(error = %e, "no HEAD text for the gutter marks");
                None
            }
        },
        None => None,
    };
    HeadBase {
        repo: Some(repo),
        oid,
        text,
    }
}

/// `path` below `repo` with `/` separators, as `git show <rev>:<path>` takes it.
fn repo_relative(path: &Path, repo: &Path) -> Option<String> {
    let parts = path
        .strip_prefix(repo)
        .ok()?
        .components()
        .map(|c| c.as_os_str().to_str())
        .collect::<Option<Vec<_>>>()?;
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Lines as the gutter numbers them (split on `\n`), a CR before the newline left out, so a CRLF
/// file compares equal to the same text with LF.
fn lines(text: &str) -> Vec<&str> {
    text.split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect()
}

/// The marks for `text` against `base`, or `None` when the comparison ran past `deadline`.
pub fn line_marks(base: &str, text: &str, deadline: Instant) -> Option<Vec<LineMark>> {
    let (old, new) = (lines(base), lines(text));
    let ops = similar::capture_diff_slices_deadline(Algorithm::Myers, &old, &new, Some(deadline));
    // `similar` gives a coarser diff at its deadline rather than failing: that one is not shown.
    if Instant::now() >= deadline {
        return None;
    }
    let marks = ops
        .into_iter()
        .filter_map(|op| match op {
            DiffOp::Equal { .. } => None,
            DiffOp::Insert {
                new_index, new_len, ..
            } => Some((new_index, new_index + new_len, MarkKind::Added)),
            DiffOp::Replace {
                new_index, new_len, ..
            } => Some((new_index, new_index + new_len, MarkKind::Modified)),
            DiffOp::Delete { new_index, .. } => Some((new_index, new_index, MarkKind::Deleted)),
        })
        .map(|(start, end, kind)| LineMark { start, end, kind })
        .collect();
    Some(marks)
}

/// What the gutter should run next for one editor.
#[derive(Debug, PartialEq)]
pub enum Next {
    Nothing,
    /// Load the HEAD text again, tagged with this generation.
    LoadBase(u64),
    /// Compare the text at the editor's revision with this base, tagged with its generation.
    Diff(u64, Arc<str>),
    /// Ask again after this long (the debounce).
    Wait(Duration),
}

/// One editor's marks and the state that decides when they are worked out again.
#[derive(Default)]
pub struct ChangeMarks {
    /// The path the base was asked for; another one (open, save as, rename) loads it again.
    asked: Option<PathBuf>,
    /// HEAD moved since the base was read.
    stale: bool,
    /// Bumped by every base load, so a late answer (or a diff against an old base) drops.
    gen: u64,
    /// `None` while the load is out.
    base: Option<HeadBase>,
    marks: Vec<LineMark>,
    /// The revision `marks` were worked out for.
    marks_rev: Option<u64>,
    /// A diff is out.
    diffing: bool,
    /// The last revision seen, and when it was first seen.
    seen: Option<(u64, Instant)>,
    /// Compare without waiting for the debounce: a new base arrived.
    urgent: bool,
}

impl ChangeMarks {
    pub fn marks(&self) -> &[LineMark] {
        &self.marks
    }

    /// Nothing to mark: an untitled buffer.
    pub fn clear(&mut self) {
        if self.asked.is_some() || !self.marks.is_empty() {
            *self = Self::default();
        }
    }

    /// What to run for the text at `revision` of the file at `path`. Typing (`dirty`) waits for
    /// `DEBOUNCE` after the last edit; a text equal to the file on disk (open, save, reload) is
    /// compared at once.
    pub fn next(&mut self, path: &Path, revision: u64, dirty: bool, now: Instant) -> Next {
        if self.asked.as_deref() != Some(path) || self.stale {
            if self.asked.as_deref() != Some(path) {
                self.marks.clear();
                self.marks_rev = None;
            }
            self.asked = Some(path.to_path_buf());
            self.stale = false;
            self.gen += 1;
            self.base = None;
            self.diffing = false;
            return Next::LoadBase(self.gen);
        }
        let Some(base) = &self.base else {
            return Next::Nothing;
        };
        let Some(text) = &base.text else {
            return Next::Nothing;
        };
        if self.diffing || self.marks_rev == Some(revision) {
            return Next::Nothing;
        }
        let since = match self.seen {
            Some((rev, at)) if rev == revision => at,
            _ => {
                self.seen = Some((revision, now));
                now
            }
        };
        let waited = now.saturating_duration_since(since);
        if dirty && !self.urgent && waited < DEBOUNCE {
            return Next::Wait(DEBOUNCE - waited);
        }
        self.urgent = false;
        self.diffing = true;
        Next::Diff(self.gen, Arc::clone(text))
    }

    /// A base load of generation `gen` finished.
    pub fn base_loaded(&mut self, gen: u64, base: HeadBase) {
        if gen != self.gen || self.base.is_some() {
            return;
        }
        if base.text.is_none() {
            self.marks.clear();
            self.marks_rev = None;
        }
        self.base = Some(base);
        self.diffing = false;
        self.marks_rev = None;
        self.urgent = true;
    }

    /// A diff against the base of generation `gen` finished for the text at `revision`; `None`
    /// when it ran out of time.
    pub fn diffed(&mut self, gen: u64, revision: u64, marks: Option<Vec<LineMark>>) {
        if gen != self.gen || self.base.is_none() {
            return;
        }
        self.diffing = false;
        self.marks_rev = Some(revision);
        self.marks = marks.unwrap_or_default();
    }

    /// Git status found `repo`'s HEAD at `oid`: a base read at another commit loads again.
    pub fn head_seen(&mut self, repo: &Path, oid: Option<&str>) {
        if let Some(base) = &self.base {
            if base.repo.as_deref() == Some(repo) && base.oid.as_deref() != oid {
                self.stale = true;
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn marks(base: &str, text: &str) -> Vec<LineMark> {
        line_marks(base, text, Instant::now() + Duration::from_secs(10)).unwrap()
    }

    fn mark(start: usize, end: usize, kind: MarkKind) -> LineMark {
        LineMark { start, end, kind }
    }

    #[test]
    fn no_change_has_no_marks() {
        assert!(marks("a\nb\nc\n", "a\nb\nc\n").is_empty());
        assert!(marks("", "").is_empty());
    }

    #[test]
    fn an_added_block_is_marked_over_its_lines() {
        let got = marks("a\nb\n", "a\nx\ny\nb\n");
        assert_eq!(got, vec![mark(1, 3, MarkKind::Added)]);
    }

    #[test]
    fn a_modified_block_is_marked_over_its_new_lines() {
        let got = marks("a\nb\nc\nd\n", "a\nB\nC\nd\n");
        assert_eq!(got, vec![mark(1, 3, MarkKind::Modified)]);
    }

    #[test]
    fn deletions_sit_on_the_boundary_at_the_top_middle_and_end() {
        assert_eq!(
            marks("x\na\nb", "a\nb"),
            vec![mark(0, 0, MarkKind::Deleted)]
        );
        assert_eq!(
            marks("a\nx\nb", "a\nb"),
            vec![mark(1, 1, MarkKind::Deleted)]
        );
        // Below the last line: the boundary is the line count.
        assert_eq!(
            marks("a\nb\nx", "a\nb"),
            vec![mark(2, 2, MarkKind::Deleted)]
        );
    }

    #[test]
    fn a_crlf_base_equals_the_same_text_with_lf() {
        assert!(marks("a\r\nb\r\n", "a\nb\n").is_empty());
        assert_eq!(
            marks("a\r\nb\r\n", "a\nB\n"),
            vec![mark(1, 2, MarkKind::Modified)]
        );
        // A CRLF buffer against an LF base, the other way round.
        assert!(marks("a\nb\n", "a\r\nb\r\n").is_empty());
    }

    #[test]
    fn a_comparison_past_its_deadline_has_no_marks() {
        assert_eq!(line_marks("a\nb\n", "a\nc\n", Instant::now()), None);
    }

    fn base(text: Option<&str>) -> HeadBase {
        HeadBase {
            repo: Some(PathBuf::from("/r")),
            oid: Some("1".into()),
            text: text.map(Arc::from),
        }
    }

    #[test]
    fn the_base_loads_once_per_path_and_again_when_head_moves() {
        let (mut m, now, path) = (ChangeMarks::default(), Instant::now(), Path::new("/r/a"));
        assert_eq!(m.next(path, 1, false, now), Next::LoadBase(1));
        assert_eq!(m.next(path, 1, false, now), Next::Nothing, "still loading");
        m.base_loaded(1, base(Some("a\n")));
        assert!(matches!(m.next(path, 1, false, now), Next::Diff(1, _)));
        m.diffed(1, 1, Some(vec![mark(0, 1, MarkKind::Modified)]));
        assert_eq!(m.next(path, 1, false, now), Next::Nothing);
        // The same commit, or another repo, changes nothing.
        m.head_seen(Path::new("/r"), Some("1"));
        m.head_seen(Path::new("/other"), Some("2"));
        assert_eq!(m.next(path, 1, false, now), Next::Nothing);
        m.head_seen(Path::new("/r"), Some("2"));
        assert_eq!(m.next(path, 1, false, now), Next::LoadBase(2));
        // The marks stay until the new base answers; an answer of the old load drops.
        assert_eq!(m.marks().len(), 1);
        m.base_loaded(1, base(Some("x\n")));
        assert_eq!(m.next(path, 1, false, now), Next::Nothing);
        // Another path starts over.
        assert_eq!(m.next(Path::new("/r/b"), 1, false, now), Next::LoadBase(3));
        assert!(m.marks().is_empty());
    }

    #[test]
    fn typing_waits_for_the_debounce_and_a_clean_text_does_not() {
        let (mut m, t0, path) = (ChangeMarks::default(), Instant::now(), Path::new("/r/a"));
        m.next(path, 1, false, t0);
        m.base_loaded(1, base(Some("a\n")));
        assert!(matches!(m.next(path, 1, false, t0), Next::Diff(..)));
        m.diffed(1, 1, Some(Vec::new()));
        // An edit waits, and waits again after another one.
        assert_eq!(m.next(path, 2, true, t0), Next::Wait(DEBOUNCE));
        let t1 = t0 + Duration::from_millis(100);
        assert_eq!(m.next(path, 3, true, t1), Next::Wait(DEBOUNCE));
        let t2 = t1 + Duration::from_millis(100);
        assert_eq!(
            m.next(path, 3, true, t2),
            Next::Wait(DEBOUNCE - Duration::from_millis(100))
        );
        assert!(matches!(
            m.next(path, 3, true, t1 + DEBOUNCE),
            Next::Diff(..)
        ));
        // One diff at a time.
        assert_eq!(m.next(path, 4, true, t1 + DEBOUNCE * 2), Next::Nothing);
        // A late answer for an older revision is shown, and the newer one is compared next.
        m.diffed(1, 3, Some(Vec::new()));
        // A save or reload (not dirty) is compared at once.
        assert!(matches!(
            m.next(path, 4, false, t1 + DEBOUNCE * 2),
            Next::Diff(..)
        ));
    }

    #[test]
    fn no_base_text_means_no_marks_and_no_diff() {
        let (mut m, now, path) = (ChangeMarks::default(), Instant::now(), Path::new("/r/a"));
        m.next(path, 1, false, now);
        m.base_loaded(1, base(None));
        assert_eq!(m.next(path, 1, false, now), Next::Nothing);
        assert!(m.marks().is_empty());
    }

    /// Runs `git` in `dir`; panics when it fails.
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
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok, "git {args:?}");
    }

    /// A committed text file has a base; new, binary and too large files, a file outside any
    /// workspace and a folder that is no repo have none.
    #[test]
    fn only_a_committed_text_file_has_a_base() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let (plain, repo) = (tmp.path().join("plain"), tmp.path().join("repo"));
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::write(plain.join("p.txt"), "p\n").unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        git(&repo, &["init", "-q"]);
        std::fs::write(repo.join("src/a.txt"), "one\r\ntwo\r\n").unwrap();
        std::fs::write(repo.join("bin.dat"), b"a\0b").unwrap();
        let big = "x".repeat(MAX_BASE_BYTES as usize + 1);
        std::fs::write(repo.join("big.txt"), &big).unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        std::fs::write(repo.join("new.txt"), "new\n").unwrap();
        let load = |file: PathBuf, root: Option<&Path>| {
            rt.block_on(load_base(file, root.map(Path::to_path_buf)))
        };
        let root = Some(tmp.path());

        let a = load(repo.join("src/a.txt"), root);
        assert_eq!(a.text.as_deref(), Some("one\r\ntwo\r\n"));
        assert_eq!(a.repo.as_deref(), Some(repo.as_path()));
        assert!(a.oid.is_some_and(|o| o.len() >= 40));
        for name in ["new.txt", "bin.dat", "big.txt"] {
            let b = load(repo.join(name), root);
            assert!(b.text.is_none(), "{name} has a base");
            assert!(b.oid.is_some(), "{name}: HEAD is still known");
        }
        assert!(load(repo.join("src/a.txt"), None).text.is_none());
        let p = load(plain.join("p.txt"), Some(plain.as_path()));
        assert!(p.repo.is_none() && p.text.is_none());
    }
}
