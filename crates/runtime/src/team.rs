//! Saved teams on disk: `<data dir>/teams/<slug>-<id8>/` holds `team.json` (the roster) and the
//! user's `instructions.md`; the team's memory file lives with the other memory files. Every
//! change takes the memory folder's lock, so a copy or delete is whole across both folders.
//! Blocking: call it off the UI thread and off async workers.

use std::collections::HashSet;
use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};

use xade_core::team::{
    team_dir_name, team_id_suffix, team_memory_filename, team_memory_suffix, TEAM_MEMORY_PREFIX,
};
use xade_core::{
    clean_role, sanitize_handle, validate_team, SavedTeam, SavedTeamMember, TeamId,
    TeamValidationError, LEAD_ROLE,
};

use crate::fsutil;

const ROSTER_FILE: &str = "team.json";
const INSTRUCTIONS_FILE: &str = "instructions.md";

#[derive(Debug, thiserror::Error)]
pub enum TeamStoreError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error(transparent)]
    Invalid(#[from] TeamValidationError),
    #[error("That team no longer exists")]
    NotFound,
    #[error("instructions.md changed on disk since it was read")]
    Conflict,
}

fn io_at(path: &Path) -> impl FnOnce(io::Error) -> TeamStoreError + '_ {
    |source| TeamStoreError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// What tells two versions of a text apart, within this run.
fn content_hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// The folders under `teams_dir` whose name ends in `suffix`, sorted.
fn folders(teams_dir: &Path, suffix: &str) -> Result<Vec<PathBuf>, TeamStoreError> {
    let entries = match std::fs::read_dir(teams_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io_at(teams_dir)(e)),
    };
    let mut found: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| !n.starts_with('.') && n.ends_with(suffix))
        })
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    found.sort();
    Ok(found)
}

/// The roster in `folder`; `None` when there is none to read, which is logged.
fn roster(folder: &Path) -> Option<SavedTeam> {
    let path = folder.join(ROSTER_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                tracing::warn!(error = %e, path = %path.display(), "team not readable");
            }
            return None;
        }
    };
    serde_json::from_str(&text)
        .inspect_err(|e| tracing::warn!(error = %e, path = %path.display(), "team skipped"))
        .ok()
}

/// The folder and roster of team `id`.
pub(crate) fn find_team(
    teams_dir: &Path,
    id: TeamId,
) -> Result<(PathBuf, SavedTeam), TeamStoreError> {
    folders(teams_dir, &team_id_suffix(id))?
        .into_iter()
        .find_map(|folder| {
            let team = roster(&folder).filter(|t| t.id == id)?;
            Some((folder, team))
        })
        .ok_or(TeamStoreError::NotFound)
}

/// The team memory files of team `id` in `memory_dir`, sorted.
pub(crate) fn memory_files(memory_dir: &Path, id: TeamId) -> io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(memory_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let suffix = team_memory_suffix(id);
    let mut found: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with(TEAM_MEMORY_PREFIX) && n.ends_with(&suffix))
        })
        .map(|e| e.path())
        .collect();
    found.sort();
    Ok(found)
}

#[derive(Debug, Clone)]
pub struct TeamStore {
    teams_dir: PathBuf,
    memory_dir: PathBuf,
}

impl TeamStore {
    /// The store of the data folder `data_dir`.
    pub fn new(data_dir: &Path) -> Self {
        Self::beside(data_dir.join("memory"))
    }

    /// The store whose `teams` folder is the sibling of `memory_dir`.
    pub fn beside(memory_dir: PathBuf) -> Self {
        Self {
            teams_dir: memory_dir.with_file_name("teams"),
            memory_dir,
        }
    }

    /// Every readable team, by name then id.
    pub fn list(&self) -> Result<Vec<SavedTeam>, TeamStoreError> {
        let mut seen = HashSet::new();
        let mut teams: Vec<SavedTeam> = folders(&self.teams_dir, "")?
            .iter()
            .filter_map(|folder| roster(folder))
            // A folder copied by hand repeats its id: the first one counts.
            .filter(|team| seen.insert(team.id))
            .collect();
        teams.sort_by_cached_key(|t| (t.name.to_lowercase(), t.id.0));
        Ok(teams)
    }

    pub fn get(&self, id: TeamId) -> Result<Option<SavedTeam>, TeamStoreError> {
        match find_team(&self.teams_dir, id) {
            Ok((_, team)) => Ok(Some(team)),
            Err(TeamStoreError::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Creates or updates a team. The folder's slug stays as created so an open `instructions.md`
    /// editor tab is never invalidated by a rename.
    pub fn save(&self, team: &SavedTeam) -> Result<SavedTeam, TeamStoreError> {
        let team = cleaned(team)?;
        let _lock = self.lock()?;
        write_roster(&self.folder_of(&team)?, &team)?;
        Ok(team)
    }

    /// Saves the roster and replaces its instructions as one change, under one lock: nothing is
    /// written when the team is invalid or the instructions no longer hash to `expected`. Their
    /// blocks are named by handle, so the two go together when a member is renamed. Returns the
    /// saved team and the instructions' new hash.
    pub fn save_with_instructions(
        &self,
        team: &SavedTeam,
        text: &str,
        expected: Option<u64>,
    ) -> Result<(SavedTeam, u64), TeamStoreError> {
        let team = cleaned(team)?;
        let _lock = self.lock()?;
        let folder = self.folder_of(&team)?;
        let path = folder.join(INSTRUCTIONS_FILE);
        if let Some(expected) = expected {
            if content_hash(&read_or_empty(&path)?) != expected {
                return Err(TeamStoreError::Conflict);
            }
        }
        std::fs::create_dir_all(&folder).map_err(io_at(&folder))?;
        fsutil::replace(&path, text).map_err(io_at(&path))?;
        // The roster goes last: a new team cut short is never listed.
        write_roster(&folder, &team)?;
        Ok((team, content_hash(text)))
    }

    /// The folder of `team`: its current one, else a new one named after it.
    fn folder_of(&self, team: &SavedTeam) -> Result<PathBuf, TeamStoreError> {
        match find_team(&self.teams_dir, team.id) {
            Ok((current, _)) => Ok(current),
            Err(TeamStoreError::NotFound) => {
                Ok(self.teams_dir.join(team_dir_name(&team.name, team.id)))
            }
            Err(e) => Err(e),
        }
    }

    /// A new team with `source`'s name (plus "copy"), roster (or `members_override`),
    /// instructions and memory.
    pub fn copy(
        &self,
        source: TeamId,
        members_override: Option<Vec<SavedTeamMember>>,
    ) -> Result<SavedTeam, TeamStoreError> {
        let _lock = self.lock()?;
        let (from, original) = find_team(&self.teams_dir, source)?;
        let team = SavedTeam {
            id: TeamId::new(),
            name: format!("{} copy", original.name),
            members: members_override.unwrap_or(original.members),
            style: original.style,
            builders_use_worktrees: original.builders_use_worktrees,
            bare_handles: original.bare_handles,
        };
        validate_team(&team)?;
        let folder = self.teams_dir.join(team_dir_name(&team.name, team.id));
        std::fs::create_dir_all(&folder).map_err(io_at(&folder))?;
        let instructions = from.join(INSTRUCTIONS_FILE);
        copy_if_present(&instructions, &folder.join(INSTRUCTIONS_FILE))?;
        let memory = memory_files(&self.memory_dir, source).map_err(io_at(&self.memory_dir))?;
        if let Some(memory) = memory.first() {
            let to = self
                .memory_dir
                .join(team_memory_filename(&team.name, team.id));
            copy_if_present(memory, &to)?;
        }
        // The roster goes last: a copy cut short is never listed.
        write_roster(&folder, &team)?;
        Ok(team)
    }

    /// Removes the team's folder, then its memory: cut short, it leaves an unused memory file,
    /// never a team without one.
    pub fn delete(&self, id: TeamId) -> Result<(), TeamStoreError> {
        let _lock = self.lock()?;
        let (folder, _) = find_team(&self.teams_dir, id)?;
        std::fs::remove_dir_all(&folder).map_err(io_at(&folder))?;
        for file in memory_files(&self.memory_dir, id).map_err(io_at(&self.memory_dir))? {
            std::fs::remove_file(&file).map_err(io_at(&file))?;
        }
        Ok(())
    }

    /// The instructions (empty when there is no file) and the hash `write_instructions` checks.
    pub fn read_instructions(&self, id: TeamId) -> Result<(String, u64), TeamStoreError> {
        let (folder, _) = find_team(&self.teams_dir, id)?;
        let text = read_or_empty(&folder.join(INSTRUCTIONS_FILE))?;
        let hash = content_hash(&text);
        Ok((text, hash))
    }

    /// Replaces the instructions, unless the file no longer hashes to `expected`.
    pub fn write_instructions(
        &self,
        id: TeamId,
        text: &str,
        expected: Option<u64>,
    ) -> Result<u64, TeamStoreError> {
        let _lock = self.lock()?;
        let (folder, _) = find_team(&self.teams_dir, id)?;
        let path = folder.join(INSTRUCTIONS_FILE);
        if let Some(expected) = expected {
            if content_hash(&read_or_empty(&path)?) != expected {
                return Err(TeamStoreError::Conflict);
            }
        }
        fsutil::replace(&path, text).map_err(io_at(&path))?;
        Ok(content_hash(text))
    }

    /// The instructions file, created empty when missing, so an editor can open it.
    pub fn ensure_instructions(&self, id: TeamId) -> Result<PathBuf, TeamStoreError> {
        let _lock = self.lock()?;
        let (folder, _) = find_team(&self.teams_dir, id)?;
        let path = folder.join(INSTRUCTIONS_FILE);
        if !path.exists() {
            fsutil::replace(&path, "").map_err(io_at(&path))?;
        }
        Ok(path)
    }

    /// The team's memory markdown (empty when there is no file) and the hash `write_memory` checks.
    pub fn read_memory(&self, id: TeamId) -> Result<(String, u64), TeamStoreError> {
        let _ = find_team(&self.teams_dir, id)?;
        let files = memory_files(&self.memory_dir, id).map_err(io_at(&self.memory_dir))?;
        let text = match files.first() {
            Some(path) => read_or_empty(path)?,
            None => String::new(),
        };
        let hash = content_hash(&text);
        Ok((text, hash))
    }

    /// Replaces the team's memory markdown, unless the file no longer hashes to `expected`.
    pub fn write_memory(
        &self,
        id: TeamId,
        text: &str,
        expected: Option<u64>,
    ) -> Result<u64, TeamStoreError> {
        let _lock = self.lock()?;
        let (_, team) = find_team(&self.teams_dir, id)?;
        let files = memory_files(&self.memory_dir, id).map_err(io_at(&self.memory_dir))?;
        let path = files
            .into_iter()
            .next()
            .unwrap_or_else(|| self.memory_dir.join(team_memory_filename(&team.name, id)));
        if let Some(expected) = expected {
            if content_hash(&read_or_empty(&path)?) != expected {
                return Err(TeamStoreError::Conflict);
            }
        }
        fsutil::replace(&path, text).map_err(io_at(&path))?;
        Ok(content_hash(text))
    }

    fn lock(&self) -> Result<File, TeamStoreError> {
        let path = self.memory_dir.join(crate::memory::LOCK_FILE);
        fsutil::lock(&path).map_err(io_at(&path))
    }
}

/// `team` as it is stored: a trimmed name and each member's name as the handle it makes (blank
/// when nothing usable is left). Fails when the team is not valid.
fn cleaned(team: &SavedTeam) -> Result<SavedTeam, TeamStoreError> {
    let mut team = team.clone();
    team.name = team.name.trim().to_string();
    let mut lead_seen = false;
    for member in &mut team.members {
        member.name = sanitize_handle(&member.name).unwrap_or_default();
        member.role = clean_role(&member.role);
        if member.role.eq_ignore_ascii_case(LEAD_ROLE) {
            if lead_seen {
                member.role.clear();
            } else {
                lead_seen = true;
            }
        }
    }
    validate_team(&team)?;
    Ok(team)
}

fn write_roster(folder: &Path, team: &SavedTeam) -> Result<(), TeamStoreError> {
    let path = folder.join(ROSTER_FILE);
    std::fs::create_dir_all(folder).map_err(io_at(folder))?;
    let json = serde_json::to_string_pretty(team).map_err(|e| io_at(&path)(io::Error::other(e)))?;
    fsutil::replace(&path, &format!("{json}\n")).map_err(io_at(&path))
}

fn read_or_empty(path: &Path) -> Result<String, TeamStoreError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(io_at(path)(e)),
    }
}

fn copy_if_present(from: &Path, to: &Path) -> Result<(), TeamStoreError> {
    match std::fs::copy(from, to) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_at(from)(e)),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::memory::{MemoryStore, Place, TeamRef};
    use xade_core::{Effort, MemoryOp, MemoryRejectReason, MemoryScope, ProviderId, WorkspaceId};

    fn team(name: &str) -> SavedTeam {
        SavedTeam {
            id: TeamId::new(),
            name: name.into(),
            members: vec![SavedTeamMember {
                provider_id: ProviderId::Claude,
                model_id: "opus".into(),
                effort: Effort::High,
                name: String::new(),
                lead: false,
                role: String::new(),
            }],
            style: None,
            builders_use_worktrees: false,
            bare_handles: true,
        }
    }

    fn place(team: &SavedTeam, cwd: &Path) -> Place {
        Place {
            workspace_id: WorkspaceId::new(),
            cwd: cwd.to_path_buf(),
            worktree: None,
            team: Some(TeamRef {
                id: team.id,
                name: team.name.clone(),
            }),
        }
    }

    fn remember(store: &MemoryStore, place: &Place) -> bool {
        let op = MemoryOp::Upsert {
            key: "lead".into(),
            content: "opus".into(),
        };
        store.mutate(MemoryScope::Team, place, &op).is_ok()
    }

    #[test]
    fn a_team_is_saved_renamed_and_listed_by_name() {
        let root = tempfile::tempdir().unwrap();
        let store = TeamStore::new(root.path());
        assert!(store.list().unwrap().is_empty());
        assert!(!root.path().join("teams").exists());

        let mut first = store.save(&team("  beta  ")).unwrap();
        assert_eq!(first.name, "beta");
        let second = store.save(&team("Alpha")).unwrap();
        assert_eq!(store.list().unwrap(), [second.clone(), first.clone()]);
        assert!(matches!(
            store.save(&team(" ")),
            Err(TeamStoreError::Invalid(TeamValidationError::EmptyName))
        ));

        first.name = "Gamma".into();
        store.save(&first).unwrap();
        // Renaming keeps the folder's original slug so open editor tabs stay valid.
        let folder = root
            .path()
            .join("teams")
            .join(team_dir_name("beta", first.id));
        assert!(folder.join(ROSTER_FILE).exists());
        assert_eq!(store.get(first.id).unwrap(), Some(first.clone()));
        assert_eq!(store.list().unwrap().len(), 2);
        // A broken roster hides that team only.
        std::fs::write(folder.join(ROSTER_FILE), "{").unwrap();
        assert_eq!(store.list().unwrap(), [second]);
        assert_eq!(store.get(first.id).unwrap(), None);
    }

    #[test]
    fn member_names_are_saved_as_the_handles_they_make() {
        let root = tempfile::tempdir().unwrap();
        let store = TeamStore::new(root.path());
        let mut t = team("Crew");
        let member = |name: &str| SavedTeamMember {
            name: name.into(),
            ..t.members[0].clone()
        };
        t.members = vec![
            member(" Ada Lovelace "),
            member("\u{200b}\u{3164} \u{a0}"),
            member(""),
        ];
        let saved = store.save(&t).unwrap();
        let names: Vec<&str> = saved.members.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["Ada-Lovelace", "", ""]);
        assert_eq!(store.get(t.id).unwrap(), Some(saved));
    }

    #[test]
    fn member_roles_are_cleaned_and_only_the_first_lead_stays() {
        let root = tempfile::tempdir().unwrap();
        let store = TeamStore::new(root.path());
        let mut t = team("Crew");
        let base = t.members[0].clone();
        let with_role = |role: &str| SavedTeamMember {
            role: role.into(),
            ..base.clone()
        };
        t.members = vec![
            with_role("  lead "),
            with_role("LEAD"),
            with_role("builder"),
            with_role("[Done]\nnow"),
        ];
        let saved = store.save(&t).unwrap();
        let roles: Vec<&str> = saved.members.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(roles, ["Lead", "", "Builder", "Done now"]);
        assert_eq!(store.get(t.id).unwrap(), Some(saved));
    }

    #[test]
    fn a_copy_takes_instructions_and_memory_and_a_delete_removes_them() {
        let root = tempfile::tempdir().unwrap();
        let store = TeamStore::new(root.path());
        let memory = MemoryStore::new(root.path().join("memory"));
        let mut source_team = team("QA");
        source_team.style = Some(xade_core::TeamStyle::PlanTogetherFirst);
        source_team.builders_use_worktrees = true;
        let source = store.save(&source_team).unwrap();
        store
            .write_instructions(source.id, "@opus-1 leads", None)
            .unwrap();
        assert!(remember(&memory, &place(&source, root.path())));

        let copy = store.copy(source.id, None).unwrap();
        assert_ne!(copy.id, source.id);
        assert_eq!(copy.name, "QA copy");
        assert_eq!(copy.members, source.members);
        assert_eq!(copy.style, source.style);
        assert_eq!(copy.builders_use_worktrees, source.builders_use_worktrees);
        assert_eq!(store.read_instructions(copy.id).unwrap().0, "@opus-1 leads");
        let entries = |team: &SavedTeam| {
            memory
                .snapshot(&place(team, root.path()))
                .unwrap()
                .team
                .len()
        };
        assert_eq!(entries(&copy), 1);

        store.delete(source.id).unwrap();
        assert_eq!(store.list().unwrap(), std::slice::from_ref(&copy));
        assert!(memory_files(&root.path().join("memory"), source.id)
            .unwrap()
            .is_empty());
        assert_eq!(entries(&copy), 1);
        assert!(matches!(
            store.delete(source.id),
            Err(TeamStoreError::NotFound)
        ));
        // A deleted team takes no more memory.
        let op = MemoryOp::Upsert {
            key: "a".into(),
            content: "b".into(),
        };
        assert!(matches!(
            memory.mutate(MemoryScope::Team, &place(&source, root.path()), &op),
            Err(crate::memory::MemoryStoreError::Rejected(
                MemoryRejectReason::NotASavedTeam
            ))
        ));
    }

    #[test]
    fn a_roster_and_its_instructions_are_saved_together_or_not_at_all() {
        let root = tempfile::tempdir().unwrap();
        let store = TeamStore::new(root.path());
        // A new team: both files at once.
        let fresh = team("QA");
        let (saved, hash) = store
            .save_with_instructions(&fresh, "[#lead]\nReview.", None)
            .unwrap();
        assert_eq!(store.get(fresh.id).unwrap(), Some(saved.clone()));
        assert_eq!(
            store.read_instructions(fresh.id).unwrap(),
            ("[#lead]\nReview.".to_string(), hash)
        );
        // A stale hash or an invalid team writes neither file.
        let mut renamed = saved.clone();
        renamed.members[0].name = "boss".into();
        let nameless = SavedTeam {
            name: " ".into(),
            ..renamed.clone()
        };
        for (team, expected) in [(&renamed, Some(hash ^ 1)), (&nameless, Some(hash))] {
            assert!(store
                .save_with_instructions(team, "[#boss]\nReview.", expected)
                .is_err());
            assert_eq!(store.get(fresh.id).unwrap(), Some(saved.clone()));
            let (text, _) = store.read_instructions(fresh.id).unwrap();
            assert_eq!(text, "[#lead]\nReview.");
        }
        let (now, _) = store
            .save_with_instructions(&renamed, "[#boss]\nReview.", Some(hash))
            .unwrap();
        assert_eq!(now.members[0].name, "boss");
        let (text, _) = store.read_instructions(fresh.id).unwrap();
        assert_eq!(text, "[#boss]\nReview.");
    }

    #[test]
    fn instructions_changed_elsewhere_are_not_overwritten_unasked() {
        let root = tempfile::tempdir().unwrap();
        let store = TeamStore::new(root.path());
        let saved = store.save(&team("QA")).unwrap();
        let (empty, read) = store.read_instructions(saved.id).unwrap();
        assert_eq!(empty, "");
        let path = store.ensure_instructions(saved.id).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");

        std::fs::write(&path, "edited outside").unwrap();
        assert!(matches!(
            store.write_instructions(saved.id, "mine", Some(read)),
            Err(TeamStoreError::Conflict)
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "edited outside");
        let hash = store.write_instructions(saved.id, "mine", None).unwrap();
        store
            .write_instructions(saved.id, "again", Some(hash))
            .unwrap();
        assert_eq!(store.read_instructions(saved.id).unwrap().0, "again");
    }
}
