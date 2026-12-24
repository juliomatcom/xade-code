//! Rewind checkpoints kept on disk, per session: `<root>/<session id>/log.jsonl` holds one line
//! per finished turn with the hash of each file it changed, and `blobs/<sha256>` holds the file
//! texts, one copy per distinct content. Nothing but hashes stays in memory, and a rewind works
//! after Xade Code restarts. Every operation is blocking: run it off the UI thread. A lock per session
//! keeps appends, loads, rewrites and deletes from overlapping.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use xade_core::SessionId;

use super::turn_files::{
    count, read_state, FileState, RewindAction, RewindEntry, RewindPlan, TurnChanges, TurnFile,
};
use xade_runtime::write_ledger::Owner;

/// What one path held at one moment, by content hash.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StoredFileState {
    Missing,
    /// The hex SHA-256 of the text; the text is in `blobs/`.
    Blob(String),
    /// Binary, over the size limit or unreadable: nothing was kept.
    Unreadable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredTurnFile {
    pub path: PathBuf,
    pub old: StoredFileState,
    pub new: StoredFileState,
    /// Found only through the commit range between snapshots; never rewound.
    #[serde(default)]
    pub committed: bool,
    /// Whose change it is, as the session that asks sees it; `None` on logs written before
    /// owners were recorded, so their cards fall back to edit tool calls.
    #[serde(default)]
    pub owner: Option<Owner>,
}

/// One finished turn, as it is written to `log.jsonl`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredTurn {
    /// The user message that started the turn; `None` for a turn the app did not send.
    pub prompt_id: Option<uuid::Uuid>,
    /// The highest message `seq` of the session when the turn ended.
    pub end_seq: i64,
    /// What the turn changed is unknown: nothing before it can be rewound without leaving its
    /// edits behind.
    pub untracked: bool,
    pub files: Vec<StoredTurnFile>,
}

impl StoredTurn {
    /// A turn whose edits are unknown.
    pub fn gap(prompt_id: Option<uuid::Uuid>, end_seq: i64) -> Self {
        StoredTurn {
            prompt_id,
            end_seq,
            untracked: true,
            files: Vec::new(),
        }
    }
}

/// What the reconciliation needs of a stored message.
#[derive(Clone, Copy, Debug)]
pub struct MessageRef {
    pub id: uuid::Uuid,
    pub seq: i64,
    pub is_user: bool,
}

/// The hex SHA-256 of `text`.
pub fn hash_text(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The hash form of a file state.
pub fn stored_state(state: &FileState) -> StoredFileState {
    match state {
        FileState::Missing => StoredFileState::Missing,
        FileState::Text(t) => StoredFileState::Blob(hash_text(t)),
        FileState::Unreadable => StoredFileState::Unreadable,
    }
}

/// The state of `path` on disk now, by hash.
pub fn read_stored_state(path: &Path) -> StoredFileState {
    stored_state(&read_state(path))
}

fn is_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub struct RewindStore {
    root: PathBuf,
    locks: Mutex<HashMap<SessionId, Arc<Mutex<()>>>>,
}

fn lock(m: &Mutex<()>) -> MutexGuard<'_, ()> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Creates `dir` and its parents, owner-only on Unix.
fn make_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
}

/// Writes `bytes` to `path` through a temporary file, so a crash leaves the old file or the new
/// one, never half of it.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4().simple()));
    let result = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

impl RewindStore {
    pub fn new(root: PathBuf) -> Self {
        RewindStore {
            root,
            locks: Mutex::new(HashMap::new()),
        }
    }

    fn session_lock(&self, id: SessionId) -> Arc<Mutex<()>> {
        let mut locks = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        locks.entry(id).or_default().clone()
    }

    fn dir(&self, id: SessionId) -> PathBuf {
        self.root.join(id.0.to_string())
    }

    fn log_path(&self, id: SessionId) -> PathBuf {
        self.dir(id).join("log.jsonl")
    }

    fn blobs(&self, id: SessionId) -> PathBuf {
        self.dir(id).join("blobs")
    }

    /// Writes the blob for `text` unless it is already there; returns its hash.
    fn put_blob(&self, id: SessionId, text: &str) -> std::io::Result<String> {
        let hash = hash_text(text);
        let path = self.blobs(id).join(&hash);
        if !path.exists() {
            write_atomic(&path, text.as_bytes())?;
        }
        Ok(hash)
    }

    fn stored(&self, id: SessionId, state: &FileState) -> std::io::Result<StoredFileState> {
        Ok(match state {
            FileState::Missing => StoredFileState::Missing,
            FileState::Unreadable => StoredFileState::Unreadable,
            FileState::Text(t) => StoredFileState::Blob(self.put_blob(id, t)?),
        })
    }

    /// The text of the blob `hash`, `None` when it is missing, unreadable or does not hold what
    /// its name says. Never an empty guess.
    pub fn read_blob(&self, id: SessionId, hash: &str) -> Option<String> {
        if !is_hash(hash) {
            return None;
        }
        let bytes = std::fs::read(self.blobs(id).join(hash)).ok()?;
        let text = String::from_utf8(bytes).ok()?;
        (hash_text(&text) == hash).then_some(text)
    }

    /// Appends one line, first ending a torn last line.
    fn append_line(&self, id: SessionId, turn: &StoredTurn) -> std::io::Result<()> {
        let mut line = serde_json::to_string(turn).map_err(std::io::Error::other)?;
        line.push('\n');
        make_dir(&self.dir(id))?;
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(self.log_path(id))?;
        let len = f.metadata()?.len();
        if len > 0 {
            let mut last = [0u8; 1];
            f.seek(SeekFrom::Start(len - 1))?;
            f.read_exact(&mut last)?;
            if last[0] != b'\n' {
                f.write_all(b"\n")?;
            }
        }
        f.write_all(line.as_bytes())?;
        f.sync_data()
    }

    /// Records a finished turn: its file texts first, then its line, so a line never names a
    /// blob that was not written. When the disk refuses, the turn is returned as a gap so a
    /// rewind never silently misses its edits.
    pub fn record_turn(
        &self,
        id: SessionId,
        prompt_id: Option<uuid::Uuid>,
        end_seq: i64,
        files: &[TurnFile],
    ) -> StoredTurn {
        let guard = self.session_lock(id);
        let _held = lock(&guard);
        let built = (|| {
            make_dir(&self.blobs(id))?;
            let mut out = Vec::with_capacity(files.len());
            for f in files {
                out.push(StoredTurnFile {
                    path: f.path.clone(),
                    old: self.stored(id, &f.old_state)?,
                    new: self.stored(id, &f.new_state)?,
                    committed: f.committed,
                    owner: Some(f.owner),
                });
            }
            let turn = StoredTurn {
                prompt_id,
                end_seq,
                untracked: false,
                files: out,
            };
            self.append_line(id, &turn)?;
            Ok::<_, std::io::Error>(turn)
        })();
        built.unwrap_or_else(|e| {
            tracing::warn!(session = %id.0, "rewind checkpoint not saved: {e}");
            let gap = StoredTurn::gap(prompt_id, end_seq);
            // Best effort: with the gap on disk too, a restart still knows this turn is missing.
            let _ = self.append_line(id, &gap);
            gap
        })
    }

    /// Appends a turn that holds no files (a gap).
    pub fn append(&self, id: SessionId, turn: &StoredTurn) {
        let guard = self.session_lock(id);
        let _held = lock(&guard);
        if let Err(e) = self.append_line(id, turn) {
            tracing::warn!(session = %id.0, "rewind gap not saved: {e}");
        }
    }

    /// The saved turns as read, without reconciling or rewriting the log. Read-only: the relay
    /// builds cards from it while a session is live or opening.
    pub fn read_turns(&self, id: SessionId) -> Vec<StoredTurn> {
        let guard = self.session_lock(id);
        let _held = lock(&guard);
        self.read_log(id).0
    }

    /// Reads `log.jsonl`: the turns up to the first line that does not parse, and whether there
    /// was one.
    fn read_log(&self, id: SessionId) -> (Vec<StoredTurn>, bool) {
        let Ok(bytes) = std::fs::read(self.log_path(id)) else {
            return (Vec::new(), false);
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut turns = Vec::new();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            match serde_json::from_str::<StoredTurn>(line) {
                Ok(t) => turns.push(t),
                Err(_) => return (turns, true),
            }
        }
        (turns, false)
    }

    /// Replaces the log with `turns` and deletes the blobs none of them uses.
    fn rewrite_locked(&self, id: SessionId, turns: &[StoredTurn]) -> std::io::Result<()> {
        make_dir(&self.dir(id))?;
        let mut text = String::new();
        for t in turns {
            text.push_str(&serde_json::to_string(t).map_err(std::io::Error::other)?);
            text.push('\n');
        }
        write_atomic(&self.log_path(id), text.as_bytes())?;
        let used: HashSet<&str> = turns
            .iter()
            .flat_map(|t| t.files.iter())
            .flat_map(|f| [&f.old, &f.new])
            .filter_map(|s| match s {
                StoredFileState::Blob(h) => Some(h.as_str()),
                _ => None,
            })
            .collect();
        if let Ok(entries) = std::fs::read_dir(self.blobs(id)) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if !name.to_str().is_some_and(|n| used.contains(n)) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        Ok(())
    }

    /// After a rewind: the log keeps `turns` and the blobs only they use.
    pub fn rewrite(&self, id: SessionId, turns: &[StoredTurn]) {
        let guard = self.session_lock(id);
        let _held = lock(&guard);
        if let Err(e) = self.rewrite_locked(id, turns) {
            tracing::warn!(session = %id.0, "rewind log not rewritten: {e}");
        }
    }

    /// Loads a session's log for a window that just opened and makes it agree with the messages:
    /// a line that does not parse ends the log there, a turn whose message is gone is dropped,
    /// and user messages after the last recorded turn (a crash, or a conversation continued
    /// elsewhere) become a gap. What had to change is written back before returning.
    pub fn open_session(&self, id: SessionId, messages: &[MessageRef]) -> Vec<StoredTurn> {
        let guard = self.session_lock(id);
        let _held = lock(&guard);
        let (loaded, torn) = self.read_log(id);
        let (turns, changed) = reconcile(loaded, torn, messages);
        if changed {
            if let Err(e) = self.rewrite_locked(id, &turns) {
                tracing::warn!(session = %id.0, "rewind log not repaired: {e}");
            }
        }
        turns
    }

    /// Plans a rewind over `turns` (newest first), reading file texts from this session's blobs.
    pub fn plan(&self, id: SessionId, turns: &[&StoredTurn]) -> RewindPlan {
        let guard = self.session_lock(id);
        let _held = lock(&guard);
        plan_rewind(turns, read_stored_state, |h| self.read_blob(id, h))
    }

    /// The card's changes for each stored turn that has files this session owns or shares.
    pub fn turn_changes(
        &self,
        id: SessionId,
        turns: &[StoredTurn],
    ) -> Vec<(uuid::Uuid, TurnChanges)> {
        let state = |state: &StoredFileState| match state {
            StoredFileState::Missing => FileState::Missing,
            StoredFileState::Unreadable => FileState::Unreadable,
            StoredFileState::Blob(hash) => self
                .read_blob(id, hash)
                .map_or(FileState::Unreadable, FileState::Text),
        };
        let mut out = Vec::new();
        for turn in turns {
            if turn.untracked {
                continue;
            }
            let Some(prompt_id) = turn.prompt_id else {
                continue;
            };
            let Some(owners) = turn
                .files
                .iter()
                .map(|f| f.owner)
                .collect::<Option<Vec<_>>>()
            else {
                // An old line did not record owners; its card falls back to the edit calls.
                continue;
            };
            let mut changes = TurnChanges {
                prompt_id: Some(prompt_id),
                files: Vec::new(),
                ..Default::default()
            };
            for (f, owner) in turn.files.iter().zip(owners) {
                let old_state = state(&f.old);
                let new_state = state(&f.new);
                let (added, removed) = count(old_state.text(), new_state.text());
                changes.files.push(TurnFile {
                    path: f.path.clone(),
                    added,
                    removed,
                    old: old_state.text().to_string(),
                    new: new_state.text().to_string(),
                    old_state,
                    new_state,
                    committed: f.committed,
                    owner,
                });
            }
            changes.drop_others();
            if !changes.files.is_empty() {
                out.push((prompt_id, changes));
            }
        }
        out
    }

    /// Removes everything kept for a session.
    pub fn delete(&self, id: SessionId) {
        let guard = self.session_lock(id);
        {
            let _held = lock(&guard);
            if let Err(e) = std::fs::remove_dir_all(self.dir(id)) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(session = %id.0, "rewind folder not removed: {e}");
                }
            }
        }
        self.locks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
    }

    /// The sessions that have a folder.
    pub fn ids(&self) -> Vec<SessionId> {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|e| {
                e.file_name()
                    .to_str()
                    .and_then(|n| uuid::Uuid::parse_str(n).ok())
                    .map(SessionId)
            })
            .collect()
    }
}

/// Makes a loaded log agree with the session's messages. Returns the turns to use and whether
/// they differ from the file.
pub fn reconcile(
    loaded: Vec<StoredTurn>,
    torn: bool,
    messages: &[MessageRef],
) -> (Vec<StoredTurn>, bool) {
    let ids: HashSet<uuid::Uuid> = messages.iter().map(|m| m.id).collect();
    let before = loaded.len();
    let kept: Vec<StoredTurn> = loaded
        .into_iter()
        .filter(|t| t.prompt_id.is_none_or(|p| ids.contains(&p)))
        .collect();
    let mut changed = torn || kept.len() != before;
    // A user message between one turn's end and the next turn's prompt belongs to a turn that
    // left no record (a failed write, a crash). A steered or queued message sits inside a turn.
    let seq_of: HashMap<uuid::Uuid, i64> = messages.iter().map(|m| (m.id, m.seq)).collect();
    let mut turns: Vec<StoredTurn> = Vec::with_capacity(kept.len() + 1);
    for turn in kept {
        if let (Some(prev), Some(&prompt_seq)) = (
            turns.last().map(|t| t.end_seq),
            turn.prompt_id.and_then(|p| seq_of.get(&p)),
        ) {
            if messages
                .iter()
                .any(|m| m.is_user && m.seq > prev && m.seq < prompt_seq)
            {
                // Ends where the next turn begins, so the next load finds nothing in between.
                let end = messages
                    .iter()
                    .map(|m| m.seq)
                    .filter(|&q| q < prompt_seq)
                    .max()
                    .unwrap_or(prev);
                turns.push(StoredTurn::gap(None, end));
                changed = true;
            }
        }
        turns.push(turn);
    }
    if let Some(last) = turns.last() {
        let unrecorded = messages.iter().any(|m| m.is_user && m.seq > last.end_seq);
        if torn || unrecorded {
            let end = messages.iter().map(|m| m.seq).max().unwrap_or(last.end_seq);
            turns.push(StoredTurn::gap(None, end));
            changed = true;
        }
    }
    (turns, changed)
}

/// Plans putting every file the `turns` touched back as it was before the oldest of them.
/// `turns` run newest first. Each file is stepped back one turn at a time: a state that is not
/// what the turn left means something else edited the file in between, and it is flagged rather
/// than silently kept. `current` reads the disk, `blob` the kept texts; a file whose text
/// cannot be had is listed as unreadable, never written empty.
pub fn plan_rewind(
    turns: &[&StoredTurn],
    current: impl Fn(&Path) -> StoredFileState,
    blob: impl Fn(&str) -> Option<String>,
) -> RewindPlan {
    let paths: std::collections::BTreeSet<&Path> = turns
        .iter()
        .flat_map(|t| {
            t.files
                .iter()
                .filter(|f| !f.committed)
                .map(|f| f.path.as_path())
        })
        .collect();
    let mut plan = RewindPlan::default();
    for path in paths {
        let now = current(path);
        let mut expected = now.clone();
        let mut external_edit = false;
        for file in turns
            .iter()
            .filter_map(|t| t.files.iter().find(|f| !f.committed && f.path == path))
        {
            if expected != file.new || file.owner == Some(Owner::Unknown) {
                external_edit = true;
            }
            expected = file.old.clone();
        }
        if expected == StoredFileState::Unreadable {
            plan.skipped_unreadable.push(path.to_path_buf());
            continue;
        }
        if expected == now {
            continue;
        }
        let target = match &expected {
            StoredFileState::Missing => FileState::Missing,
            StoredFileState::Blob(hash) => match blob(hash) {
                Some(text) => FileState::Text(text),
                None => FileState::Unreadable,
            },
            StoredFileState::Unreadable => FileState::Unreadable,
        };
        if target == FileState::Unreadable {
            plan.skipped_unreadable.push(path.to_path_buf());
            continue;
        }
        let action = match (&target, &now) {
            (FileState::Missing, _) => RewindAction::Delete,
            (_, StoredFileState::Missing) => RewindAction::Recreate,
            _ => RewindAction::Restore,
        };
        plan.entries.push(RewindEntry {
            path: path.to_path_buf(),
            action,
            target,
            external_edit,
        });
    }
    plan
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn temp() -> PathBuf {
        std::env::temp_dir().join(format!("xade-rewind-store-{}", uuid::Uuid::new_v4()))
    }

    fn sid() -> SessionId {
        SessionId(uuid::Uuid::new_v4())
    }

    fn file(path: &str, old: FileState, new: FileState) -> TurnFile {
        TurnFile {
            path: PathBuf::from(path),
            old_state: old,
            new_state: new,
            ..Default::default()
        }
    }

    fn text(t: &str) -> FileState {
        FileState::Text(t.into())
    }

    fn user(seq: i64) -> MessageRef {
        MessageRef {
            id: uuid::Uuid::new_v4(),
            seq,
            is_user: true,
        }
    }

    fn blobs(store: &RewindStore, id: SessionId) -> usize {
        std::fs::read_dir(store.blobs(id)).map_or(0, Iterator::count)
    }

    #[test]
    fn committed_files_are_stored_for_the_card_but_skipped_by_the_rewind_plan() {
        let root = temp();
        let store = RewindStore::new(root.clone());
        let id = sid();
        let mut committed = file("committed.rs", text("a\n"), text("b\n"));
        committed.committed = true;
        let kept = file("kept.rs", text("a\n"), text("b\n"));
        let prompt = uuid::Uuid::new_v4();
        let turn = store.record_turn(id, Some(prompt), 4, &[committed, kept]);
        assert!(!turn.untracked);
        let paths: Vec<_> = turn.files.iter().map(|f| f.path.clone()).collect();
        assert_eq!(
            paths,
            [PathBuf::from("committed.rs"), PathBuf::from("kept.rs")]
        );
        assert!(turn.files[0].committed && !turn.files[1].committed);
        let plan = store.plan(id, &[&turn]);
        let planned: Vec<_> = plan.entries.iter().map(|e| e.path.clone()).collect();
        assert_eq!(planned, [PathBuf::from("kept.rs")]);
        let card = store.turn_changes(id, std::slice::from_ref(&turn));
        assert_eq!(card.len(), 1);
        assert_eq!(card[0].0, prompt);
        assert_eq!(card[0].1.files.len(), 2);
        assert!(card[0].1.files[0].committed);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_turn_round_trips_owners_and_committed_files_into_card_changes() {
        let root = temp();
        let work = temp();
        std::fs::create_dir_all(&work).unwrap();
        let make = |name: &str, owner: Owner, committed: bool| {
            let mut f = file(
                work.join(name).to_str().unwrap(),
                text("before\n"),
                text("after\n"),
            );
            f.owner = owner;
            f.committed = committed;
            f.added = 99;
            f.removed = 99;
            f
        };
        let prompt = uuid::Uuid::new_v4();
        let id = sid();
        let turn = {
            let store = RewindStore::new(root.clone());
            store.record_turn(
                id,
                Some(prompt),
                4,
                &[
                    make("own.rs", Owner::Own, false),
                    make("shared.rs", Owner::Shared, false),
                    make("unknown.rs", Owner::Unknown, false),
                    make("other.rs", Owner::Other, false),
                    make("committed.rs", Owner::Own, true),
                ],
            )
        };
        assert!(!turn.untracked);
        assert_eq!(turn.files.len(), 5);

        // A new store over the same folder is what a restart sees.
        let store = RewindStore::new(root.clone());
        let log = store.open_session(
            id,
            &[MessageRef {
                id: prompt,
                seq: 1,
                is_user: true,
            }],
        );
        assert_eq!(log, vec![turn.clone()]);
        let changes = store.turn_changes(id, &log);
        assert_eq!(changes.len(), 1);
        let (pid, changes) = &changes[0];
        assert_eq!(*pid, prompt);
        assert_eq!(changes.prompt_id, Some(prompt));
        let by_name: Vec<_> = changes
            .files
            .iter()
            .map(|f| {
                (
                    f.path.file_name().unwrap().to_str().unwrap(),
                    f.owner,
                    f.committed,
                    (f.added, f.removed),
                )
            })
            .collect();
        assert_eq!(
            by_name,
            [
                ("own.rs", Owner::Own, false, (1, 1)),
                ("shared.rs", Owner::Shared, false, (1, 1)),
                ("unknown.rs", Owner::Unknown, false, (1, 1)),
                ("committed.rs", Owner::Own, true, (1, 1)),
            ]
        );
        for f in &changes.files {
            assert_eq!((f.old.as_str(), f.new.as_str()), ("before\n", "after\n"));
        }
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(work);
    }

    #[test]
    fn an_old_log_line_without_owner_has_no_card_changes_but_still_rewinds() {
        let root = temp();
        let work = temp();
        std::fs::create_dir_all(&work).unwrap();
        let target = work.join("a.txt");
        std::fs::write(&target, "b\n").unwrap();
        let store = RewindStore::new(root.clone());
        let id = sid();
        let m = user(1);
        let turn = store.record_turn(
            id,
            Some(m.id),
            2,
            &[file(target.to_str().unwrap(), text("a\n"), text("b\n"))],
        );
        let mut value = serde_json::to_value(&turn).unwrap();
        let file = value["files"][0].as_object_mut().unwrap();
        file.remove("owner");
        file.remove("committed");
        std::fs::write(
            store.log_path(id),
            format!("{}\n", serde_json::to_string(&value).unwrap()),
        )
        .unwrap();

        let store = RewindStore::new(root.clone());
        let log = store.open_session(id, &[m]);
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].files[0].owner, None);
        assert!(!log[0].files[0].committed);
        assert!(
            store.turn_changes(id, &log).is_empty(),
            "an old line must not claim ownership for the card"
        );
        let plan = store.plan(id, &[&log[0]]);
        assert_eq!(plan.entries.len(), 1);
        assert_eq!(plan.entries[0].path, target);
        assert!(!plan.entries[0].external_edit);
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(work);
    }

    #[test]
    fn an_unknown_file_is_rewound_as_an_external_edit() {
        let root = temp();
        let work = temp();
        std::fs::create_dir_all(&work).unwrap();
        let target = work.join("a.txt");
        std::fs::write(&target, "b\n").unwrap();
        let store = RewindStore::new(root.clone());
        let id = sid();
        let mut f = file(target.to_str().unwrap(), text("a\n"), text("b\n"));
        f.owner = Owner::Unknown;
        let turn = store.record_turn(id, Some(uuid::Uuid::new_v4()), 2, &[f]);
        let plan = store.plan(id, &[&turn]);
        assert_eq!(plan.entries.len(), 1);
        assert_eq!(plan.entries[0].path, target);
        assert!(plan.entries[0].external_edit);
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(work);
    }

    #[test]
    fn a_missing_blob_in_card_changes_is_unreadable_never_empty_text() {
        let root = temp();
        let store = RewindStore::new(root.clone());
        let id = sid();
        let prompt = uuid::Uuid::new_v4();
        let turn = store.record_turn(
            id,
            Some(prompt),
            2,
            &[file("/x", text("before\n"), text("after\n"))],
        );
        std::fs::remove_file(store.blobs(id).join(hash_text("before\n"))).unwrap();
        let changes = store.turn_changes(id, std::slice::from_ref(&turn));
        assert_eq!(changes.len(), 1);
        let f = &changes[0].1.files[0];
        assert_eq!(f.old_state, FileState::Unreadable);
        assert_eq!(f.old, "");
        assert_eq!(f.new_state, FileState::Text("after\n".into()));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_turn_survives_a_restart_and_rewinds_from_the_blobs_on_disk() {
        let root = temp();
        let work = temp();
        std::fs::create_dir_all(&work).unwrap();
        let target = work.join("a.txt");
        let id = sid();
        let m = user(1);
        let turn = {
            let store = RewindStore::new(root.clone());
            std::fs::write(&target, "after\n").unwrap();
            store.record_turn(
                id,
                Some(m.id),
                2,
                &[file(
                    target.to_str().unwrap(),
                    text("before\n"),
                    text("after\n"),
                )],
            )
        };
        assert!(!turn.untracked);

        // A new store over the same folder is what a restart sees.
        let store = RewindStore::new(root.clone());
        let log = store.open_session(id, &[m]);
        assert_eq!(log, vec![turn]);
        let plan = store.plan(id, &[&log[0]]);
        assert_eq!(plan.entries.len(), 1);
        assert!(!plan.entries[0].external_edit);
        let report = super::super::turn_files::apply_rewind(&plan);
        assert!(report.failed.is_empty());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "before\n");
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(work);
    }

    #[test]
    fn turns_after_the_last_recorded_one_become_a_gap_that_stays_after_later_turns() {
        let root = temp();
        let store = RewindStore::new(root.clone());
        let id = sid();
        let first = user(1);
        store.record_turn(id, Some(first.id), 2, &[]);
        // A crash: this message's turn never reached the log.
        let lost = user(3);
        let log = store.open_session(id, &[first, lost]);
        assert_eq!(log.len(), 2);
        assert!(log[1].untracked && log[1].prompt_id.is_none());

        // A later, recorded turn must not hide it on the next open.
        let later = user(5);
        store.record_turn(id, Some(later.id), 6, &[]);
        let reopened = RewindStore::new(root.clone()).open_session(id, &[first, lost, later]);
        assert_eq!(reopened.len(), 3);
        assert!(reopened[1].untracked);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_torn_last_line_is_dropped_and_the_log_repaired() {
        let root = temp();
        let store = RewindStore::new(root.clone());
        let id = sid();
        let m = user(1);
        store.record_turn(id, Some(m.id), 2, &[]);
        let mut raw = std::fs::read(store.log_path(id)).unwrap();
        raw.extend_from_slice(b"{\"prompt_id\":null,\"end_se");
        std::fs::write(store.log_path(id), raw).unwrap();

        let log = store.open_session(id, &[m]);
        assert_eq!(log.len(), 2, "the turn and a gap for what was lost");
        assert!(log[1].untracked);
        // The file parses cleanly now and takes new lines.
        let next = user(3);
        store.record_turn(id, Some(next.id), 4, &[]);
        let (all, torn) = store.read_log(id);
        assert!(!torn);
        assert_eq!(all.len(), 3);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_turn_whose_message_is_gone_is_dropped_but_an_earlier_gap_stays() {
        let (kept, changed) = reconcile(
            vec![
                StoredTurn::gap(None, 1),
                StoredTurn {
                    prompt_id: Some(uuid::Uuid::new_v4()),
                    end_seq: 3,
                    ..Default::default()
                },
            ],
            false,
            &[user(1)],
        );
        assert!(changed);
        assert_eq!(kept, vec![StoredTurn::gap(None, 1)]);
    }

    #[test]
    fn a_turn_missing_from_the_middle_of_the_log_blocks_rewinding_what_came_before_it() {
        let msg = |seq, is_user| MessageRef {
            id: uuid::Uuid::new_v4(),
            seq,
            is_user,
        };
        let (u1, u2, u4) = (msg(1, true), msg(3, true), msg(7, true));
        let messages = [
            u1,
            msg(2, false),
            u2,
            msg(4, false),
            msg(5, true), // turn 3: its record never reached the log
            msg(6, false),
            u4,
            msg(8, false),
        ];
        let turn = |m: &MessageRef, end| StoredTurn {
            prompt_id: Some(m.id),
            end_seq: end,
            ..Default::default()
        };
        let (turns, changed) = reconcile(
            vec![turn(&u1, 2), turn(&u2, 4), turn(&u4, 8)],
            false,
            &messages,
        );
        assert!(changed);
        assert_eq!(turns.len(), 4);
        assert!(turns[2].untracked && turns[2].prompt_id.is_none());
        // Loading what was just written changes nothing: the gap is not added again.
        let (again, changed_again) = reconcile(turns.clone(), false, &messages);
        assert!(!changed_again);
        assert_eq!(again, turns);
        // Past the last gap only turn 4 can be rewound.
        let from = turns.iter().rposition(|t| t.untracked).map_or(0, |g| g + 1);
        let rewindable: Vec<_> = turns[from..].iter().filter_map(|t| t.prompt_id).collect();
        assert_eq!(rewindable, vec![u4.id]);

        // A steered message inside a turn is not mistaken for a lost one.
        let steered = [u1, msg(2, true), msg(3, false), u2, msg(5, false)];
        let (turns, changed) = reconcile(vec![turn(&u1, 3), turn(&u2, 5)], false, &steered);
        assert!(!changed && turns.len() == 2);
    }

    #[test]
    fn a_missing_or_corrupt_blob_is_listed_as_unreadable_and_never_written_empty() {
        let root = temp();
        let work = temp();
        std::fs::create_dir_all(&work).unwrap();
        let (a, b) = (work.join("a.txt"), work.join("b.txt"));
        std::fs::write(&a, "a2").unwrap();
        std::fs::write(&b, "b2").unwrap();
        let store = RewindStore::new(root.clone());
        let id = sid();
        let turn = store.record_turn(
            id,
            None,
            1,
            &[
                file(a.to_str().unwrap(), text("a1"), text("a2")),
                file(b.to_str().unwrap(), text("b1"), text("b2")),
            ],
        );
        std::fs::remove_file(store.blobs(id).join(hash_text("a1"))).unwrap();
        std::fs::write(store.blobs(id).join(hash_text("b1")), "tampered").unwrap();

        let plan = store.plan(id, &[&turn]);
        assert!(plan.entries.is_empty());
        assert_eq!(plan.skipped_unreadable, [a.clone(), b.clone()]);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "a2");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "b2");
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(work);
    }

    #[test]
    fn a_rewrite_keeps_the_blobs_the_remaining_turns_use_and_removes_the_rest() {
        let root = temp();
        let store = RewindStore::new(root.clone());
        let id = sid();
        let t1 = store.record_turn(id, None, 1, &[file("/x", text("v0"), text("v1"))]);
        let _t2 = store.record_turn(id, None, 2, &[file("/x", text("v1"), text("v2"))]);
        assert_eq!(blobs(&store, id), 3, "v1 is shared by both turns");

        store.rewrite(id, std::slice::from_ref(&t1));
        assert_eq!(blobs(&store, id), 2);
        assert!(store.read_blob(id, &hash_text("v0")).is_some());
        assert!(store.read_blob(id, &hash_text("v1")).is_some());
        assert!(store.read_blob(id, &hash_text("v2")).is_none());
        assert_eq!(store.open_session(id, &[]).len(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn deleting_a_session_removes_its_folder_and_only_its_folder() {
        let root = temp();
        let store = RewindStore::new(root.clone());
        let (gone, kept) = (sid(), sid());
        store.record_turn(gone, None, 1, &[file("/x", text("a"), text("b"))]);
        store.record_turn(kept, None, 1, &[file("/x", text("a"), text("b"))]);
        let mut ids = store.ids();
        ids.sort_by_key(|i| i.0);
        assert_eq!(ids.len(), 2);
        store.delete(gone);
        assert_eq!(store.ids(), vec![kept]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn read_turns_reads_the_saved_log_without_reconciling_or_rewriting_it() {
        let root = temp();
        let store = RewindStore::new(root.clone());
        let id = sid();
        let prompt = uuid::Uuid::new_v4();
        let turn = store.record_turn(id, Some(prompt), 1, &[file("/x", text("a"), text("b"))]);
        let path = store.log_path(id);
        let mut torn = std::fs::read(&path).unwrap();
        torn.extend_from_slice(b"{not json\n");
        std::fs::write(&path, &torn).unwrap();

        // No messages reconcile it and no rewritten line is appended: the torn bytes stay.
        assert_eq!(store.read_turns(id), vec![turn]);
        assert_eq!(std::fs::read(&path).unwrap(), torn);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn the_folders_are_private_to_the_user() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp();
        let store = RewindStore::new(root.clone());
        let id = sid();
        store.record_turn(id, None, 1, &[file("/x", text("a"), text("b"))]);
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&store.dir(id)), 0o700);
        assert_eq!(mode(&store.blobs(id)), 0o700);
        let _ = std::fs::remove_dir_all(root);
    }
}
