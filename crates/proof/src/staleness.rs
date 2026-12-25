//! Freshness of observed check passes against workspace edits.

use std::path::{Path, PathBuf};

use time::OffsetDateTime;

use crate::resolve::{CheckRow, CheckStatus};
use crate::tree_print::TreePrint;

impl CheckRow {
    /// Applies the freshness rule: a different tree print, or a restored session without a
    /// matching print, is out of date; an edit after the check is out of date unless a matching
    /// print was started at or after that edit. No print either side leaves 2.8 behavior.
    pub fn shown_status(
        &self,
        workspace_last_edit: Option<LastEdit>,
        app_started_at: OffsetDateTime,
    ) -> CheckStatus {
        if matches!(
            self.status,
            CheckStatus::Passed | CheckStatus::PassedReported
        ) {
            if let Some(at) = self.started_at {
                let now_print = workspace_last_edit.and_then(|edit| edit.tree);
                let same = match (self.tree, now_print) {
                    (Some(a), Some((b, _))) => Some(a == b),
                    _ => None,
                };
                let tree_at = now_print.map(|(_, at)| at);
                let proven = |t: OffsetDateTime| {
                    same == Some(true) && tree_at.is_some_and(|started| started >= t)
                };
                let files_changed = workspace_last_edit
                    .and_then(|edit| edit.files)
                    .is_some_and(|t| t > at && !proven(t));
                let locks_changed = workspace_last_edit
                    .and_then(|edit| edit.locks)
                    .is_some_and(|t| t > self.ended_at.unwrap_or(at) && !proven(t));
                let out_of_date = files_changed
                    || locks_changed
                    || same == Some(false)
                    || (at < app_started_at && same != Some(true));
                if out_of_date {
                    return CheckStatus::OutOfDate;
                }
            }
        }
        self.status
    }
}

/// The nearest existing ancestor directory's mtime, clamped to `arrival`; `arrival` when no
/// ancestor can be stat'd. Deleting a file or directory updates its parent's mtime.
pub(crate) fn ancestor_edit_time(path: &Path, arrival: OffsetDateTime) -> OffsetDateTime {
    let mut ancestor = path.parent();
    while let Some(dir) = ancestor {
        if let Ok(m) = std::fs::metadata(dir) {
            if let Ok(modified) = m.modified() {
                return OffsetDateTime::from(modified).min(arrival);
            }
        }
        ancestor = dir.parent();
    }
    arrival
}

/// A workspace's newest edits; lockfiles apart, because running a check may rewrite them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LastEdit {
    pub files: Option<OffsetDateTime>,
    pub locks: Option<OffsetDateTime>,
    /// The latest known tree print of the root and when its print started.
    pub tree: Option<(TreePrint, OffsetDateTime)>,
}

impl LastEdit {
    pub fn newest(&self) -> Option<OffsetDateTime> {
        later(self.files, self.locks)
    }

    pub fn merge(self, other: Self) -> Self {
        Self {
            files: later(self.files, other.files),
            locks: later(self.locks, other.locks),
            tree: match (self.tree, other.tree) {
                (Some(a), Some(b)) if b.1 > a.1 => Some(b),
                (Some(a), _) => Some(a),
                (None, b) => b,
            },
        }
    }
}

pub(crate) fn later(
    a: Option<OffsetDateTime>,
    b: Option<OffsetDateTime>,
) -> Option<OffsetDateTime> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

pub(crate) fn is_lockfile(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|name| name.to_str()),
        Some(
            "Cargo.lock"
                | "package-lock.json"
                | "npm-shrinkwrap.json"
                | "pnpm-lock.yaml"
                | "yarn.lock"
                | "bun.lock"
                | "bun.lockb"
                | "deno.lock"
                | "uv.lock"
                | "poetry.lock"
                | "Gemfile.lock"
                | "composer.lock"
                | "mix.lock"
                | "go.sum"
        )
    )
}

/// `(path, deleted)` pairs of a finished turn's files. Non-deleted files use their newest mtime;
/// a deleted file or one removed since uses its nearest existing ancestor's mtime, clamped to
/// `arrival` (falling back to `arrival` when no ancestor can be stat'd). Existing lockfiles go
/// to `locks`; everything else goes to `files`.
pub fn newest_edit_time(files: &[(PathBuf, bool)], arrival: OffsetDateTime) -> LastEdit {
    if files.is_empty() {
        return LastEdit {
            files: Some(arrival),
            locks: None,
            tree: None,
        };
    }
    let mut out = LastEdit::default();
    for (path, deleted) in files {
        if !*deleted {
            if let Ok(modified) = std::fs::metadata(path).and_then(|m| m.modified()) {
                let at = OffsetDateTime::from(modified);
                if is_lockfile(path) {
                    out.locks = later(out.locks, Some(at));
                } else {
                    out.files = later(out.files, Some(at));
                }
                continue;
            }
        }
        out.files = later(out.files, Some(ancestor_edit_time(path, arrival)));
    }
    out
}
