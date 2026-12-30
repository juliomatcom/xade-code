//! Export and import of a backup file: the whole conversation history plus `settings.json`, the
//! saved teams, the scheduled tasks, the memory files, the prompt files and the diff review
//! choices, as one JSON document. CLI credentials are never read.
//!
//! An import is checked in full before anything is touched (`read_and_validate`), then applied
//! with the database first: it is one transaction, so a failure leaves nothing behind and the
//! files are not written.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::app::dialogs::review::{self, ReviewPrefs};
use crate::settings::config;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;
use xade_core::{Role, SavedTeam, ScheduleId, ScheduledTask, TeamMessageKind};
use xade_runtime::ScheduleStore;
use xade_store::{BackupImportCounts, StoreBackup, StoreReader, WriteOp, WriterHandle};

pub const BACKUP_FORMAT: &str = "xade-backup";
pub const BACKUP_FORMAT_VERSION: u32 = 1;

const TEAM_FILES: [&str; 2] = ["team.json", "instructions.md"];
const SETTINGS_BACKUP: &str = "settings.json.bak";

/// The backup file. `teams` keys are `<team folder>/<file>`; `memory` and `prompts` keys are file
/// names. A field a backup made by an older version lacks reads as empty.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Backup {
    pub format: String,
    pub format_version: u32,
    pub app_version: String,
    pub schema_version: u32,
    pub exported_at: String,
    pub settings: Option<String>,
    pub store: StoreBackup,
    #[serde(default)]
    pub teams: BTreeMap<String, String>,
    #[serde(default)]
    pub memory: BTreeMap<String, String>,
    /// The tasks of `schedules.json`; absent from a backup made before scheduling.
    #[serde(default)]
    pub schedules: Vec<ScheduledTask>,
    /// The `prompts/*.md` files (fork, diff review).
    #[serde(default)]
    pub prompts: BTreeMap<String, String>,
    /// The text of `review_prefs.json`.
    #[serde(default)]
    pub review_prefs: Option<String>,
}

/// Where the files a backup covers live.
#[derive(Debug, Clone)]
pub struct BackupPaths {
    pub settings: PathBuf,
    pub teams_dir: PathBuf,
    pub memory_dir: PathBuf,
    pub schedules: PathBuf,
    pub prompts_dir: PathBuf,
    pub review_prefs: PathBuf,
}

impl BackupPaths {
    /// The layout of one data folder.
    #[cfg(test)]
    pub fn in_data_dir(data_dir: &Path) -> Self {
        Self {
            settings: data_dir.join("settings.json"),
            teams_dir: data_dir.join("teams"),
            memory_dir: data_dir.join("memory"),
            schedules: data_dir.join("schedules.json"),
            prompts_dir: data_dir.join("prompts"),
            review_prefs: data_dir.join("review_prefs.json"),
        }
    }
}

/// A backup file that passed every check, ready to apply after the user confirms.
#[derive(Debug, Clone)]
pub struct ValidatedBackup {
    backup: Backup,
}

impl ValidatedBackup {
    pub fn exported_at(&self) -> &str {
        &self.backup.exported_at
    }

    pub fn app_version(&self) -> &str {
        &self.backup.app_version
    }

    pub fn has_settings(&self) -> bool {
        self.backup.settings.is_some()
    }

    pub fn workspaces(&self) -> usize {
        self.backup.store.workspaces.len()
    }

    /// Standalone sessions, not the members of a multi-session.
    pub fn sessions(&self) -> usize {
        self.backup
            .store
            .sessions
            .iter()
            .filter(|s| s.multi_session_id.is_none())
            .count()
    }

    pub fn multi_sessions(&self) -> usize {
        self.backup.store.multi_sessions.len()
    }

    pub fn teams(&self) -> usize {
        self.backup
            .teams
            .keys()
            .filter(|k| k.ends_with("/team.json"))
            .count()
    }

    pub fn memory_files(&self) -> usize {
        self.backup.memory.len()
    }

    pub fn schedules(&self) -> usize {
        self.backup.schedules.len()
    }

    pub fn prompt_files(&self) -> usize {
        self.backup.prompts.len()
    }
}

/// What an import did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportOutcome {
    pub counts: BackupImportCounts,
    pub settings_replaced: bool,
    pub team_files_added: usize,
    pub memory_files_added: usize,
    /// Tasks whose id was not in `schedules.json` yet.
    pub schedules_added: usize,
    /// Prompt files written: new ones, and ones that still held the bundled text.
    pub prompt_files_added: usize,
    /// Providers whose diff review choice was added.
    pub review_prefs_added: usize,
    /// All the diff review choices after the merge, when any was added.
    pub updated_review_prefs: Option<ReviewPrefs>,
    /// Files that could not be written after the database import succeeded.
    pub warnings: Vec<String>,
}

/// What an export wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportSummary {
    pub sessions: usize,
    pub multi_sessions: usize,
    pub bytes: usize,
}

// ---- export ----------------------------------------------------------------------------------

/// Writes the backup to `target`. Settings, team, memory and prompt files are read off the async
/// worker.
pub async fn export_to_path(
    writer: &WriterHandle,
    reader: &StoreReader,
    paths: &BackupPaths,
    target: &Path,
) -> Result<ExportSummary, String> {
    xade_runtime::flush(writer).await;
    let mut store = reader
        .export_backup()
        .await
        .map_err(|e| (crate::i18n::t().settings.backup_err_read_conversations)(&e.to_string()))?;
    for m in &mut store.messages {
        if m.role == Role::Assistant {
            m.content_text = xade_core::checks::plain_text(&m.content_text);
        }
    }
    for tm in &mut store.team_messages {
        if matches!(tm.kind, TeamMessageKind::Broadcast { .. }) {
            tm.content_text = xade_core::checks::plain_text(&tm.content_text);
        }
    }
    let (paths, target) = (paths.clone(), target.to_path_buf());
    tokio::task::spawn_blocking(move || {
        let backup = Backup {
            format: BACKUP_FORMAT.into(),
            format_version: BACKUP_FORMAT_VERSION,
            app_version: env!("CARGO_PKG_VERSION").into(),
            schema_version: xade_store::SCHEMA_VERSION,
            exported_at: OffsetDateTime::now_utc()
                .format(&Rfc3339)
                .unwrap_or_default(),
            settings: read_optional(&paths.settings)?,
            store,
            teams: read_teams(&paths.teams_dir)?,
            memory: read_markdown_dir(&paths.memory_dir)?,
            schedules: read_schedules(&paths.schedules)?,
            prompts: read_markdown_dir(&paths.prompts_dir)?,
            review_prefs: read_optional(&paths.review_prefs)?,
        };
        let json = serde_json::to_string_pretty(&backup)
            .map_err(|e| (crate::i18n::t().settings.backup_err_encode)(&e.to_string()))?;
        write_atomic(&target, &json).map_err(|e| {
            (crate::i18n::t().settings.backup_err_write)(
                &target.display().to_string(),
                &e.to_string(),
            )
        })?;
        Ok(ExportSummary {
            sessions: backup
                .store
                .sessions
                .iter()
                .filter(|s| s.multi_session_id.is_none())
                .count(),
            multi_sessions: backup.store.multi_sessions.len(),
            bytes: json.len(),
        })
    })
    .await
    .map_err(|e| (crate::i18n::t().settings.backup_err_export_stopped)(&e.to_string()))?
}

fn read_optional(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err((crate::i18n::t().settings.backup_err_read)(
            &path.display().to_string(),
            &e.to_string(),
        )),
    }
}

/// The entries of `dir` that are not hidden (so no `.lock`), sorted; a missing folder has none.
fn visible_entries(dir: &Path) -> Result<Vec<std::fs::DirEntry>, String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err((crate::i18n::t().settings.backup_err_read)(
                &dir.display().to_string(),
                &e.to_string(),
            ))
        }
    };
    let mut found: Vec<_> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_str().is_some_and(|n| !n.starts_with('.')))
        .collect();
    found.sort_by_key(std::fs::DirEntry::file_name);
    Ok(found)
}

fn read_schedules(path: &Path) -> Result<Vec<ScheduledTask>, String> {
    ScheduleStore::new(path.to_path_buf()).load().map_err(|e| {
        (crate::i18n::t().settings.backup_err_read)(&path.display().to_string(), &e.to_string())
    })
}

fn read_teams(dir: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for folder in visible_entries(dir)?.iter().filter(|e| e.path().is_dir()) {
        let Some(name) = folder.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        for file in TEAM_FILES {
            if let Some(text) = read_optional(&folder.path().join(file))? {
                out.insert(format!("{name}/{file}"), text);
            }
        }
    }
    Ok(out)
}

/// The visible `*.md` files of `dir` by name; a missing folder has none.
fn read_markdown_dir(dir: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for file in visible_entries(dir)? {
        let path = file.path();
        let Some(name) = file.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !name.ends_with(".md") || !path.is_file() {
            continue;
        }
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                out.insert(name, text);
            }
            // A file that is not text is not memory Xade Code wrote.
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                tracing::warn!(path = %path.display(), "markdown file skipped: not UTF-8");
            }
            Err(e) => {
                return Err((crate::i18n::t().settings.backup_err_read)(
                    &path.display().to_string(),
                    &e.to_string(),
                ))
            }
        }
    }
    Ok(out)
}

// ---- validation ------------------------------------------------------------------------------

/// Reads and checks `path` in full. Every error is worded for the user and nothing was changed.
pub fn read_and_validate(path: &Path) -> Result<ValidatedBackup, String> {
    let t = &crate::i18n::t().settings;
    let text = std::fs::read_to_string(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::InvalidData => t.backup_corrupt.to_string(),
        _ => (t.backup_err_read)(&path.display().to_string(), &e.to_string()),
    })?;
    validate_text(&text)
}

fn validate_text(text: &str) -> Result<ValidatedBackup, String> {
    let t = &crate::i18n::t().settings;
    let value: Value = serde_json::from_str(text).map_err(|_| t.backup_corrupt.to_string())?;
    let obj = value
        .as_object()
        .ok_or_else(|| t.backup_corrupt.to_string())?;

    if obj.get("format").and_then(Value::as_str) != Some(BACKUP_FORMAT) {
        return Err(t.backup_not_a_backup.into());
    }
    let version = obj
        .get("format_version")
        .and_then(Value::as_u64)
        .filter(|v| *v > 0)
        .ok_or_else(|| t.backup_no_format_version.to_string())?;
    if version > u64::from(BACKUP_FORMAT_VERSION) {
        return Err((t.backup_newer_format)(
            version,
            u64::from(BACKUP_FORMAT_VERSION),
        ));
    }
    let schema = obj
        .get("schema_version")
        .and_then(Value::as_u64)
        .filter(|v| *v > 0)
        .ok_or_else(|| t.backup_no_schema_version.to_string())?;
    if schema > u64::from(xade_store::SCHEMA_VERSION) {
        return Err((t.backup_newer_schema)(
            schema,
            u64::from(xade_store::SCHEMA_VERSION),
        ));
    }

    let backup: Backup =
        serde_json::from_value(value).map_err(|e| (t.backup_incompatible)(&e.to_string()))?;

    if let Some(settings) = &backup.settings {
        crate::settings::config::Config::parse(settings)
            .map_err(|e| (t.backup_settings_invalid)(&e.to_string()))?;
    }
    check_references(&backup.store)?;
    check_files(&backup)?;
    Ok(ValidatedBackup { backup })
}

fn damaged(what: &str) -> String {
    (crate::i18n::t().settings.backup_damaged)(what)
}

/// Every id a row points at is in the file, and nothing repeats that the database keeps unique.
fn check_references(store: &StoreBackup) -> Result<(), String> {
    let t = &crate::i18n::t().settings;
    let mut workspaces = HashSet::new();
    for w in &store.workspaces {
        if !workspaces.insert(w.id) {
            return Err(damaged(t.backup_damaged_workspace_twice));
        }
    }
    let mut multis = HashSet::new();
    for m in &store.multi_sessions {
        if !multis.insert(m.id) {
            return Err(damaged(t.backup_damaged_multi_twice));
        }
        if !workspaces.contains(&m.workspace_id) {
            return Err(damaged(t.backup_damaged_multi_no_workspace));
        }
    }
    let mut sessions = HashSet::new();
    let mut handles = HashSet::new();
    for s in &store.sessions {
        if !sessions.insert(s.id) {
            return Err(damaged(t.backup_damaged_session_twice));
        }
        if !workspaces.contains(&s.workspace_id) {
            return Err(damaged(t.backup_damaged_session_no_workspace));
        }
        if let Some(multi) = s.multi_session_id {
            if !multis.contains(&multi) {
                return Err(damaged(t.backup_damaged_member_no_multi));
            }
            let handle = s.agent_handle.as_deref().unwrap_or_default();
            if handle.is_empty() || !handles.insert((multi, handle)) {
                return Err(damaged(t.backup_damaged_member_name));
            }
        }
    }
    let mut msg_positions = HashSet::new();
    for m in &store.messages {
        if !sessions.contains(&m.session_id) {
            return Err(damaged(t.backup_damaged_message_no_session));
        }
        if !msg_positions.insert((m.session_id, m.seq)) {
            return Err(damaged(t.backup_damaged_message_position));
        }
    }
    let mut feed = HashSet::new();
    for tm in &store.team_messages {
        if !multis.contains(&tm.multi_session_id) {
            return Err(damaged(t.backup_damaged_team_message_no_multi));
        }
        if !feed.insert((tm.multi_session_id, tm.seq)) {
            return Err(damaged(t.backup_damaged_feed_position));
        }
    }
    Ok(())
}

/// A path part that stays inside its folder: no separators, no `..`, not hidden.
fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('.')
        && !name.contains(['/', '\\', '\0', ':'])
        && !name.contains("..")
}

fn check_files(backup: &Backup) -> Result<(), String> {
    let t = &crate::i18n::t().settings;
    let unsafe_path = |key: &str| (t.backup_unsafe_name)(key);
    for (key, text) in &backup.teams {
        let ok = key
            .split_once('/')
            .is_some_and(|(dir, file)| safe_name(dir) && TEAM_FILES.contains(&file));
        if !ok {
            return Err(unsafe_path(key));
        }
        if key.ends_with("/team.json") {
            serde_json::from_str::<SavedTeam>(text)
                .map_err(|e| (t.backup_team_invalid)(&e.to_string()))?;
        }
    }
    for key in backup.memory.keys().chain(backup.prompts.keys()) {
        if !safe_name(key) || !key.ends_with(".md") {
            return Err(unsafe_path(key));
        }
    }
    if let Some(text) = &backup.review_prefs {
        review::parse_prefs(text).map_err(|e| (t.backup_review_prefs_invalid)(&e))?;
    }
    Ok(())
}

// ---- import ----------------------------------------------------------------------------------

/// Applies a validated backup. Blocking: call it off the UI thread.
///
/// The database goes first and is all or nothing; when it fails no file is touched. Then
/// `settings.json` is replaced (the old one is kept as `settings.json.bak`), and team and memory
/// files are added where there is none: an existing file is never overwritten. A prompt file is
/// also replaced while it still holds the bundled text, which a fresh install has just written.
pub fn apply_import(
    writer: &WriterHandle,
    validated: ValidatedBackup,
    paths: &BackupPaths,
) -> Result<ImportOutcome, String> {
    let t = &crate::i18n::t().settings;
    let Backup {
        settings,
        store,
        teams,
        memory,
        schedules,
        prompts,
        review_prefs,
        ..
    } = validated.backup;

    let (reply, done) = std::sync::mpsc::channel();
    writer
        .send(WriteOp::ImportBackup {
            backup: store,
            reply,
        })
        .map_err(|e| (t.backup_db_unavailable)(&e.to_string()))?;
    let counts = done
        .recv()
        .map_err(|_| t.backup_db_stopped.to_string())?
        .map_err(|e| (t.backup_import_failed)(&e.to_string()))?;

    let mut outcome = ImportOutcome {
        counts,
        ..ImportOutcome::default()
    };
    if let Some(text) = settings {
        match replace_settings(&paths.settings, &text) {
            Ok(()) => outcome.settings_replaced = true,
            Err(e) => outcome.warnings.push(e),
        }
    }
    outcome.team_files_added = add_missing(&paths.teams_dir, &teams, &mut outcome.warnings);
    outcome.memory_files_added = add_missing(&paths.memory_dir, &memory, &mut outcome.warnings);
    outcome.schedules_added = merge_schedules(&paths.schedules, schedules, &mut outcome.warnings);
    outcome.prompt_files_added = merge_prompts(&paths.prompts_dir, &prompts, &mut outcome.warnings);
    (outcome.review_prefs_added, outcome.updated_review_prefs) =
        merge_review_prefs(&paths.review_prefs, review_prefs, &mut outcome.warnings);
    Ok(outcome)
}

/// Writes the prompt files `dir` lacks, and those that still hold the bundled text (a fresh
/// install seeds them) over it; the count written. A prompt the user changed is kept.
fn merge_prompts(
    dir: &Path,
    files: &BTreeMap<String, String>,
    warnings: &mut Vec<String>,
) -> usize {
    let t = &crate::i18n::t().settings;
    let mut added = 0;
    for (key, text) in files {
        let path = dir.join(key);
        if path.exists() {
            match std::fs::read_to_string(&path) {
                Ok(existing) if existing == *text => continue,
                Ok(existing) if config::bundled_default(key) == Some(existing.as_str()) => {}
                Ok(_) => continue,
                Err(e) => {
                    warnings.push((t.backup_err_read)(
                        &path.display().to_string(),
                        &e.to_string(),
                    ));
                    continue;
                }
            }
        }
        match write_atomic(&path, text) {
            Ok(()) => added += 1,
            Err(e) => warnings.push((t.backup_err_write)(
                &path.display().to_string(),
                &e.to_string(),
            )),
        }
    }
    added
}

/// Adds the providers' diff review choices that `path` lacks; how many, and every choice after
/// the merge when any was added. A choice already made is kept, and an unreadable file is left
/// alone.
fn merge_review_prefs(
    path: &Path,
    incoming: Option<String>,
    warnings: &mut Vec<String>,
) -> (usize, Option<ReviewPrefs>) {
    let Some(incoming) = incoming else {
        return (0, None);
    };
    let t = &crate::i18n::t().settings;
    let incoming = match review::parse_prefs(&incoming) {
        Ok(prefs) => prefs,
        Err(e) => {
            warnings.push((t.backup_review_prefs_invalid)(&e));
            return (0, None);
        }
    };
    let mut prefs = match std::fs::read_to_string(path) {
        Ok(text) => match review::parse_prefs(&text) {
            Ok(prefs) => prefs,
            Err(e) => {
                warnings.push((t.backup_err_read)(&path.display().to_string(), &e));
                return (0, None);
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => ReviewPrefs::new(),
        Err(e) => {
            warnings.push((t.backup_err_read)(
                &path.display().to_string(),
                &e.to_string(),
            ));
            return (0, None);
        }
    };
    let before = prefs.len();
    for (provider, choice) in incoming {
        prefs.entry(provider).or_insert(choice);
    }
    let added = prefs.len() - before;
    if added == 0 {
        return (0, None);
    }
    match review::save_prefs(path, &prefs) {
        Ok(()) => (added, Some(prefs)),
        Err(e) => {
            warnings.push((t.backup_err_write)(
                &path.display().to_string(),
                &e.to_string(),
            ));
            (0, None)
        }
    }
}

/// Adds the tasks whose id `path` does not hold yet; the count added. A task that would never
/// run (invalid) is skipped, and an unreadable `schedules.json` is left alone.
fn merge_schedules(path: &Path, incoming: Vec<ScheduledTask>, warnings: &mut Vec<String>) -> usize {
    if incoming.is_empty() {
        return 0;
    }
    let t = &crate::i18n::t().settings;
    let store = ScheduleStore::new(path.to_path_buf());
    let mut tasks = match store.load() {
        Ok(tasks) => tasks,
        Err(e) => {
            warnings.push((t.backup_err_read)(
                &path.display().to_string(),
                &e.to_string(),
            ));
            return 0;
        }
    };
    let mut known: HashSet<ScheduleId> = tasks.iter().map(|task| task.id).collect();
    let before = tasks.len();
    for task in incoming {
        if let Err(e) = task.validate() {
            tracing::warn!(error = %e, "scheduled task skipped on import");
        } else if known.insert(task.id) {
            tasks.push(task);
        }
    }
    let added = tasks.len() - before;
    if added == 0 {
        return 0;
    }
    match store.save_all(&tasks) {
        Ok(()) => added,
        Err(e) => {
            warnings.push((t.backup_err_write)(
                &path.display().to_string(),
                &e.to_string(),
            ));
            0
        }
    }
}

fn replace_settings(path: &Path, text: &str) -> Result<(), String> {
    if path.exists() {
        let backup = path.with_file_name(SETTINGS_BACKUP);
        std::fs::copy(path, &backup).map_err(|e| {
            (crate::i18n::t().settings.backup_settings_not_kept)(SETTINGS_BACKUP, &e.to_string())
        })?;
    }
    let mut text = text.to_string();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    write_atomic(path, &text)
        .map_err(|e| (crate::i18n::t().settings.backup_settings_not_imported)(&e.to_string()))
}

/// Writes each `files` entry (`key` relative to `dir`) that does not exist yet; the count written.
fn add_missing(dir: &Path, files: &BTreeMap<String, String>, warnings: &mut Vec<String>) -> usize {
    let mut added = 0;
    for (key, text) in files {
        let path = dir.join(key);
        if path.exists() {
            continue;
        }
        match write_atomic(&path, text) {
            Ok(()) => added += 1,
            Err(e) => warnings.push((crate::i18n::t().settings.backup_err_write)(
                &path.display().to_string(),
                &e.to_string(),
            )),
        }
    }
    added
}

/// Writes a sibling temp file and renames it over `path`, creating its folder.
fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut name = OsString::from(".");
    name.push(path.file_name().unwrap_or_default());
    name.push(format!(".{}.tmp", std::process::id()));
    let temp = path.with_file_name(name);
    let write = || {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temp, path)
    };
    write().inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    const NOT_A_BACKUP: &str = "This file is not a Xade Code backup.";
    const CORRUPT: &str = "The selected file is corrupt or not a valid JSON backup.";
    use std::future::Future;
    use xade_core::{
        Effort, Message, MultiSession, MultiSessionId, ProviderId, Role, Session, SessionId,
        SessionOrigin, TeamMessage, TeamMessageKind, UsageTotals, Workspace, WorkspaceId,
    };
    use xade_store::StoreWriter;

    fn block_on<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xade-backup-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A data folder with a database, settings, one saved team and two memory files.
    struct Data {
        dir: PathBuf,
        writer: WriterHandle,
        reader: StoreReader,
        paths: BackupPaths,
    }

    impl Data {
        fn new() -> Self {
            let dir = temp_dir();
            let db = dir.join("workspace.db");
            let writer = StoreWriter::spawn(&db).unwrap();
            let reader = StoreReader::open(&db).unwrap();
            Self {
                paths: BackupPaths::in_data_dir(&dir),
                dir,
                writer,
                reader,
            }
        }

        fn export(&self, name: &str) -> PathBuf {
            let target = self.dir.join(name);
            block_on(export_to_path(
                &self.writer,
                &self.reader,
                &self.paths,
                &target,
            ))
            .unwrap();
            target
        }
    }

    impl Drop for Data {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn ws(root: &str) -> Workspace {
        Workspace {
            id: WorkspaceId::new(),
            root_path: root.into(),
            display_name: "project".into(),
            last_opened_at: OffsetDateTime::now_utc(),
            is_open: true,
        }
    }

    fn session(ws: WorkspaceId, title: &str) -> Session {
        let now = OffsetDateTime::now_utc();
        Session {
            id: SessionId::new(),
            workspace_id: ws,
            provider_id: ProviderId::Claude,
            provider_session_id: None,
            origin: SessionOrigin::Xade,
            title: title.into(),
            preview_snippet: String::new(),
            model_id: "sonnet".into(),
            effort: Effort::Default,
            sent_model_id: String::new(),
            sent_effort: Effort::Default,
            auto_mode: false,
            checks_enabled: true,
            checks_announced: true,
            instructed_session: None,
            usage: UsageTotals::default(),
            created_at: now,
            updated_at: now,
            multi_session_id: None,
            agent_handle: None,
            schedule_status: None,
            archived: false,
            worktree_path: None,
            worktree_landed_at: None,
        }
    }

    fn message(session: SessionId, text: &str) -> Message {
        Message {
            id: uuid::Uuid::new_v4(),
            session_id: session,
            seq: 1,
            role: Role::User,
            content_text: text.into(),
            thinking_text: None,
            tool_name: None,
            tool_use_id: None,
            tool_payload_json: None,
            is_error: false,
            created_at: OffsetDateTime::now_utc(),
            provider_id: None,
            sender_handle: None,
            starts_turn: false,
        }
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    const TEAM_JSON: &str = r#"{"id":"11111111-2222-3333-4444-555555555555","name":"Duo","members":[{"provider_id":"claude","model_id":"opus"}]}"#;

    /// Fills `data` with one workspace, a chat, a multi-session and the files a backup covers.
    fn fill(data: &Data) -> (SessionId, MultiSessionId) {
        let w = ws("/tmp/backup-project");
        let s = session(w.id, "Quokka chat");
        let sid = s.id;
        data.writer
            .send(WriteOp::UpsertWorkspace(w.clone()))
            .unwrap();
        data.writer.send(WriteOp::InsertSession(s)).unwrap();
        data.writer
            .send(WriteOp::InsertMessage(message(
                sid,
                "tell me about quokkas",
            )))
            .unwrap();
        let mid = MultiSessionId::new();
        let now = OffsetDateTime::now_utc();
        let mut m = session(w.id, "opus-1");
        m.multi_session_id = Some(mid);
        m.agent_handle = Some("opus-1".into());
        data.writer
            .send(WriteOp::InsertMultiSession {
                multi: MultiSession {
                    id: mid,
                    workspace_id: w.id,
                    title: "Duo chat".into(),
                    preview_snippet: String::new(),
                    created_at: now,
                    updated_at: now,
                    team_id: None,
                    archived: false,
                    roles: Vec::new(),
                    style: None,

                    inline_instructions: None,
                },
                members: vec![m],
            })
            .unwrap();
        data.writer
            .send(WriteOp::InsertTeamMessage(TeamMessage {
                id: uuid::Uuid::new_v4(),
                multi_session_id: mid,
                seq: 1,
                kind: TeamMessageKind::User {
                    target: None,
                    delivery: None,
                },
                content_text: "go".into(),
                created_at: now,
            }))
            .unwrap();
        write(&data.paths.settings, r#"{"font_size": 15}"#);
        write(
            &data.paths.teams_dir.join("duo-55555555/team.json"),
            TEAM_JSON,
        );
        write(
            &data.paths.teams_dir.join("duo-55555555/instructions.md"),
            "be brief",
        );
        write(&data.paths.memory_dir.join("global.md"), "- likes tabs\n");
        write(&data.paths.memory_dir.join(".lock"), "");
        (sid, mid)
    }

    fn envelope(edit: impl FnOnce(&mut Value)) -> String {
        let data = Data::new();
        fill(&data);
        let path = data.export("b.json");
        let mut value: Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        edit(&mut value);
        value.to_string()
    }

    fn rejects(edit: impl FnOnce(&mut Value)) -> String {
        validate_text(&envelope(edit)).unwrap_err()
    }

    #[test]
    fn export_shows_checks_as_a_plain_list() {
        let data = Data::new();
        let (sid, _) = fill(&data);
        let mut m = message(
            sid,
            "Done.\n\n```checks\nfail | e2e | Opens a session | npm run e2e\n```",
        );
        m.id = uuid::Uuid::new_v4();
        m.seq = 2;
        m.role = Role::Assistant;
        data.writer.send(WriteOp::InsertMessage(m)).unwrap();
        let path = data.export("checks.json");
        let value: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let text = value["store"]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["content_text"].as_str())
            .find(|t| t.contains("Done."))
            .expect("assistant text");
        assert_eq!(text, "Done.\n\nFailed: e2e, Opens a session");
        assert!(!text.contains("```checks"));
    }

    #[test]
    fn export_then_validate_then_import_restores_everything_in_a_fresh_folder() {
        let src = Data::new();
        fill(&src);
        let file = src.export("backup.json");

        let validated = read_and_validate(&file).unwrap();
        assert_eq!(validated.app_version(), env!("CARGO_PKG_VERSION"));
        assert!(validated.has_settings());
        assert_eq!(
            (
                validated.workspaces(),
                validated.sessions(),
                validated.multi_sessions()
            ),
            (1, 1, 1)
        );
        assert_eq!((validated.teams(), validated.memory_files()), (1, 1));

        let dest = Data::new();
        let outcome = apply_import(&dest.writer, validated, &dest.paths).unwrap();
        assert_eq!(outcome.counts.workspaces_added, 1);
        assert_eq!(outcome.counts.sessions_added, 1);
        assert_eq!(outcome.counts.multi_sessions_added, 1);
        assert!(outcome.settings_replaced && outcome.warnings.is_empty());
        assert_eq!(
            (outcome.team_files_added, outcome.memory_files_added),
            (2, 1)
        );

        dest.writer.flush().unwrap();
        let (a, b) = (
            block_on(src.reader.export_backup()).unwrap(),
            block_on(dest.reader.export_backup()).unwrap(),
        );
        assert_eq!(a, b);
        assert_eq!(
            std::fs::read_to_string(&dest.paths.settings)
                .unwrap()
                .trim(),
            r#"{"font_size": 15}"#
        );
        assert_eq!(
            std::fs::read_to_string(dest.paths.teams_dir.join("duo-55555555/instructions.md"))
                .unwrap(),
            "be brief"
        );
        assert!(
            !dest.paths.memory_dir.join(".lock").exists(),
            "the lock file is not part of a backup"
        );
    }

    fn scheduled(title: &str) -> ScheduledTask {
        use xade_core::{Recurrence, ScheduleId};
        ScheduledTask {
            id: ScheduleId::new(),
            title: title.into(),
            prompt: "run the tests".into(),
            workspace_path: "/tmp/backup-project".into(),
            provider_id: ProviderId::Claude,
            model_id: "sonnet".into(),
            effort: Effort::Default,
            auto_approve: true,
            recurrence: Recurrence::Every { minutes: 30 },
            enabled: true,
            created_at: OffsetDateTime::now_utc(),
            last_run_at: None,
            last_session_id: None,
            last_outcome: None,
            last_error: None,
        }
    }

    #[test]
    fn schedules_and_a_scheduled_session_survive_a_round_trip_and_merge_by_id() {
        let src = Data::new();
        let (sid, _) = fill(&src);
        src.writer
            .send(WriteOp::SetSessionScheduleStatus {
                session_id: sid,
                status: xade_core::ScheduleStatus::Success,
            })
            .unwrap();
        let (nightly, weekly) = (scheduled("Nightly"), scheduled("Weekly"));
        ScheduleStore::new(src.paths.schedules.clone())
            .save_all(&[nightly.clone(), weekly.clone()])
            .unwrap();
        let validated = read_and_validate(&src.export("backup.json")).unwrap();
        assert_eq!(
            validated.backup.schedules,
            [nightly.clone(), weekly.clone()]
        );

        // A fresh folder gets both tasks and the session's status.
        let dest = Data::new();
        let outcome = apply_import(&dest.writer, validated.clone(), &dest.paths).unwrap();
        assert_eq!(outcome.schedules_added, 2);
        assert!(outcome.warnings.is_empty());
        dest.writer.flush().unwrap();
        assert_eq!(
            ScheduleStore::new(dest.paths.schedules.clone())
                .load()
                .unwrap(),
            [nightly.clone(), weekly.clone()]
        );
        let (restored, _) = block_on(dest.reader.load_session(sid)).unwrap();
        assert_eq!(
            restored.schedule_status,
            Some(xade_core::ScheduleStatus::Success)
        );

        // A folder with the same id keeps its own copy; only the new id is added.
        let other = Data::new();
        let mut mine = nightly.clone();
        mine.title = "Mine".into();
        ScheduleStore::new(other.paths.schedules.clone())
            .save_all(std::slice::from_ref(&mine))
            .unwrap();
        let outcome = apply_import(&other.writer, validated.clone(), &other.paths).unwrap();
        assert_eq!(outcome.schedules_added, 1);
        assert_eq!(
            ScheduleStore::new(other.paths.schedules.clone())
                .load()
                .unwrap(),
            [mine, weekly]
        );
        // Importing again adds nothing.
        let again = apply_import(&other.writer, validated, &other.paths).unwrap();
        assert_eq!(again.schedules_added, 0);
    }

    #[test]
    fn a_task_that_could_never_run_is_not_imported() {
        let src = Data::new();
        fill(&src);
        let mut bad = scheduled("Bad");
        bad.prompt = "  ".into();
        let good = scheduled("Good");
        ScheduleStore::new(src.paths.schedules.clone())
            .save_all(&[bad, good.clone()])
            .unwrap();
        let validated = read_and_validate(&src.export("backup.json")).unwrap();
        let dest = Data::new();
        assert_eq!(
            apply_import(&dest.writer, validated, &dest.paths)
                .unwrap()
                .schedules_added,
            1
        );
        assert_eq!(
            ScheduleStore::new(dest.paths.schedules.clone())
                .load()
                .unwrap(),
            [good]
        );
    }

    #[test]
    fn a_backup_from_before_scheduling_imports_without_schedules() {
        let mut value: Value = serde_json::from_str(&envelope(|_| {})).unwrap();
        let obj = value.as_object_mut().unwrap();
        assert!(obj.remove("schedules").is_some());
        for s in value["store"]["sessions"].as_array_mut().unwrap() {
            s.as_object_mut().unwrap().remove("schedule_status");
        }
        let validated = validate_text(&value.to_string()).unwrap();
        assert!(validated.backup.schedules.is_empty());

        let dest = Data::new();
        let outcome = apply_import(&dest.writer, validated, &dest.paths).unwrap();
        assert_eq!(outcome.schedules_added, 0);
        assert!(!dest.paths.schedules.exists());
        dest.writer.flush().unwrap();
        let restored = block_on(dest.reader.export_backup()).unwrap();
        assert!(!restored.sessions.is_empty());
        assert!(restored
            .sessions
            .iter()
            .all(|s| s.schedule_status.is_none()));
    }

    #[test]
    fn import_keeps_the_old_settings_as_a_bak_and_never_overwrites_memory() {
        let src = Data::new();
        fill(&src);
        let validated = read_and_validate(&src.export("backup.json")).unwrap();

        let dest = Data::new();
        write(&dest.paths.settings, r#"{"font_size": 11}"#);
        write(&dest.paths.memory_dir.join("global.md"), "- mine\n");
        let outcome = apply_import(&dest.writer, validated, &dest.paths).unwrap();
        assert_eq!(outcome.memory_files_added, 0);
        assert_eq!(
            std::fs::read_to_string(dest.paths.memory_dir.join("global.md")).unwrap(),
            "- mine\n"
        );
        assert_eq!(
            std::fs::read_to_string(dest.dir.join("settings.json.bak")).unwrap(),
            r#"{"font_size": 11}"#
        );
        assert!(std::fs::read_to_string(&dest.paths.settings)
            .unwrap()
            .contains("15"));
    }

    #[test]
    fn importing_twice_adds_no_conversations() {
        let src = Data::new();
        fill(&src);
        let file = src.export("backup.json");
        let dest = Data::new();
        apply_import(&dest.writer, read_and_validate(&file).unwrap(), &dest.paths).unwrap();
        let again =
            apply_import(&dest.writer, read_and_validate(&file).unwrap(), &dest.paths).unwrap();
        assert_eq!(
            (
                again.counts.sessions_added,
                again.counts.multi_sessions_added
            ),
            (0, 0)
        );
        assert_eq!(
            (
                again.counts.sessions_skipped,
                again.counts.multi_sessions_skipped
            ),
            (1, 1)
        );
    }

    #[test]
    fn a_backup_without_settings_leaves_settings_alone() {
        let text = envelope(|v| v["settings"] = Value::Null);
        let validated = validate_text(&text).unwrap();
        assert!(!validated.has_settings());
        let dest = Data::new();
        write(&dest.paths.settings, "keep");
        let outcome = apply_import(&dest.writer, validated, &dest.paths).unwrap();
        assert!(!outcome.settings_replaced);
        assert_eq!(
            std::fs::read_to_string(&dest.paths.settings).unwrap(),
            "keep"
        );
    }

    #[test]
    fn unreadable_and_corrupt_files_are_refused() {
        let dir = temp_dir();
        let missing = read_and_validate(&dir.join("nope.json")).unwrap_err();
        assert!(missing.starts_with("Could not read"), "{missing}");

        for text in ["{ not json", "[1, 2]", "42", ""] {
            let file = dir.join("c.json");
            std::fs::write(&file, text).unwrap();
            assert_eq!(read_and_validate(&file).unwrap_err(), CORRUPT);
        }
        let file = dir.join("bin.json");
        std::fs::write(&file, [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(read_and_validate(&file).unwrap_err(), CORRUPT);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn another_json_file_is_not_a_backup() {
        assert_eq!(validate_text("{}").unwrap_err(), NOT_A_BACKUP);
        assert_eq!(
            validate_text(r#"{"format":"something-else"}"#).unwrap_err(),
            NOT_A_BACKUP
        );
        assert_eq!(rejects(|v| v["format"] = Value::from(7)), NOT_A_BACKUP);
    }

    #[test]
    fn a_newer_or_missing_format_version_is_refused_with_advice() {
        let newer = rejects(|v| v["format_version"] = Value::from(BACKUP_FORMAT_VERSION + 1));
        assert!(newer.contains("Update Xade Code"), "{newer}");
        for bad in [Value::from(0), Value::from("1"), Value::Null] {
            let msg = rejects(|v| v["format_version"] = bad);
            assert!(msg.contains("format version"), "{msg}");
        }
        let msg = rejects(|v| {
            v.as_object_mut().unwrap().remove("format_version");
        });
        assert!(msg.contains("format version"), "{msg}");
    }

    #[test]
    fn a_newer_database_schema_is_refused_with_advice() {
        let msg = rejects(|v| v["schema_version"] = Value::from(xade_store::SCHEMA_VERSION + 1));
        assert!(msg.contains("newer database version") && msg.contains("Update Xade Code"));
    }

    #[test]
    fn a_wrongly_shaped_store_is_refused() {
        let msg = rejects(|v| v["store"]["sessions"] = Value::from("nope"));
        assert!(msg.contains("damaged or incompatible"), "{msg}");
        let msg = rejects(|v| {
            v.as_object_mut().unwrap().remove("store");
        });
        assert!(msg.contains("damaged or incompatible"), "{msg}");
    }

    #[test]
    fn invalid_settings_are_refused_before_anything_is_written() {
        let msg = rejects(|v| v["settings"] = Value::from("{ not json"));
        assert!(msg.contains("settings in this backup are invalid"), "{msg}");
        let msg = rejects(|v| v["settings"] = Value::from(r#"{"theme_light": 3}"#));
        assert!(msg.contains("settings in this backup are invalid"), "{msg}");
    }

    #[test]
    fn rows_pointing_at_nothing_are_refused() {
        fn missing() -> Value {
            Value::from(uuid::Uuid::new_v4().to_string())
        }
        type Edit = Box<dyn FnOnce(&mut Value)>;
        let cases: [(&str, Edit); 5] = [
            (
                "session",
                Box::new(|v| v["store"]["sessions"][0]["workspace_id"] = missing()),
            ),
            (
                "multi-session points",
                Box::new(|v| v["store"]["multi_sessions"][0]["workspace_id"] = missing()),
            ),
            (
                "member session",
                Box::new(|v| {
                    let sessions = v["store"]["sessions"].as_array_mut().unwrap();
                    let member = sessions
                        .iter_mut()
                        .find(|s| !s["multi_session_id"].is_null())
                        .unwrap();
                    member["multi_session_id"] = missing();
                }),
            ),
            (
                "message",
                Box::new(|v| v["store"]["messages"][0]["session_id"] = missing()),
            ),
            (
                "team message",
                Box::new(|v| v["store"]["team_messages"][0]["multi_session_id"] = missing()),
            ),
        ];
        for (what, edit) in cases {
            let msg = rejects(edit);
            assert!(
                msg.contains("damaged") && msg.contains(what),
                "{what}: {msg}"
            );
        }
    }

    #[test]
    fn repeated_ids_are_refused() {
        let msg = rejects(|v| {
            let first = v["store"]["sessions"][0].clone();
            v["store"]["sessions"].as_array_mut().unwrap().push(first);
        });
        assert!(msg.contains("a session appears twice"), "{msg}");
    }

    #[test]
    fn unsafe_team_and_memory_paths_are_refused() {
        let bad_teams = [
            "../evil/team.json",
            "x/../team.json",
            "/abs/team.json",
            ".hidden/team.json",
            "a\\b/team.json",
            "team.json",
            "a/b/team.json",
            "dir/other.json",
            "dir/",
            "",
        ];
        for key in bad_teams {
            let msg = rejects(|v| v["teams"][key] = Value::from(TEAM_JSON));
            assert!(msg.contains("unsafe name"), "{key}: {msg}");
        }
        for key in [
            "../x.md",
            "a/b.md",
            "a\\b.md",
            ".hidden.md",
            "notes.txt",
            "..md",
            ".md",
            "",
        ] {
            let msg = rejects(|v| v["memory"][key] = Value::from("x"));
            assert!(msg.contains("unsafe name"), "{key}: {msg}");
        }
    }

    #[test]
    fn a_broken_team_roster_is_refused() {
        let msg = rejects(|v| v["teams"]["duo-55555555/team.json"] = Value::from("{}"));
        assert!(msg.contains("team in this backup is invalid"), "{msg}");
    }

    #[test]
    fn a_failed_database_import_writes_no_file() {
        let src = Data::new();
        fill(&src);
        let mut backup = read_and_validate(&src.export("b.json")).unwrap().backup;
        // Validation refuses this; built by hand it breaks the database's unique feed position.
        let mut twin = backup.store.team_messages[0].clone();
        twin.id = uuid::Uuid::new_v4();
        backup.store.team_messages.push(twin);

        let dest = Data::new();
        write(&dest.paths.settings, "mine");
        let err = apply_import(&dest.writer, ValidatedBackup { backup }, &dest.paths).unwrap_err();
        assert!(err.contains("nothing was changed"), "{err}");
        assert_eq!(
            std::fs::read_to_string(&dest.paths.settings).unwrap(),
            "mine"
        );
        assert!(!dest.dir.join("settings.json.bak").exists());
        assert!(!dest.paths.teams_dir.exists() && !dest.paths.memory_dir.exists());
        dest.writer.flush().unwrap();
        let got = block_on(dest.reader.export_backup()).unwrap();
        assert!(got.sessions.is_empty() && got.workspaces.is_empty());
    }

    #[test]
    fn the_exported_file_never_holds_credentials_paths_or_lock_files() {
        let src = Data::new();
        fill(&src);
        let text = std::fs::read_to_string(src.export("backup.json")).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        let keys: Vec<_> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        for key in [
            "format",
            "format_version",
            "app_version",
            "schema_version",
            "exported_at",
            "settings",
            "store",
            "teams",
            "memory",
            "schedules",
            "prompts",
            "review_prefs",
        ] {
            assert!(keys.contains(&key), "{key}");
        }
        assert!(!text.contains(".lock"));
    }

    fn prefs(entries: &[(ProviderId, &str, Effort)]) -> ReviewPrefs {
        entries
            .iter()
            .map(|(p, m, e)| (*p, ((*m).to_string(), *e)))
            .collect()
    }

    /// Saves `entries` as the `review_prefs.json` of `data`.
    fn save_prefs_of(data: &Data, entries: &[(ProviderId, &str, Effort)]) {
        review::save_prefs(&data.paths.review_prefs, &prefs(entries)).unwrap();
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn prompt_files_and_review_choices_survive_a_round_trip_and_import_once() {
        let src = Data::new();
        fill(&src);
        write(&src.paths.prompts_dir.join("fork-handoff.md"), "my handoff");
        write(&src.paths.prompts_dir.join("extra.md"), "my extra");
        write(&src.paths.prompts_dir.join("notes.txt"), "not a prompt");
        write(&src.paths.prompts_dir.join(".hidden.md"), "hidden");
        let chosen = [
            (ProviderId::Claude, "opus", Effort::High),
            (ProviderId::Codex, "gpt", Effort::Default),
        ];
        save_prefs_of(&src, &chosen);
        let validated = read_and_validate(&src.export("backup.json")).unwrap();
        assert_eq!(validated.prompt_files(), 2);

        let dest = Data::new();
        let outcome = apply_import(&dest.writer, validated.clone(), &dest.paths).unwrap();
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        assert_eq!(
            (outcome.prompt_files_added, outcome.review_prefs_added),
            (2, 2)
        );
        assert_eq!(outcome.updated_review_prefs, Some(prefs(&chosen)));
        assert_eq!(
            read(&dest.paths.prompts_dir.join("fork-handoff.md")),
            "my handoff"
        );
        assert_eq!(read(&dest.paths.prompts_dir.join("extra.md")), "my extra");
        assert!(!dest.paths.prompts_dir.join("notes.txt").exists());
        assert!(!dest.paths.prompts_dir.join(".hidden.md").exists());
        assert_eq!(review::load_prefs(&dest.paths.review_prefs), prefs(&chosen));

        // The same file again adds nothing.
        let again = apply_import(&dest.writer, validated, &dest.paths).unwrap();
        assert_eq!((again.prompt_files_added, again.review_prefs_added), (0, 0));
        assert_eq!(again.updated_review_prefs, None);
    }

    #[test]
    fn a_prompt_over_the_untouched_bundled_text_is_restored_and_an_edited_one_is_kept() {
        let src = Data::new();
        fill(&src);
        write(
            &src.paths.prompts_dir.join("fork-handoff.md"),
            "custom handoff",
        );
        write(
            &src.paths.prompts_dir.join("diff-review.md"),
            "custom review",
        );
        write(
            &src.paths.prompts_dir.join("fork-resume.md"),
            "custom resume",
        );
        let validated = read_and_validate(&src.export("backup.json")).unwrap();

        // A fresh install seeded the defaults; the user edited one prompt since.
        let dest = Data::new();
        config::ensure_default_prompts(&dest.dir);
        write(&dest.paths.prompts_dir.join("diff-review.md"), "mine");
        let resume = dest.paths.prompts_dir.join("fork-resume.md");
        std::fs::write(&resume, "custom resume").unwrap();
        let outcome = apply_import(&dest.writer, validated, &dest.paths).unwrap();
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        // Only the untouched default was replaced: not the edited one, not the identical one.
        assert_eq!(outcome.prompt_files_added, 1);
        assert_eq!(
            read(&dest.paths.prompts_dir.join("fork-handoff.md")),
            "custom handoff"
        );
        assert_eq!(read(&dest.paths.prompts_dir.join("diff-review.md")), "mine");
        assert_eq!(read(&resume), "custom resume");
    }

    #[test]
    fn imported_review_choices_never_replace_one_already_made() {
        let src = Data::new();
        fill(&src);
        save_prefs_of(
            &src,
            &[
                (ProviderId::Claude, "opus", Effort::High),
                (ProviderId::Codex, "gpt", Effort::Low),
            ],
        );
        let validated = read_and_validate(&src.export("backup.json")).unwrap();

        let dest = Data::new();
        let mine = [(ProviderId::Claude, "sonnet", Effort::Default)];
        save_prefs_of(&dest, &mine);
        let outcome = apply_import(&dest.writer, validated.clone(), &dest.paths).unwrap();
        assert_eq!(outcome.review_prefs_added, 1);
        let merged = prefs(&[
            (ProviderId::Claude, "sonnet", Effort::Default),
            (ProviderId::Codex, "gpt", Effort::Low),
        ]);
        assert_eq!(outcome.updated_review_prefs, Some(merged.clone()));
        assert_eq!(review::load_prefs(&dest.paths.review_prefs), merged);

        let again = apply_import(&dest.writer, validated, &dest.paths).unwrap();
        assert_eq!(again.review_prefs_added, 0);
        assert_eq!(again.updated_review_prefs, None);
    }

    #[test]
    fn an_unreadable_local_review_file_is_left_alone() {
        let src = Data::new();
        fill(&src);
        save_prefs_of(&src, &[(ProviderId::Claude, "opus", Effort::High)]);
        let validated = read_and_validate(&src.export("backup.json")).unwrap();
        let dest = Data::new();
        write(&dest.paths.review_prefs, "{ not json");
        let outcome = apply_import(&dest.writer, validated, &dest.paths).unwrap();
        assert_eq!(outcome.review_prefs_added, 0);
        assert_eq!(outcome.warnings.len(), 1, "{:?}", outcome.warnings);
        assert_eq!(read(&dest.paths.review_prefs), "{ not json");
    }

    #[test]
    fn unsafe_prompt_names_and_broken_review_choices_are_refused() {
        for key in [
            "../x.md",
            "a/b.md",
            "a\\b.md",
            ".hidden.md",
            "notes.txt",
            "..md",
            ".md",
            "",
        ] {
            let msg = rejects(|v| v["prompts"][key] = Value::from("x"));
            assert!(msg.contains("unsafe name"), "{key}: {msg}");
        }
        for text in [
            "{ not json",
            "[1]",
            r#"{"claude":{"model":3}}"#,
            r#"{"nobody":{"model":"m","effort":"high"}}"#,
        ] {
            let msg = rejects(|v| v["review_prefs"] = Value::from(text));
            assert!(msg.contains("diff review choices"), "{text}: {msg}");
        }
    }

    #[test]
    fn a_backup_without_checks_enabled_imports_with_checks_on() {
        let mut value: Value = serde_json::from_str(&envelope(|_| {})).unwrap();
        for session in value["store"]["sessions"].as_array_mut().unwrap() {
            assert!(session
                .as_object_mut()
                .unwrap()
                .remove("checks_enabled")
                .is_some());
        }
        let validated = validate_text(&value.to_string()).unwrap();
        let dest = Data::new();
        apply_import(&dest.writer, validated, &dest.paths).unwrap();
        dest.writer.flush().unwrap();
        let store = block_on(dest.reader.export_backup()).unwrap();
        assert!(!store.sessions.is_empty());
        assert!(store.sessions.iter().all(|s| s.checks_enabled));
    }

    #[test]
    fn a_backup_from_before_prompts_were_covered_imports_cleanly() {
        let mut value: Value = serde_json::from_str(&envelope(|_| {})).unwrap();
        let obj = value.as_object_mut().unwrap();
        assert!(obj.remove("prompts").is_some());
        assert!(obj.remove("review_prefs").is_some());
        let validated = validate_text(&value.to_string()).unwrap();
        assert_eq!(validated.prompt_files(), 0);

        let dest = Data::new();
        let outcome = apply_import(&dest.writer, validated, &dest.paths).unwrap();
        assert!(outcome.warnings.is_empty());
        assert_eq!(
            (outcome.prompt_files_added, outcome.review_prefs_added),
            (0, 0)
        );
        assert_eq!(outcome.updated_review_prefs, None);
        assert!(!dest.paths.prompts_dir.exists() && !dest.paths.review_prefs.exists());
    }
}
