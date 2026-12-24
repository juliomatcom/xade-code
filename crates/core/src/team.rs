//! Saved teams: a reusable Multi-Session roster, its file names, the parts of its instructions and
//! the note they make. No I/O. Auto mode is not part of a team: it grants permission over one repository.

use serde::{Deserialize, Serialize};

use crate::ids::{ProviderId, TeamId};
use crate::model::Effort;
use crate::multi::is_handle_char;
use crate::slug::slug;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedTeamMember {
    pub provider_id: ProviderId,
    pub model_id: String,
    #[serde(default)]
    pub effort: Effort,
    /// The handle the user chose (`sanitize_handle` cleans it); blank keeps the generated one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// The team's optional lead; the first lead wins when more than one is marked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lead: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedTeam {
    pub id: TeamId,
    /// Free text; two teams may share one.
    pub name: String,
    /// In roster order, which decides each member's handle.
    pub members: Vec<SavedTeamMember>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TeamValidationError {
    #[error("A team needs a name")]
    EmptyName,
    #[error("A team needs at least one model")]
    NoMembers,
    #[error("Every team member needs a model")]
    EmptyModel,
}

pub fn validate_team(team: &SavedTeam) -> Result<(), TeamValidationError> {
    if team.name.trim().is_empty() {
        Err(TeamValidationError::EmptyName)
    } else if team.members.is_empty() {
        Err(TeamValidationError::NoMembers)
    } else if team.members.iter().any(|m| m.model_id.trim().is_empty()) {
        Err(TeamValidationError::EmptyModel)
    } else {
        Ok(())
    }
}

fn id8(id: TeamId) -> String {
    let mut hex = id.0.simple().to_string();
    hex.truncate(8);
    hex
}

/// `-<8 hex>`: how a team's folder is found whatever the team is now called.
pub fn team_id_suffix(id: TeamId) -> String {
    format!("-{}", id8(id))
}

/// `<name-slug>-<8 hex>`.
pub fn team_dir_name(name: &str, id: TeamId) -> String {
    format!("{}{}", slug(name, "team"), team_id_suffix(id))
}

/// How the name of every team's memory file starts.
pub const TEAM_MEMORY_PREFIX: &str = "team-";

/// `-<8 hex>.md`.
pub fn team_memory_suffix(id: TeamId) -> String {
    format!("{}.md", team_id_suffix(id))
}

/// `team-<name-slug>-<8 hex>.md`.
pub fn team_memory_filename(name: &str, id: TeamId) -> String {
    format!("{TEAM_MEMORY_PREFIX}{}.md", team_dir_name(name, id))
}

/// A team's `instructions.md` in parts: the text before the first `[@handle]` line is for every
/// member, and each `[@handle]` (or old `[#handle]`) line opens a block for that member alone. A
/// file without such a line is all common.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TeamInstructions {
    pub common: String,
    /// `(handle, block)` in file order; a handle repeated (ignoring ASCII case) is merged.
    pub members: Vec<(String, String)>,
}

/// The handle of a line that is exactly `[@handle]` or `[#handle]` (trailing whitespace aside).
fn section_marker(line: &str) -> Option<&str> {
    let rest = line.trim_end();
    let handle = rest
        .strip_prefix("[@")
        .or_else(|| rest.strip_prefix("[#"))?
        .strip_suffix(']')?;
    (!handle.is_empty() && handle.chars().all(is_handle_char)).then_some(handle)
}

/// Whether `line` opens or closes a fenced code block, whose lines are never markers.
fn is_fence(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("```") || line.starts_with("~~~")
}

/// Reads `instructions.md` into its common part and member blocks, each trimmed.
pub fn split_team_instructions(raw: &str) -> TeamInstructions {
    let mut common = String::new();
    let mut members: Vec<(String, String)> = Vec::new();
    let mut current: Option<usize> = None;
    let mut fenced = false;
    for line in raw.split_inclusive('\n') {
        if !fenced {
            if let Some(handle) = section_marker(line) {
                let at = members
                    .iter()
                    .position(|(h, _)| h.eq_ignore_ascii_case(handle))
                    .unwrap_or_else(|| {
                        members.push((handle.to_string(), String::new()));
                        members.len() - 1
                    });
                // A repeated block continues after what its handle already has.
                if !members[at].1.trim().is_empty() {
                    members[at].1.push('\n');
                }
                current = Some(at);
                continue;
            }
        }
        if is_fence(line) {
            fenced = !fenced;
        }
        match current {
            Some(at) => members[at].1.push_str(line),
            None => common.push_str(line),
        }
    }
    TeamInstructions {
        common: common.trim().to_string(),
        members: members
            .into_iter()
            .map(|(h, b)| (h, b.trim().to_string()))
            .collect(),
    }
}

/// The run of ` or ~ a fence line starts with, if it is one.
fn fence_run(line: &str) -> Option<String> {
    let trimmed = line.trim_start();
    let ch = trimmed.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let run: String = trimmed.chars().take_while(|c| *c == ch).collect();
    (run.len() >= 3).then_some(run)
}

/// The fence a part leaves open, if any (an odd number of fence lines).
fn unclosed_fence(text: &str) -> Option<String> {
    let mut open = None;
    for line in text.lines() {
        if let Some(run) = fence_run(line) {
            open = if open.is_some() { None } else { Some(run) };
        }
    }
    open
}

/// Writes the parts back as `instructions.md`; a blank block is left out. A part that leaves a
/// fence open is closed before the next part, so its blocks are not swallowed; the last stays as
/// typed.
pub fn join_team_instructions(parts: &TeamInstructions) -> String {
    let common = parts.common.trim();
    let mut pieces = Vec::new();
    if !common.is_empty() {
        pieces.push(common.to_string());
    }
    pieces.extend(
        parts
            .members
            .iter()
            .filter(|(_, block)| !block.trim().is_empty())
            .map(|(handle, block)| format!("[@{handle}]\n{}", block.trim())),
    );
    let last = pieces.len().saturating_sub(1);
    for (i, piece) in pieces.iter_mut().enumerate() {
        if i == last {
            continue;
        }
        if let Some(fence) = unclosed_fence(piece) {
            piece.push('\n');
            piece.push_str(&fence);
        }
    }
    pieces.join("\n\n")
}

/// The common `[Team Instructions]` block and the `handle` member's own block, from the user's
/// `instructions.md` (handles compared ignoring ASCII case). Each is `None` when blank.
pub fn format_team_instructions(
    raw: &str,
    handle: Option<&str>,
) -> (Option<String>, Option<String>) {
    let parts = split_team_instructions(raw);
    let common = (!parts.common.is_empty()).then(|| {
        format!(
            "[Team Instructions]\n{}\n[End Team Instructions]",
            parts.common
        )
    });
    let own = handle.and_then(|handle| {
        parts
            .members
            .iter()
            .find(|(h, _)| h.eq_ignore_ascii_case(handle))
            .filter(|(_, block)| !block.is_empty())
            .map(|(_, block)| format!("Only for you (@{handle}):\n{block}"))
    });
    (common, own)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn team(name: &str, models: &[&str]) -> SavedTeam {
        SavedTeam {
            id: TeamId(uuid::Uuid::from_u128(0xa1b2_c3d4 << 96)),
            name: name.into(),
            members: models
                .iter()
                .map(|m| SavedTeamMember {
                    provider_id: ProviderId::OpenCode,
                    model_id: (*m).into(),
                    effort: Effort::XHigh,
                    name: String::new(),
                    lead: false,
                })
                .collect(),
        }
    }

    #[test]
    fn a_team_needs_a_name_and_models() {
        assert_eq!(validate_team(&team("Review", &["m"])), Ok(()));
        for (bad, why) in [
            (team("  ", &["m"]), TeamValidationError::EmptyName),
            (team("a", &[]), TeamValidationError::NoMembers),
            (team("a", &["m", " "]), TeamValidationError::EmptyModel),
        ] {
            assert_eq!(validate_team(&bad), Err(why));
        }
    }

    #[test]
    fn the_roster_file_holds_no_auto_mode() {
        let saved = team("Review", &["m"]);
        let json = serde_json::to_string(&saved).unwrap();
        assert_eq!(
            json,
            "{\"id\":\"a1b2c3d4-0000-0000-0000-000000000000\",\"name\":\"Review\",\
             \"members\":[{\"provider_id\":\"opencode\",\"model_id\":\"m\",\"effort\":\"xhigh\"}]}"
        );
        assert_eq!(serde_json::from_str::<SavedTeam>(&json).unwrap(), saved);
        // Unknown fields are skipped and a missing effort is the default.
        let edited = "{\"id\":\"a1b2c3d4-0000-0000-0000-000000000000\",\"name\":\"n\",\"x\":1,\
             \"members\":[{\"provider_id\":\"claude\",\"model_id\":\"m\",\"auto_mode\":true}]}";
        let read: SavedTeam = serde_json::from_str(edited).unwrap();
        assert_eq!(read.members[0].effort, Effort::Default);
        assert!(!read.members[0].lead);
        let mut led = team("Review", &["m"]);
        led.members[0].lead = true;
        let json = serde_json::to_string(&led).unwrap();
        assert!(json.contains("\"lead\":true"), "{json}");
        assert_eq!(serde_json::from_str::<SavedTeam>(&json).unwrap(), led);
    }

    #[test]
    fn files_are_named_after_the_team_and_found_by_its_id() {
        let id = team("", &[]).id;
        assert_eq!(team_dir_name("Review & Ship!", id), "review-ship-a1b2c3d4");
        assert_eq!(team_dir_name("審査", id), "team-a1b2c3d4");
        assert!(team_dir_name(&"long ".repeat(30), id).len() <= 40 + 9);
        assert_eq!(team_memory_filename("QA", id), "team-qa-a1b2c3d4.md");
        assert!(team_memory_filename("QA", id).ends_with(&team_memory_suffix(id)));
    }

    #[test]
    fn blank_instructions_add_nothing() {
        for blank in ["", "  \n\t\n", "\n[@a-1]\n  \n", "\n[#a-1]\n  \n"] {
            assert_eq!(format_team_instructions(blank, Some("a-1")), (None, None));
        }
        // A file without blocks is all common, and sent as it always was.
        let old = "\n@opus-1 leads.\n";
        assert!(split_team_instructions(old).members.is_empty());
        for handle in [None, Some("opus-1")] {
            assert_eq!(
                format_team_instructions(old, handle),
                (
                    Some("[Team Instructions]\n@opus-1 leads.\n[End Team Instructions]".into()),
                    None
                )
            );
        }
    }

    #[test]
    fn each_member_reads_the_common_part_and_only_its_own_block() {
        let raw = "Be brief.\n\n[@lead]\nReview.\n\n[@dev]\nImplement.\n";
        assert_eq!(
            format_team_instructions(raw, Some("LEAD")),
            (
                Some("[Team Instructions]\nBe brief.\n[End Team Instructions]".into()),
                Some("Only for you (@LEAD):\nReview.".into())
            )
        );
        assert_eq!(
            format_team_instructions(raw, Some("other")),
            (
                Some("[Team Instructions]\nBe brief.\n[End Team Instructions]".into()),
                None
            )
        );
        assert_eq!(
            format_team_instructions("[@dev]\nImplement.", Some("dev")),
            (None, Some("Only for you (@dev):\nImplement.".into()))
        );
    }

    #[test]
    fn old_hash_markers_read_and_join_back_as_at() {
        let old = "Be brief.\n\n[#lead]\nReview.\n\n[#dev]\nImplement.\n";
        let parts = split_team_instructions(old);
        assert_eq!(
            parts.members,
            [
                ("lead".into(), "Review.".into()),
                ("dev".into(), "Implement.".into())
            ]
        );
        assert_eq!(
            format_team_instructions(old, Some("lead")),
            (
                Some("[Team Instructions]\nBe brief.\n[End Team Instructions]".into()),
                Some("Only for you (@lead):\nReview.".into())
            )
        );
        assert_eq!(
            join_team_instructions(&parts),
            "Be brief.\n\n[@lead]\nReview.\n\n[@dev]\nImplement."
        );
    }

    #[test]
    fn instructions_split_and_join_back() {
        let parts = TeamInstructions {
            common: "Everyone: be brief.".into(),
            members: vec![
                ("lead".into(), "Review.\n\nThen merge.".into()),
                ("dev".into(), "Implement.".into()),
            ],
        };
        let raw = join_team_instructions(&parts);
        assert_eq!(
            raw,
            "Everyone: be brief.\n\n[@lead]\nReview.\n\nThen merge.\n\n[@dev]\nImplement."
        );
        assert_eq!(split_team_instructions(&raw), parts);
        // Blank blocks are left out; a repeated handle is one block.
        let messy = "[@dev]\nA\n[@lead]\n\n[@DEV]\nB\n";
        let read = split_team_instructions(messy);
        assert_eq!(
            read.members,
            [
                ("dev".into(), "A\n\nB".into()),
                ("lead".into(), String::new())
            ]
        );
        assert_eq!(join_team_instructions(&read), "[@dev]\nA\n\nB");
    }

    #[test]
    fn an_unclosed_fence_does_not_swallow_the_blocks() {
        let parts = TeamInstructions {
            common: "Run:\n```\ncargo test".into(),
            members: vec![("lead".into(), "Secret.".into())],
        };
        let read = split_team_instructions(&join_team_instructions(&parts));
        assert_eq!(read.members, [("lead".into(), "Secret.".into())]);
        assert!(read.common.ends_with("```"), "common: {:?}", read.common);

        let tilde = TeamInstructions {
            common: "~~~\ncode".into(),
            members: vec![("lead".into(), "Secret.".into())],
        };
        let read = split_team_instructions(&join_team_instructions(&tilde));
        assert_eq!(read.members, [("lead".into(), "Secret.".into())]);
        assert_eq!(read.common, "~~~\ncode\n~~~");

        let longer = TeamInstructions {
            common: "````\ncode".into(),
            members: vec![("lead".into(), "Secret.".into())],
        };
        assert_eq!(
            join_team_instructions(&longer),
            "````\ncode\n````\n\n[@lead]\nSecret."
        );

        // The last part is left as typed.
        let last = TeamInstructions {
            common: "Run:\n```\ncargo test".into(),
            members: Vec::new(),
        };
        assert_eq!(join_team_instructions(&last), "Run:\n```\ncargo test");
        let last_member = TeamInstructions {
            common: "All.".into(),
            members: vec![("lead".into(), "```\ncode".into())],
        };
        assert_eq!(
            join_team_instructions(&last_member),
            "All.\n\n[@lead]\n```\ncode"
        );
    }

    #[test]
    fn a_marker_in_a_code_block_or_with_more_on_its_line_is_text() {
        let raw = "Use:\n```\n[@dev]\n```\n[@dev] leads\n [@x]\n[@a b]\n[@dev]  \nmine";
        let read = split_team_instructions(raw);
        assert_eq!(
            read.common,
            "Use:\n```\n[@dev]\n```\n[@dev] leads\n [@x]\n[@a b]"
        );
        assert_eq!(read.members, [("dev".into(), "mine".into())]);
    }
}
