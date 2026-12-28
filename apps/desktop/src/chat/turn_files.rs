//! Rewind plans for the files a turn changed. The shared snapshot and change detection live in
//! `xade-runtime::turn_files`; this keeps the rewind plan and its disk application.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub use xade_runtime::turn_files::{
    count, read_state, since_owned, snapshot, FileState, Snapshot, TurnChanges, TurnFile,
};

/// What a rewind does to one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RewindAction {
    /// Write the earlier text back.
    Restore,
    /// A file the turns created.
    Delete,
    /// A file the turns deleted.
    Recreate,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindEntry {
    pub path: PathBuf,
    pub action: RewindAction,
    /// What the file holds after the rewind.
    pub target: FileState,
    /// The file changed outside these turns (an editor, another session): it is overwritten too.
    pub external_edit: bool,
}

/// Everything a rewind touches; any other file in the working tree is left alone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RewindPlan {
    pub entries: Vec<RewindEntry>,
    /// Files that were binary or too big before the turns: they cannot be put back.
    pub skipped_unreadable: Vec<PathBuf>,
}

impl RewindPlan {
    pub fn external_edits(&self) -> BTreeSet<&Path> {
        self.entries
            .iter()
            .filter(|e| e.external_edit)
            .map(|e| e.path.as_path())
            .collect()
    }
}

/// What `apply_rewind` did: every file is tried, so a failure leaves the others restored.
#[derive(Debug, Default)]
pub struct RewindReport {
    pub restored: Vec<PathBuf>,
    pub failed: Vec<(PathBuf, String)>,
}

/// Writes the plan to disk (blocking: run off the UI thread).
pub fn apply_rewind(plan: &RewindPlan) -> RewindReport {
    let mut report = RewindReport::default();
    for entry in &plan.entries {
        let done = match &entry.target {
            FileState::Missing => match std::fs::remove_file(&entry.path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            },
            FileState::Text(text) => entry
                .path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&entry.path, text)),
            FileState::Unreadable => continue,
        };
        match done {
            Ok(()) => report.restored.push(entry.path.clone()),
            Err(e) => report.failed.push((entry.path.clone(), e.to_string())),
        }
    }
    report
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::process::Stdio;
    use xade_runtime::turn_files::since;

    fn git(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .stdout(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    /// A repo with `files` committed, and its canonical path.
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

    /// What `edit` changed in the working tree, as a turn.
    async fn turn(dir: &Path, edit: impl FnOnce()) -> TurnChanges {
        let base = snapshot(dir).await.expect("a repo");
        edit();
        TurnChanges {
            prompt_id: Some(uuid::Uuid::new_v4()),
            files: since(&base, dir).await.files,
            ..Default::default()
        }
    }

    fn read(dir: &Path, name: &str) -> String {
        std::fs::read_to_string(dir.join(name)).unwrap()
    }

    /// The plan for rewinding `newest_first`, through a disk store like the app's.
    fn plan_of(newest_first: &[&TurnChanges]) -> RewindPlan {
        use crate::chat::rewind_store::{RewindStore, StoredTurn};
        let root = std::env::temp_dir().join(format!("xade-rewind-{}", uuid::Uuid::new_v4()));
        let store = RewindStore::new(root.clone());
        let id = xade_core::SessionId(uuid::Uuid::new_v4());
        let stored: Vec<StoredTurn> = newest_first
            .iter()
            .map(|t| store.record_turn(id, t.prompt_id, 0, &t.files))
            .collect();
        assert!(stored.iter().all(|t| !t.untracked), "the store failed");
        let refs: Vec<&StoredTurn> = stored.iter().collect();
        let plan = store.plan(id, &refs);
        let _ = std::fs::remove_dir_all(root);
        plan
    }

    fn rewind_to(dir: &Path, newest_first: &[&TurnChanges]) -> RewindPlan {
        let plan = plan_of(newest_first);
        let report = apply_rewind(&plan);
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        let _ = dir;
        plan
    }

    #[tokio::test]
    async fn rewinding_turn_by_turn_or_all_at_once_restores_each_earlier_state() {
        let dir = repo(&[("a.txt", "base\n")]);
        let t1 = turn(&dir, || std::fs::write(dir.join("a.txt"), "1+1\n").unwrap()).await;
        let t2 = turn(&dir, || std::fs::write(dir.join("a.txt"), "2+2\n").unwrap()).await;
        let t3 = turn(&dir, || std::fs::write(dir.join("a.txt"), "3+3\n").unwrap()).await;

        // From the latest back, one at a time.
        let plan = rewind_to(&dir, &[&t3]);
        assert_eq!(plan.entries.len(), 1);
        assert!(!plan.entries[0].external_edit);
        assert_eq!(read(&dir, "a.txt"), "2+2\n");
        rewind_to(&dir, &[&t2]);
        assert_eq!(read(&dir, "a.txt"), "1+1\n");

        // Straight from the latest to before the first.
        std::fs::write(dir.join("a.txt"), "3+3\n").unwrap();
        let plan = rewind_to(&dir, &[&t3, &t2, &t1]);
        assert!(!plan.entries[0].external_edit);
        assert_eq!(read(&dir, "a.txt"), "base\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_rewind_leaves_files_the_turns_never_touched_alone() {
        let dir = repo(&[("a.txt", "a\n"), ("mine.txt", "m\n")]);
        std::fs::write(dir.join("mine.txt"), "m, edited by me\n").unwrap();
        std::fs::write(dir.join("scratch.txt"), "notes\n").unwrap();
        let t = turn(&dir, || std::fs::write(dir.join("a.txt"), "a2\n").unwrap()).await;

        let plan = rewind_to(&dir, &[&t]);
        assert_eq!(
            plan.entries
                .iter()
                .map(|e| e.path.clone())
                .collect::<Vec<_>>(),
            [dir.join("a.txt")]
        );
        assert_eq!(read(&dir, "a.txt"), "a\n");
        assert_eq!(read(&dir, "mine.txt"), "m, edited by me\n");
        assert_eq!(read(&dir, "scratch.txt"), "notes\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn created_files_are_removed_and_deleted_ones_come_back() {
        let dir = repo(&[("keep.txt", "k\n"), ("sub/gone.txt", "bye\n")]);
        let t = turn(&dir, || {
            std::fs::write(dir.join("new.txt"), "fresh\n").unwrap();
            std::fs::remove_dir_all(dir.join("sub")).unwrap();
        })
        .await;
        let actions: Vec<_> = t
            .files
            .iter()
            .map(|f| {
                (
                    f.path.strip_prefix(&dir).unwrap().to_owned(),
                    f.old_state.clone(),
                    f.new_state.clone(),
                )
            })
            .collect();
        assert_eq!(
            actions,
            [
                (
                    PathBuf::from("new.txt"),
                    FileState::Missing,
                    FileState::Text("fresh\n".into())
                ),
                (
                    PathBuf::from("sub/gone.txt"),
                    FileState::Text("bye\n".into()),
                    FileState::Missing
                ),
            ],
            "a deleted folder is not an entry of its own"
        );

        let plan = rewind_to(&dir, &[&t]);
        let kinds: Vec<_> = plan.entries.iter().map(|e| e.action).collect();
        assert_eq!(kinds, [RewindAction::Delete, RewindAction::Recreate]);
        assert!(!dir.join("new.txt").exists());
        assert_eq!(read(&dir, "sub/gone.txt"), "bye\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_empty_committed_file_is_restored_empty_not_deleted() {
        let dir = repo(&[("empty.txt", "")]);
        let t = turn(&dir, || {
            std::fs::write(dir.join("empty.txt"), "filled\n").unwrap();
            std::fs::write(dir.join("created_empty.txt"), "").unwrap();
        })
        .await;
        let state = |name: &str| {
            t.files
                .iter()
                .find(|f| f.path.ends_with(name))
                .map(|f| f.old_state.clone())
        };
        assert_eq!(state("empty.txt"), Some(FileState::Text(String::new())));
        assert_eq!(state("created_empty.txt"), Some(FileState::Missing));

        rewind_to(&dir, &[&t]);
        assert_eq!(read(&dir, "empty.txt"), "");
        assert!(!dir.join("created_empty.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn edits_made_outside_the_turns_are_flagged_but_still_rewound() {
        let dir = repo(&[("a.txt", "base\n"), ("b.txt", "b\n")]);
        let t1 = turn(&dir, || {
            std::fs::write(dir.join("a.txt"), "one\n").unwrap();
            std::fs::write(dir.join("b.txt"), "b1\n").unwrap();
        })
        .await;
        // Between the turns the user edits a.txt by hand.
        std::fs::write(dir.join("a.txt"), "by hand\n").unwrap();
        let t2 = turn(&dir, || std::fs::write(dir.join("a.txt"), "two\n").unwrap()).await;
        // And after the last turn, b.txt.
        std::fs::write(dir.join("b.txt"), "also by hand\n").unwrap();

        let plan = plan_of(&[&t2, &t1]);
        let flagged: Vec<_> = plan
            .entries
            .iter()
            .map(|e| {
                (
                    e.path.file_name().unwrap().to_str().unwrap(),
                    e.external_edit,
                )
            })
            .collect();
        assert_eq!(flagged, [("a.txt", true), ("b.txt", true)]);
        // Applying still puts both back to before the first turn.
        apply_rewind(&plan);
        assert_eq!(read(&dir, "a.txt"), "base\n");
        assert_eq!(read(&dir, "b.txt"), "b\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn files_that_cannot_be_read_are_listed_never_silently_skipped() {
        let dir = repo(&[("text.txt", "t\n")]);
        std::fs::write(dir.join("blob.bin"), [0xff, 0xfe, 0x00]).unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "blob"]);
        let t = turn(&dir, || {
            std::fs::write(dir.join("blob.bin"), [0xfe, 0xff, 0x01]).unwrap();
            std::fs::write(dir.join("text.txt"), "t2\n").unwrap();
        })
        .await;

        let plan = rewind_to(&dir, &[&t]);
        assert_eq!(plan.skipped_unreadable, [dir.join("blob.bin")]);
        assert_eq!(read(&dir, "text.txt"), "t\n");
        assert_eq!(
            std::fs::read(dir.join("blob.bin")).unwrap(),
            [0xfe, 0xff, 0x01]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_turn_that_edits_and_commits_shows_non_zero_card_counts() {
        let dir = repo(&[("a.txt", "one\n")]);
        let base = snapshot(&dir).await.unwrap();
        std::fs::write(dir.join("a.txt"), "two\nthree\n").unwrap();
        git(&dir, &["add", "a.txt"]);
        git(&dir, &["commit", "-qm", "turn edit"]);
        let diff = since(&base, &dir).await;
        let files: Vec<crate::chat::changes_summary::FileChange> = diff
            .files
            .iter()
            .map(crate::chat::changes_summary::FileChange::from)
            .collect();
        assert_eq!(files.len(), 1);
        assert_eq!((files[0].added, files[0].removed), (2, 1));

        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            crate::chat::changes_summary::show_with_review(
                ui,
                uuid::Uuid::nil(),
                &dir,
                &files,
                crate::chat::changes_summary::Source::Tree,
                &[],
            );
        });
        out.textures_delta.clear();
        fn walk(s: &egui::Shape, t: &mut Vec<String>) {
            match s {
                egui::Shape::Text(x) => t.push(x.galley.text().to_string()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, t)),
                _ => {}
            }
        }
        let mut texts = Vec::new();
        out.shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
        let joined = texts.join("|");
        assert!(joined.contains("1 file changed"), "{joined}");
        assert!(
            joined.contains("+2") && joined.contains("\u{2212}1"),
            "{joined}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn applying_collects_every_failure_and_still_restores_the_rest() {
        let dir = std::env::temp_dir().join(format!("xade-turn-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // A file where a folder is needed: that entry fails, the other does not.
        std::fs::write(dir.join("blocker"), "x").unwrap();
        let entry = |path: PathBuf, text: &str| RewindEntry {
            path,
            action: RewindAction::Restore,
            target: FileState::Text(text.into()),
            external_edit: false,
        };
        let plan = RewindPlan {
            entries: vec![
                entry(dir.join("blocker/inner.txt"), "no"),
                entry(dir.join("ok.txt"), "yes"),
            ],
            skipped_unreadable: Vec::new(),
        };
        let report = apply_rewind(&plan);
        assert_eq!(report.restored, [dir.join("ok.txt")]);
        assert_eq!(report.failed.len(), 1);
        assert_eq!(read(&dir, "ok.txt"), "yes");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
