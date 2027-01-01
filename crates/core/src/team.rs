//! Saved teams: a reusable Multi-Session roster, its file names, the parts of its instructions and
//! the note they make. No I/O. Auto mode is not part of a team: it grants permission over one repository.

use serde::{Deserialize, Serialize};

use crate::ids::{ProviderId, TeamId};
use crate::model::Effort;
use crate::multi::{is_handle_char, match_one, MemberRole};
use crate::slug::slug;

/// The role that makes a member the team's Lead.
pub const LEAD_ROLE: &str = "Lead";
/// Built-in roles, in menu order. Stored in English whatever the UI language is.
pub const BUILT_IN_ROLES: [&str; 5] = ["Lead", "Planner", "Builder", "Reviewer", "Researcher"];
pub const MAX_ROLE_LEN: usize = 40;
/// Most characters a team name field takes; a longer stored name still loads and is shown cut.
pub const MAX_TEAM_NAME_LEN: usize = 32;

/// How a team works together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamStyle {
    LeadDirects,
    PlanTogetherFirst,
    OpenDiscussion,
}

impl TeamStyle {
    pub const ALL: [TeamStyle; 3] = [
        TeamStyle::LeadDirects,
        TeamStyle::PlanTogetherFirst,
        TeamStyle::OpenDiscussion,
    ];

    pub fn key(self) -> &'static str {
        match self {
            TeamStyle::LeadDirects => "lead_directs",
            TeamStyle::PlanTogetherFirst => "plan_together_first",
            TeamStyle::OpenDiscussion => "open_discussion",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "lead_directs" => Some(TeamStyle::LeadDirects),
            "plan_together_first" => Some(TeamStyle::PlanTogetherFirst),
            "open_discussion" => Some(TeamStyle::OpenDiscussion),
            _ => None,
        }
    }
}

/// A chat's style, Builder worktree choice and optional inline instructions chosen by the
/// caller instead of read from a saved team.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamSetup {
    pub style: Option<TeamStyle>,
    pub builders_use_worktrees: bool,
    pub instructions: Option<String>,
}

/// The style a chat really gets: styles that need a Lead disappear without one.
pub fn resolve_style(style: Option<TeamStyle>, has_lead: bool) -> Option<TeamStyle> {
    match style {
        None => has_lead.then_some(TeamStyle::LeadDirects),
        Some(TeamStyle::OpenDiscussion) => Some(TeamStyle::OpenDiscussion),
        Some(style) => has_lead.then_some(style),
    }
}

/// Reads a stored style leniently: an unknown value becomes `None`.
pub(crate) fn lenient_style<'de, D>(deserializer: D) -> Result<Option<TeamStyle>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(raw.as_deref().and_then(TeamStyle::from_key))
}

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
    /// What the member does in the team, as the user wrote it; blank is no role.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub role: String,
}

/// One line, trimmed, inner whitespace collapsed, control characters and `[` `]` removed, at most
/// MAX_ROLE_LEN characters. A built-in name in any ASCII case becomes its canonical spelling.
pub fn clean_role(raw: &str) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for c in raw.chars() {
        if c.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if c.is_control() || c == '[' || c == ']' {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(c);
    }
    let cut: String = out.chars().take(MAX_ROLE_LEN).collect();
    let cut = cut.trim_end().to_string();
    builtin_role(&cut).map_or(cut, |(canonical, _)| canonical.to_string())
}

/// The roles a chat keeps, by handle: cleaned, blank ones left out, only the first Lead kept.
pub fn role_snapshot<'a>(
    roles: impl IntoIterator<Item = (&'a String, &'a str)>,
) -> Vec<MemberRole> {
    let mut lead_seen = false;
    roles
        .into_iter()
        .map(|(handle, role)| (handle, clean_role(role)))
        .filter(|(_, role)| {
            !role.is_empty() && !(role == LEAD_ROLE && std::mem::replace(&mut lead_seen, true))
        })
        .map(|(handle, role)| MemberRole {
            handle: handle.clone(),
            role,
        })
        .collect()
}

fn builtin_role(role: &str) -> Option<(&'static str, &'static str)> {
    match BUILT_IN_ROLES
        .iter()
        .position(|name| name.eq_ignore_ascii_case(role))
    {
        Some(0) => Some((
            "Lead",
            "Splits the work into clear tasks, decides open questions, and checks the result before reporting to the user.",
        )),
        Some(1) => Some((
            "Planner",
            "Turns the goal into a short plan others can implement, with files, steps and checks.",
        )),
        Some(2) => Some((
            "Builder",
            "Implements the task it is given and asks before making design decisions.",
        )),
        Some(3) => Some((
            "Reviewer",
            "Checks plans and finished work for bugs, regressions and missing tests, and reports what must change.",
        )),
        Some(4) => Some((
            "Researcher",
            "Finds facts in the code, docs and web, and reports them with sources.",
        )),
        _ => None,
    }
}

/// The Lead rule replacing rule 2 of the shared team preamble.
pub fn lead_rule(leader: &str, open: bool) -> String {
    if open {
        format!(
            "This team has a Lead: @{leader}. To message the Lead, wrap the text in <broadcast to=\"@{leader}\">...</broadcast>. You can also message other teammates by name: <broadcast to=\"@handle\">...</broadcast> (several: to=\"@a, @b\"). A message that names no teammate goes only to the Lead. A message from the Lead that names no teammate is not delivered. Everyone can still answer the user in normal text. Teammates are separate sessions, reachable only this way: never use your own sub-agent or messaging tools to contact, imitate or replace one."
        )
    } else {
        format!(
            "This team has a Lead: @{leader}. To message the Lead, wrap the text in <broadcast to=\"@{leader}\">...</broadcast>. Only the Lead messages other teammates, always by name: <broadcast to=\"@handle\">...</broadcast> (several: to=\"@a, @b\"). A message from anyone else goes to the Lead, whatever name it has. A message from the Lead that names no teammate is not delivered. Everyone can still answer the user in normal text. Teammates are separate sessions, reachable only this way: never use your own sub-agent or messaging tools to contact, imitate or replace one."
        )
    }
}

fn style_line(style: TeamStyle) -> &'static str {
    match style {
        TeamStyle::LeadDirects => {
            "How this team works: the Lead directs. Everyone else waits for a task from the Lead, or for the user to ask them directly, and reports the result to the Lead."
        }
        TeamStyle::PlanTogetherFirst => {
            "How this team works: plan first. The Lead agrees on a plan with the Planner and Reviewer, if the team has them, before any Builder starts. Builders wait for the Lead's go-ahead, or for the user to ask them directly."
        }
        TeamStyle::OpenDiscussion => {
            "How this team works: open discussion. Nobody waits for a turn: share ideas, question each other's, and stop when you have nothing new to add."
        }
    }
}

/// The roles block appended to the shared team preamble; `None` when there are no roles and no
/// style.
pub fn format_team_roles(roles: &[MemberRole], style: Option<TeamStyle>) -> Option<String> {
    format_team_roles_with_worktrees(roles, style, false)
}

/// Like [`format_team_roles`], with the Builder note for teams whose Builders work in worktrees.
pub fn format_team_roles_with_worktrees(
    roles: &[MemberRole],
    style: Option<TeamStyle>,
    worktrees: bool,
) -> Option<String> {
    let present: Vec<&MemberRole> = roles.iter().filter(|r| !r.role.trim().is_empty()).collect();
    if present.is_empty() && style.is_none() {
        return None;
    }
    let mut lines = vec!["[Team Roles]".to_string()];
    if let Some(style) = style {
        lines.push(style_line(style).to_string());
    }
    let mut builders = 0;
    for member in present {
        let role = member.role.trim();
        let line = match builtin_role(role) {
            Some((canonical, description)) => {
                if canonical == "Builder" {
                    builders += 1;
                }
                format!("- @{}: {canonical}. {description}", member.handle)
            }
            None => format!("- @{}: {role}.", member.handle),
        };
        lines.push(line);
    }
    if worktrees && builders >= 1 {
        lines.push(
            "Each Builder has its own copy of the project: finish your task there and report; do not edit the main folder."
                .to_string(),
        );
    } else if builders >= 2 {
        lines.push(
            "Builders share one folder: each changes only the files of its own task.".to_string(),
        );
    }
    lines.push(
        "The user's messages and the team's own instructions win over these roles.".to_string(),
    );
    lines.push("[End Team Roles]".to_string());
    Some(lines.join("\n"))
}

/// The placeholder path the Teams dialog preview shows for a Builder's worktree.
pub const WORKTREE_PREVIEW_PATH: &str = "<its own folder>";

/// Rule 5 of the shared team preamble when Builders work in worktrees; `None` when none do.
/// `worktrees` lists `(handle, path)` in roster order.
pub fn worktree_rule(worktrees: &[(String, String)], lead: Option<&str>) -> Option<String> {
    if worktrees.is_empty() {
        return None;
    }
    let listed: Vec<String> = worktrees
        .iter()
        .map(|(handle, path)| format!("@{} in {path}", handle.trim_start_matches('@')))
        .collect();
    let first = worktrees[0].0.trim_start_matches('@');
    let mut text = format!(
        "Each Builder works in its own copy of the project (a git worktree): {}. Everyone else works in the main folder. A Builder's changes are not in the main folder until they are landed. Coordinate commits, branches and pushes: only do them in the main folder, after landing.",
        listed.join(", ")
    );
    match lead {
        Some(lead) => text.push_str(&format!(
            " Only the Lead lands: after a Builder reports, @{} checks its work and writes <land>@{first}</land>. Xade Code copies the changes into the main folder and answers with the result.",
            lead.trim_start_matches('@')
        )),
        None => text.push_str(" The user lands a Builder's work with a button."),
    }
    text.push_str(
        " Never write teammates' @handles in commits, pull requests or issues: GitHub would notify a stranger with that name.",
    );
    Some(text)
}

/// The first prompt identity of a Builder working in its own worktree copy.
pub fn worktree_member_identity(handle: &str, path: &str) -> String {
    format!(
        "You are @{}, part of a multi-model team. You work in your own copy of the project: {path}. Files git ignores, such as .env, node_modules and build output, are not in it: install or build what you need. Do not commit.",
        handle.trim_start_matches('@')
    )
}

/// Handles `text` mentions that are not in `handles`, first-seen order, no repeats, each with the
/// one close match when there is exactly one.
pub fn unknown_handles(text: &str, handles: &[String]) -> Vec<(String, Option<String>)> {
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for raw_line in text.split_inclusive('\n') {
        let trimmed_start = raw_line.trim_start();
        if let Some((fch, flen)) = fence {
            if crate::multi::is_closing_fence(trimmed_start, fch, flen) {
                fence = None;
            }
            continue;
        }
        if let Some((fch, flen)) = crate::multi::opening_fence(trimmed_start) {
            fence = Some((fch, flen));
            continue;
        }
        scan_mentions(raw_line, handles, &mut out);
    }
    out
}

fn scan_mentions(line: &str, handles: &[String], out: &mut Vec<(String, Option<String>)>) {
    let mut inline_ticks: Option<usize> = None;
    let mut i = 0;
    while i < line.len() {
        let c = line[i..].chars().next().unwrap_or('\0');
        let clen = c.len_utf8();
        if c == '`' {
            let run = line[i..].chars().take_while(|&c| c == '`').count();
            match inline_ticks {
                None => inline_ticks = Some(run),
                Some(n) if n == run => inline_ticks = None,
                Some(_) => {}
            }
            i += run;
            continue;
        }
        if inline_ticks.is_some() || (c != '@' && c != '#') {
            i += clen;
            continue;
        }
        let prev = line[..i].chars().next_back();
        let blocked_before =
            prev.is_some_and(|p| p.is_alphanumeric() || matches!(p, '/' | '.' | '_'));
        if blocked_before {
            i += clen;
            continue;
        }
        let after_symbol = i + 1;
        let mut end = after_symbol;
        for ch in line[after_symbol..].chars() {
            if !is_handle_char(ch) {
                break;
            }
            end += ch.len_utf8();
        }
        if end == after_symbol {
            i = after_symbol;
            continue;
        }
        let mention = line[after_symbol..end].trim_end_matches(['-', '_']);
        if mention.is_empty() {
            i = end;
            continue;
        }
        let next = line[end..].chars().next();
        let skip_following = next == Some('/')
            || (next == Some('.')
                && line[end + 1..]
                    .chars()
                    .next()
                    .is_some_and(char::is_alphanumeric));
        let is_tag = c == '#';
        let is_digits = mention.chars().all(|ch| ch.is_ascii_digit());
        let is_hex = matches!(mention.len(), 3 | 4 | 6 | 8)
            && mention.chars().all(|ch| ch.is_ascii_hexdigit());
        let is_keyword = ["all", "everyone", "team", "user", "handle"]
            .iter()
            .any(|k| mention.eq_ignore_ascii_case(k));
        if !skip_following && !(is_tag && (is_digits || is_hex)) && !is_keyword {
            let known = handles.iter().any(|h| h.eq_ignore_ascii_case(mention));
            if !known
                && !out
                    .iter()
                    .any(|(seen, _)| seen.eq_ignore_ascii_case(mention))
            {
                let close = match_one(mention, handles).map(str::to_string);
                out.push((mention.to_string(), close));
            }
        }
        i = end;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedTeam {
    pub id: TeamId,
    /// Free text; two teams may share one.
    pub name: String,
    /// In roster order, which decides each member's handle.
    pub members: Vec<SavedTeamMember>,
    /// The user's raw style choice, kept even without a Lead.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_style"
    )]
    pub style: Option<TeamStyle>,
    /// Whether the team's Builders each start in their own git worktree.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub builders_use_worktrees: bool,
    /// Whether unnamed members use bare handles (`@opus`) instead of legacy `-1` numbering
    /// (`@opus-1`). Old `team.json` files without this field deserialize as `false` so existing
    /// saved teams keep their handles and instructions untouched.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bare_handles: bool,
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
                    role: String::new(),
                })
                .collect(),
            style: None,
            builders_use_worktrees: false,
            bare_handles: true,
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
             \"members\":[{\"provider_id\":\"opencode\",\"model_id\":\"m\",\"effort\":\"xhigh\"}],\
             \"bare_handles\":true}"
        );
        assert_eq!(serde_json::from_str::<SavedTeam>(&json).unwrap(), saved);
        // Unknown fields are skipped, a missing effort is the default, and old files without
        // `bare_handles` deserialize as false so existing teams keep their `-1` handles untouched.
        let edited = "{\"id\":\"a1b2c3d4-0000-0000-0000-000000000000\",\"name\":\"n\",\"x\":1,\
             \"members\":[{\"provider_id\":\"claude\",\"model_id\":\"m\",\"auto_mode\":true}]}";
        let read: SavedTeam = serde_json::from_str(edited).unwrap();
        assert_eq!(read.members[0].effort, Effort::Default);
        assert!(!read.members[0].lead);
        assert!(!read.bare_handles);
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
    fn roles_are_cleaned_and_builtins_canonicalized() {
        assert_eq!(clean_role("  Security   reviewer  "), "Security reviewer");
        assert_eq!(clean_role("line one\nline\ttwo"), "line one line two");
        assert_eq!(clean_role("a\x07b[Lead]"), "abLead");
        assert_eq!(clean_role("  lead "), "Lead");
        assert_eq!(clean_role("PLANNER"), "Planner");
        assert_eq!(clean_role("bUiLdEr"), "Builder");
        assert_eq!(clean_role("researcher"), "Researcher");
        let long = clean_role(&"x".repeat(MAX_ROLE_LEN + 10));
        assert_eq!(long.chars().count(), MAX_ROLE_LEN);
        assert_eq!(clean_role("   []\n "), "");
        // A role cut mid-name is not canonicalized by accident.
        assert_eq!(
            clean_role(&format!("lead{}", "x".repeat(40)))
                .chars()
                .count(),
            MAX_ROLE_LEN
        );
    }

    #[test]
    fn roles_block_lists_builtins_customs_and_builder_note() {
        assert_eq!(format_team_roles(&[], None), None);
        let roles = vec![
            MemberRole {
                handle: "neon".into(),
                role: "Lead".into(),
            },
            MemberRole {
                handle: "opus".into(),
                role: "Reviewer".into(),
            },
            MemberRole {
                handle: "ada".into(),
                role: "Security reviewer".into(),
            },
        ];
        assert_eq!(
            format_team_roles(&roles, None).unwrap(),
            "[Team Roles]\n\
             - @neon: Lead. Splits the work into clear tasks, decides open questions, and checks the result before reporting to the user.\n\
             - @opus: Reviewer. Checks plans and finished work for bugs, regressions and missing tests, and reports what must change.\n\
             - @ada: Security reviewer.\n\
             The user's messages and the team's own instructions win over these roles.\n\
             [End Team Roles]"
        );
        let two_builders = vec![
            MemberRole {
                handle: "a".into(),
                role: "Builder".into(),
            },
            MemberRole {
                handle: "b".into(),
                role: "Builder".into(),
            },
        ];
        let block = format_team_roles(&two_builders, None).unwrap();
        assert!(block.contains(
            "Builders share one folder: each changes only the files of its own task.\nThe user's messages"
        ));
        let one = format_team_roles(&two_builders[..1], None).unwrap();
        assert!(!one.contains("Builders share"));
        assert_eq!(
            format_team_roles(
                &[MemberRole {
                    handle: "p".into(),
                    role: "Planner".into()
                }],
                None
            )
            .unwrap()
            .lines()
            .nth(1),
            Some(
                "- @p: Planner. Turns the goal into a short plan others can implement, with files, steps and checks."
            )
        );
        assert_eq!(
            format_team_roles(
                &[MemberRole {
                    handle: "r".into(),
                    role: "Researcher".into()
                }],
                None
            )
            .unwrap()
            .lines()
            .nth(1),
            Some("- @r: Researcher. Finds facts in the code, docs and web, and reports them with sources.")
        );
    }

    #[test]
    fn unknown_handles_follow_mention_and_skip_rules() {
        let handles: Vec<String> = ["opus", "neon", "flash"].map(String::from).to_vec();
        assert_eq!(
            unknown_handles("Ask @opus-1 and @ghost, then @ghost again.", &handles),
            [
                ("opus-1".to_string(), Some("opus".to_string())),
                ("ghost".to_string(), None),
            ]
        );
        assert_eq!(
            unknown_handles("Ask #opus-1 then @NEGH", &["neon".into(), "flash".into()]),
            [("opus-1".to_string(), None), ("NEGH".to_string(), None),]
        );
        // Skips code, paths, colors, keywords, and mentions after a word/dot/slash/underscore.
        let skipped = concat!(
            "```\n@in-fence\n```\n",
            "`@inline` and ``@inline2``\n",
            "@types/node #src/main.rs @site.com\n",
            "#123 #fff #ffff #abcdef #12345678\n",
            "@all @everyone @team @user @handle\n",
            "mail@address a.@dot /@slash _@under\n",
        );
        assert_eq!(unknown_handles(skipped, &handles), []);
        // Trailing `-`/`_` are trimmed before lookup; preceding `-` is allowed.
        assert_eq!(
            unknown_handles("-@ghost-- _x", &handles),
            [("ghost".to_string(), None)]
        );
        assert_eq!(unknown_handles("`@ghost", &handles), []);
    }

    #[test]
    fn team_styles_have_keys_and_resolve_with_a_lead() {
        assert_eq!(
            TeamStyle::ALL,
            [
                TeamStyle::LeadDirects,
                TeamStyle::PlanTogetherFirst,
                TeamStyle::OpenDiscussion
            ]
        );
        for style in TeamStyle::ALL {
            assert_eq!(TeamStyle::from_key(style.key()), Some(style));
        }
        assert_eq!(TeamStyle::from_key("mystery"), None);
        use TeamStyle::{LeadDirects, OpenDiscussion, PlanTogetherFirst};
        assert_eq!(resolve_style(None, true), Some(LeadDirects));
        assert_eq!(resolve_style(None, false), None);
        assert_eq!(resolve_style(Some(LeadDirects), true), Some(LeadDirects));
        assert_eq!(resolve_style(Some(LeadDirects), false), None);
        assert_eq!(
            resolve_style(Some(PlanTogetherFirst), true),
            Some(PlanTogetherFirst)
        );
        assert_eq!(resolve_style(Some(PlanTogetherFirst), false), None);
        assert_eq!(
            resolve_style(Some(OpenDiscussion), true),
            Some(OpenDiscussion)
        );
        assert_eq!(
            resolve_style(Some(OpenDiscussion), false),
            Some(OpenDiscussion)
        );
    }

    #[test]
    fn styles_add_a_line_to_the_roles_block_and_open_rules() {
        let roles = vec![
            MemberRole {
                handle: "neon".into(),
                role: "Lead".into(),
            },
            MemberRole {
                handle: "opus".into(),
                role: "Reviewer".into(),
            },
        ];
        for (style, line) in [
            (
                TeamStyle::LeadDirects,
                "How this team works: the Lead directs. Everyone else waits for a task from the Lead, or for the user to ask them directly, and reports the result to the Lead.",
            ),
            (
                TeamStyle::PlanTogetherFirst,
                "How this team works: plan first. The Lead agrees on a plan with the Planner and Reviewer, if the team has them, before any Builder starts. Builders wait for the Lead's go-ahead, or for the user to ask them directly.",
            ),
            (
                TeamStyle::OpenDiscussion,
                "How this team works: open discussion. Nobody waits for a turn: share ideas, question each other's, and stop when you have nothing new to add.",
            ),
        ] {
            let block = format_team_roles(&roles, Some(style)).unwrap();
            let lines: Vec<&str> = block.lines().collect();
            assert_eq!(lines[0], "[Team Roles]");
            assert_eq!(lines[1], line);
            assert_eq!(lines[2], "- @neon: Lead. Splits the work into clear tasks, decides open questions, and checks the result before reporting to the user.");
            assert_eq!(lines[3], "- @opus: Reviewer. Checks plans and finished work for bugs, regressions and missing tests, and reports what must change.");
            assert_eq!(
                format_team_roles(&roles, None).unwrap(),
                "[Team Roles]\n\
                 - @neon: Lead. Splits the work into clear tasks, decides open questions, and checks the result before reporting to the user.\n\
                 - @opus: Reviewer. Checks plans and finished work for bugs, regressions and missing tests, and reports what must change.\n\
                 The user's messages and the team's own instructions win over these roles.\n\
                 [End Team Roles]"
            );
        }
        assert_eq!(
            format_team_roles(&[], Some(TeamStyle::OpenDiscussion)).unwrap(),
            "[Team Roles]\n\
             How this team works: open discussion. Nobody waits for a turn: share ideas, question each other's, and stop when you have nothing new to add.\n\
             The user's messages and the team's own instructions win over these roles.\n\
             [End Team Roles]"
        );
        assert_eq!(format_team_roles(&[], None), None);

        let closed = lead_rule("neon", false);
        assert!(closed.contains("Only the Lead messages other teammates"));
        let open = lead_rule("neon", true);
        assert_eq!(
            open,
            "This team has a Lead: @neon. To message the Lead, wrap the text in <broadcast to=\"@neon\">...</broadcast>. You can also message other teammates by name: <broadcast to=\"@handle\">...</broadcast> (several: to=\"@a, @b\"). A message that names no teammate goes only to the Lead. A message from the Lead that names no teammate is not delivered. Everyone can still answer the user in normal text. Teammates are separate sessions, reachable only this way: never use your own sub-agent or messaging tools to contact, imitate or replace one."
        );
    }

    #[test]
    fn team_style_json_is_omitted_when_none_and_lenient_when_unknown() {
        let plain = team("Review", &["m"]);
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("\"style\""), "{json}");
        assert!(serde_json::from_str::<SavedTeam>(&json)
            .unwrap()
            .style
            .is_none());

        let mut styled = plain.clone();
        styled.style = Some(TeamStyle::PlanTogetherFirst);
        let json = serde_json::to_string(&styled).unwrap();
        assert!(json.contains("\"style\":\"plan_together_first\""), "{json}");
        assert_eq!(serde_json::from_str::<SavedTeam>(&json).unwrap(), styled);

        let unknown = "{\"id\":\"a1b2c3d4-0000-0000-0000-000000000000\",\"name\":\"n\",\
             \"members\":[{\"provider_id\":\"claude\",\"model_id\":\"m\"}],\
             \"style\":\"something_new\"}";
        let read: SavedTeam = serde_json::from_str(unknown).unwrap();
        assert_eq!(read.name, "n");
        assert_eq!(read.style, None);
    }

    #[test]
    fn builders_use_worktrees_is_omitted_when_false_and_round_trips() {
        let plain = team("Review", &["m"]);
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("builders_use_worktrees"), "{json}");
        assert!(
            !serde_json::from_str::<SavedTeam>(&json)
                .unwrap()
                .builders_use_worktrees
        );

        let mut working = plain.clone();
        working.builders_use_worktrees = true;
        let json = serde_json::to_string(&working).unwrap();
        assert!(json.contains("\"builders_use_worktrees\":true"), "{json}");
        assert_eq!(serde_json::from_str::<SavedTeam>(&json).unwrap(), working);
    }

    #[test]
    fn worktree_prompts_explain_own_copies_and_landing() {
        let two = vec![
            MemberRole {
                handle: "lead".into(),
                role: "Lead".into(),
            },
            MemberRole {
                handle: "b1".into(),
                role: "Builder".into(),
            },
            MemberRole {
                handle: "b2".into(),
                role: "Builder".into(),
            },
        ];
        let off = format_team_roles(&two, None).unwrap();
        assert!(off.contains("Builders share one folder"));
        assert_eq!(
            format_team_roles_with_worktrees(&two, None, false),
            Some(off)
        );

        let on = format_team_roles_with_worktrees(&two, None, true).unwrap();
        assert!(on.contains(
            "Each Builder has its own copy of the project: finish your task there and report; do not edit the main folder."
        ));
        assert!(!on.contains("Builders share one folder"));
        let one = format_team_roles_with_worktrees(&two[..2], None, true).unwrap();
        assert!(one.contains("Each Builder has its own copy of the project"));
        assert!(!format_team_roles(&two[..2], None)
            .unwrap()
            .contains("Each Builder has its own copy"));

        let worktrees = vec![
            ("b1".to_string(), "/tmp/wt/b1".to_string()),
            ("b2".to_string(), "/tmp/wt/b2".to_string()),
        ];
        assert_eq!(worktree_rule(&[], Some("lead")), None);
        let with_lead = worktree_rule(&worktrees, Some("lead")).unwrap();
        assert!(with_lead.starts_with(
            "Each Builder works in its own copy of the project (a git worktree): @b1 in /tmp/wt/b1, @b2 in /tmp/wt/b2. Everyone else works in the main folder. A Builder's changes are not in the main folder until they are landed. Coordinate commits, branches and pushes: only do them in the main folder, after landing."
        ));
        assert!(with_lead.contains(
            "Only the Lead lands: after a Builder reports, @lead checks its work and writes <land>@b1</land>. Xade Code copies the changes into the main folder and answers with the result."
        ));
        assert!(with_lead.ends_with(
            "Never write teammates' @handles in commits, pull requests or issues: GitHub would notify a stranger with that name."
        ));
        let no_lead = worktree_rule(&worktrees, None).unwrap();
        assert!(no_lead.contains("The user lands a Builder's work with a button."));
        assert!(!no_lead.contains("Only the Lead lands"));

        let preview = worktree_rule(
            &[("b1".to_string(), WORKTREE_PREVIEW_PATH.to_string())],
            Some("lead"),
        )
        .unwrap();
        assert!(preview.contains("@b1 in <its own folder>"));
        assert_eq!(
            worktree_member_identity("b1", WORKTREE_PREVIEW_PATH),
            "You are @b1, part of a multi-model team. You work in your own copy of the project: <its own folder>. Files git ignores, such as .env, node_modules and build output, are not in it: install or build what you need. Do not commit."
        );
    }

    #[test]
    fn old_team_json_loads_without_roles_and_roles_serialize_only_when_set() {
        let old = "{\"id\":\"a1b2c3d4-0000-0000-0000-000000000000\",\"name\":\"n\",\
             \"members\":[{\"provider_id\":\"claude\",\"model_id\":\"m\"}]}";
        let read: SavedTeam = serde_json::from_str(old).unwrap();
        assert_eq!(read.members[0].role, "");
        let plain = team("Review", &["m"]);
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("\"role\""));
        let mut roled = plain.clone();
        roled.members[0].role = "Lead".into();
        let json = serde_json::to_string(&roled).unwrap();
        assert!(json.contains("\"role\":\"Lead\""), "{json}");
        assert_eq!(serde_json::from_str::<SavedTeam>(&json).unwrap(), roled);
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
