//! The teams dialog's state, actions and their handlers.

use super::*;

pub(super) const LIST_WIDTH: f32 = 240.0;

pub(super) const DETAIL_WIDTH: f32 = 840.0;

/// The dialog keeps one size whatever it shows.
pub(super) const BODY_HEIGHT: f32 = 520.0;

pub(super) const MODEL_WIDTH: f32 = 190.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Members,
    Instructions,
    Memory,
}

/// A team markdown file as edited, beside what the file held when last read or written.
pub(super) struct MarkdownDoc {
    pub(super) text: String,
    pub(super) saved: String,
    pub(super) hash: u64,
    /// The text of a save the runtime has not answered yet.
    pub(super) saving: Option<String>,
    /// The file changed since it was read: the user picks which version stays.
    pub(super) conflict: bool,
}

impl MarkdownDoc {
    pub(super) fn from_loaded(text: String, hash: u64) -> Self {
        Self {
            saved: text.clone(),
            text,
            hash,
            saving: None,
            conflict: false,
        }
    }

    pub(super) fn dirty(&self) -> bool {
        self.text != self.saved
    }

    pub(super) fn on_saved(&mut self, hash: u64) {
        if let Some(saved) = self.saving.take() {
            self.saved = saved;
            self.hash = hash;
            self.conflict = false;
        }
    }

    pub(super) fn on_conflict(&mut self) {
        self.saving = None;
        self.conflict = true;
    }
}

/// The part of the instructions the Instructions tab edits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Part {
    Everyone,
    /// The block of roster row `n`.
    Member(usize),
    /// Orphan block `n`.
    Orphan(usize),
}

/// A team's `instructions.md` as edited: the part for everyone, one block per roster row (so a
/// block follows its member through a rename or a removal), and orphans: blocks whose handle no
/// member has, kept in the file and sent to nobody.
pub(super) struct InstructionsDoc {
    pub(super) common: String,
    /// In `form.members` order; a missing entry is a blank block.
    pub(super) blocks: Vec<String>,
    pub(super) orphans: Vec<(String, String)>,
    pub(super) part: Part,
    /// The file as `text` writes it, when last read or written.
    pub(super) saved: String,
    pub(super) hash: u64,
    /// The text of a save the runtime has not answered yet.
    pub(super) saving: Option<String>,
    /// The file changed since it was read: the user picks which version stays.
    pub(super) conflict: bool,
}

impl InstructionsDoc {
    /// The file `raw`, its blocks given to the rows with those `handles`.
    pub(super) fn from_loaded(raw: &str, hash: u64, handles: &[String]) -> Self {
        let parts = split_team_instructions(raw);
        let mut blocks = vec![String::new(); handles.len()];
        let mut orphans = Vec::new();
        for (handle, block) in parts.members {
            match handles.iter().position(|h| h.eq_ignore_ascii_case(&handle)) {
                Some(row) => blocks[row] = block,
                None => orphans.push((handle, block)),
            }
        }
        let mut doc = Self {
            common: parts.common,
            blocks,
            orphans,
            part: Part::Everyone,
            saved: String::new(),
            hash,
            saving: None,
            conflict: false,
        };
        doc.saved = doc.text(handles);
        doc
    }

    /// The file this makes, each block under its row's handle now.
    pub(super) fn text(&self, handles: &[String]) -> String {
        let rows = handles.iter().enumerate().map(|(row, handle)| {
            let block = self.blocks.get(row).cloned().unwrap_or_default();
            (handle.clone(), block)
        });
        let members = rows.chain(self.orphans.iter().cloned()).collect();
        join_team_instructions(&TeamInstructions {
            common: self.common.clone(),
            members,
        })
    }

    pub(super) fn dirty(&self, handles: &[String]) -> bool {
        self.text(handles) != self.saved
    }

    /// The text of the part shown.
    pub(super) fn shown(&mut self) -> &mut String {
        match self.part {
            Part::Member(row) => {
                if self.blocks.len() <= row {
                    self.blocks.resize(row + 1, String::new());
                }
                &mut self.blocks[row]
            }
            Part::Orphan(n) if n < self.orphans.len() => &mut self.orphans[n].1,
            Part::Everyone | Part::Orphan(_) => &mut self.common,
        }
    }

    /// Roster row `row` is gone, and its block with it.
    pub(super) fn remove_row(&mut self, row: usize) {
        if row < self.blocks.len() {
            self.blocks.remove(row);
        }
        self.part = match self.part {
            Part::Member(n) if n == row => Part::Everyone,
            Part::Member(n) if n > row => Part::Member(n - 1),
            part => part,
        };
    }

    pub(super) fn on_saved(&mut self, hash: u64) {
        if let Some(saved) = self.saving.take() {
            self.saved = saved;
            self.hash = hash;
            self.conflict = false;
        }
    }

    pub(super) fn on_conflict(&mut self) {
        self.saving = None;
        self.conflict = true;
    }
}

/// The built-in roles paired with their labels in the active UI language.
pub(crate) fn builtin_role_labels(
    t: &crate::i18n::agents::Strings,
) -> [(&'static str, &'static str); 5] {
    [
        (BUILT_IN_ROLES[0], t.teams_role_lead),
        (BUILT_IN_ROLES[1], t.teams_role_planner),
        (BUILT_IN_ROLES[2], t.teams_role_builder),
        (BUILT_IN_ROLES[3], t.teams_role_reviewer),
        (BUILT_IN_ROLES[4], t.teams_role_researcher),
    ]
}

/// The text a role menu shows for a stored role.
pub(crate) fn role_display(role: &str, t: &crate::i18n::agents::Strings) -> String {
    let role = role.trim();
    if role.is_empty() {
        return t.teams_role_none.to_string();
    }
    builtin_role_labels(t)
        .into_iter()
        .find(|(canonical, _)| role.eq_ignore_ascii_case(canonical))
        .map_or_else(|| role.to_string(), |(_, label)| label.to_string())
}

/// A typed role as it should be stored: a built-in in English or the UI language becomes its
/// canonical English name, anything else is cleaned.
pub(super) fn role_from_input(raw: &str, t: &crate::i18n::agents::Strings) -> String {
    let trimmed = raw.trim();
    if let Some((canonical, _)) = builtin_role_labels(t)
        .into_iter()
        .find(|(canonical, label)| {
            trimmed.eq_ignore_ascii_case(canonical) || trimmed.eq_ignore_ascii_case(label)
        })
    {
        return canonical.to_string();
    }
    clean_role(raw)
}

pub(super) fn has_lead_role(members: &[SavedTeamMember]) -> bool {
    members
        .iter()
        .any(|member| member.role.eq_ignore_ascii_case(LEAD_ROLE))
}

pub(crate) fn has_any_role(members: &[SavedTeamMember]) -> bool {
    members.iter().any(|member| !member.role.trim().is_empty())
}

pub(super) fn style_needs_lead(style: TeamStyle) -> bool {
    matches!(style, TeamStyle::LeadDirects | TeamStyle::PlanTogetherFirst)
}

pub(crate) fn style_name(style: TeamStyle, t: &crate::i18n::agents::Strings) -> &'static str {
    match style {
        TeamStyle::LeadDirects => t.teams_style_lead_directs,
        TeamStyle::PlanTogetherFirst => t.teams_style_plan_first,
        TeamStyle::OpenDiscussion => t.teams_style_open_discussion,
    }
}

pub(super) fn style_meaning(style: TeamStyle, t: &crate::i18n::agents::Strings) -> &'static str {
    match style {
        TeamStyle::LeadDirects => t.teams_style_lead_directs_hint,
        TeamStyle::PlanTogetherFirst => t.teams_style_plan_first_hint,
        TeamStyle::OpenDiscussion => t.teams_style_open_discussion_hint,
    }
}

/// The style a team form would get as a new chat: resolved, or the raw choice when a style still
/// waits for a Lead.
pub(crate) fn form_style(form: &SavedTeam) -> Option<TeamStyle> {
    let has_lead = has_lead_role(&form.members);
    resolve_style(form.style, has_lead).or(form.style)
}

/// The muted line under the style picker: the saved style needing a Lead, the no-Lead hint, or
/// the picked style's meaning.
pub(crate) fn style_strip_line(
    form: &SavedTeam,
    t: &crate::i18n::agents::Strings,
) -> Option<&'static str> {
    let has_lead = has_lead_role(&form.members);
    if form.style.is_some_and(style_needs_lead) && !has_lead {
        return Some(t.teams_style_needs_lead);
    }
    match form_style(form) {
        None if !has_lead => Some(t.teams_no_lead_hint),
        Some(style) => Some(style_meaning(style, t)),
        None => None,
    }
}

/// Picks `style`; clicking the already-picked style keeps it.
pub(crate) fn choose_style(form: &mut SavedTeam, style: TeamStyle) {
    form.style = Some(style);
}

/// How many members have the Builder role.
pub(crate) fn builder_count(members: &[SavedTeamMember]) -> usize {
    members
        .iter()
        .filter(|m| m.role.trim().eq_ignore_ascii_case("Builder"))
        .count()
}

/// The Builder-worktree flag after a roster edit. The automatic value is "two or more
/// Builders"; an explicit user choice stays instead.
pub(crate) fn next_worktree_flag(choice: Option<bool>, builders: usize) -> bool {
    choice.unwrap_or(builders >= 2)
}

/// The user's explicit worktree choice a loaded team carries: its value when it differs from
/// the automatic rule, otherwise the automatic rule still applies.
pub(crate) fn loaded_worktree_choice(form: &SavedTeam) -> Option<bool> {
    let auto = builder_count(&form.members) >= 2;
    (form.builders_use_worktrees != auto).then_some(form.builders_use_worktrees)
}

/// Brings `form.builders_use_worktrees` in line with a roster edit.
pub(crate) fn sync_worktree_flag(form: &mut SavedTeam, choice: Option<bool>) {
    form.builders_use_worktrees = next_worktree_flag(choice, builder_count(&form.members));
}

/// Changes one row's role; choosing Lead clears every other row's Lead.
pub(crate) fn apply_role_choice(
    form: &mut SavedTeam,
    choice: Option<bool>,
    row: usize,
    role: String,
) {
    if row >= form.members.len() {
        return;
    }
    if role.eq_ignore_ascii_case(LEAD_ROLE) {
        for (i, member) in form.members.iter_mut().enumerate() {
            if i != row && member.role.eq_ignore_ascii_case(LEAD_ROLE) {
                member.role.clear();
            }
        }
        form.members[row].role = LEAD_ROLE.to_string();
    } else {
        form.members[row].role = role;
    }
    sync_worktree_flag(form, choice);
}

/// The name a duplicated member gets: blank stays blank; otherwise a trailing `-N` is replaced
/// by the first free `-2`, `-3`, ... against the current handles, within 24 characters.
pub(super) fn duplicate_name(name: &str, handles: &[String]) -> String {
    let name = name.trim();
    if name.is_empty() {
        return String::new();
    }
    let base = name
        .rsplit_once('-')
        .filter(|(_, suffix)| !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit()))
        .map_or(name, |(base, _)| base);
    for n in 2u32.. {
        let suffix = format!("-{n}");
        let keep = 24usize.saturating_sub(suffix.len());
        let cut: String = base.chars().take(keep).collect();
        let cut = cut.trim_end_matches('-');
        let candidate = format!("{cut}{suffix}");
        if !handles.iter().any(|h| h.eq_ignore_ascii_case(&candidate)) {
            return candidate;
        }
    }
    unreachable!("a free duplicate handle always exists")
}

/// Appends a copy of row `row`: same model, effort, role (blank for Lead) and instructions block.
pub(super) fn duplicate_row(
    form: &mut SavedTeam,
    instructions: Option<&mut InstructionsDoc>,
    row: usize,
) {
    let Some(source) = form.members.get(row).cloned() else {
        return;
    };
    let handles = teams::team_handles(form);
    let name = duplicate_name(&source.name, &handles);
    let role = if source.role.eq_ignore_ascii_case(LEAD_ROLE) {
        String::new()
    } else {
        source.role
    };
    form.members.push(SavedTeamMember {
        provider_id: source.provider_id,
        model_id: source.model_id,
        effort: source.effort,
        name,
        lead: false,
        role,
    });
    if let Some(doc) = instructions {
        while doc.blocks.len() < form.members.len() - 1 {
            doc.blocks.push(String::new());
        }
        let block = doc.blocks.get(row).cloned().unwrap_or_default();
        doc.blocks.push(block);
    }
}

/// Roles as a new chat gets them: cleaned, omitting blanks, keeping only the first Lead.
pub(super) fn cleaned_form_roles(
    members: &[SavedTeamMember],
    handles: &[String],
) -> Vec<MemberRole> {
    role_snapshot(handles.iter().zip(members.iter().map(|m| m.role.as_str())))
}

/// The read-only preview of what the team is told for `part`, built from the unsaved form with
/// the core formatting functions.
pub(super) fn preview_text(
    form: &SavedTeam,
    doc: &InstructionsDoc,
    handles: &[String],
    part: Part,
) -> String {
    let t = &crate::i18n::t().agents;
    if matches!(part, Part::Orphan(_)) {
        return t.teams_instructions_orphan.to_string();
    }
    let roles = cleaned_form_roles(&form.members, handles);
    let has_lead = roles
        .iter()
        .any(|role| role.role.eq_ignore_ascii_case(LEAD_ROLE));
    let style = resolve_style(form.style, has_lead);
    let lead_handle = roles
        .iter()
        .find(|role| role.role.eq_ignore_ascii_case(LEAD_ROLE))
        .map(|role| role.handle.as_str());
    let worktrees: Vec<(String, String)> =
        if form.builders_use_worktrees && builder_count(&form.members) >= 1 {
            handles
                .iter()
                .zip(form.members.iter())
                .filter(|(_, member)| member.role.trim().eq_ignore_ascii_case("Builder"))
                .map(|(handle, _)| (handle.clone(), xade_core::WORKTREE_PREVIEW_PATH.to_string()))
                .collect()
        } else {
            Vec::new()
        };
    let mut parts: Vec<String> = Vec::new();
    if let Some(lead) = lead_handle {
        parts.push(lead_rule(lead, style == Some(TeamStyle::OpenDiscussion)));
    }
    if let Some(rule) = xade_core::worktree_rule(&worktrees, lead_handle) {
        parts.push(rule);
    }
    if let Some(block) =
        xade_core::format_team_roles_with_worktrees(&roles, style, !worktrees.is_empty())
    {
        parts.push(block);
    }
    let raw = doc.text(handles);
    let handle = match part {
        Part::Member(row) => handles.get(row).map(String::as_str),
        _ => None,
    };
    let (common, own) = format_team_instructions(&raw, handle);
    if let Some(common) = common {
        parts.push(common);
    }
    if let Some(handle) = handle {
        let builder = matches!(part, Part::Member(row) if form.members.get(row)
            .is_some_and(|m| m.role.trim().eq_ignore_ascii_case("Builder")));
        if form.builders_use_worktrees && builder {
            parts.push(xade_core::worktree_member_identity(
                handle,
                xade_core::WORKTREE_PREVIEW_PATH,
            ));
        }
    }
    if let Some(own) = own {
        parts.push(own);
    }
    if parts.is_empty() {
        t.teams_preview_empty.to_string()
    } else {
        parts.join("\n\n")
    }
}

/// Handles mentioned in the common part and member blocks (not orphans) that are not in the team.
pub(super) fn unknown_in_instructions(
    doc: &InstructionsDoc,
    handles: &[String],
) -> Vec<(String, Option<String>)> {
    let mut found: Vec<(String, Option<String>)> = Vec::new();
    // Part by part: a code block left open in one does not hide the next.
    for text in std::iter::once(&doc.common).chain(&doc.blocks) {
        for unknown in unknown_handles(text, handles) {
            if !found
                .iter()
                .any(|(seen, _)| seen.eq_ignore_ascii_case(&unknown.0))
            {
                found.push(unknown);
            }
        }
    }
    found
}

/// A team file "Open in editor" opens.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Doc {
    Instructions,
    Memory,
}

/// Where the user wanted to go while something was unsaved.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Leave {
    Close,
    Select(TeamId),
    New,
    /// The dialogs make way for the editor showing the selected team's file.
    Editor(Doc),
    /// A session of the selected team, started at once.
    Start,
}

/// What a click asks for; applied once the dialog has drawn.
pub(super) enum Action {
    Go(Leave),
    Discard,
    KeepEditing,
    Rename,
    Copy,
    Delete,
    /// Saves the roster and the instructions, whichever changed; their blocks follow the
    /// handles, so the two are written as one when both did.
    Save {
        overwrite: bool,
    },
    SaveMemory {
        overwrite: bool,
    },
    Reload,
    Template(Template),
}

#[derive(Default)]
pub struct TeamsModal {
    /// The saved team shown; `None` while a new one is being composed.
    pub(super) selected: Option<TeamId>,
    /// The roster as edited; a new team lives only here until saved.
    pub(super) form: Option<SavedTeam>,
    /// The selected team's name as edited in the list.
    pub(super) name: String,
    pub(super) tab: Option<Tab>,
    pub(super) instructions: Option<InstructionsDoc>,
    pub(super) instructions_preview: bool,
    pub(super) memory: Option<MarkdownDoc>,
    /// Set when `ReadTeamDetail` fails so the tabs show a Retry instead of spinning forever.
    pub(super) detail_error: Option<String>,
    pub(super) leaving: Option<Leave>,
    /// Copy was clicked: the copy gets selected when it arrives.
    pub(super) awaiting_copy: bool,
    /// The user's explicit worktree checkbox choice, if they made one.
    pub(super) worktree_choice: Option<bool>,
}

impl TeamsModal {
    pub(super) fn tab(&self) -> Tab {
        self.tab.unwrap_or(Tab::Members)
    }

    pub(super) fn saved<'a>(&self, teams: &'a [SavedTeam]) -> Option<&'a SavedTeam> {
        let id = self.selected?;
        teams.iter().find(|t| t.id == id)
    }

    /// Whether the roster or style differs from the saved one; a new team always does.
    pub(super) fn team_dirty(&self, teams: &[SavedTeam]) -> bool {
        match (&self.form, self.saved(teams)) {
            (Some(form), Some(saved)) => {
                form.members != saved.members
                    || form.style != saved.style
                    || form.builders_use_worktrees != saved.builders_use_worktrees
            }
            (Some(_), None) => self.selected.is_none(),
            (None, _) => false,
        }
    }

    /// The handles the roster as edited gives its members.
    pub(super) fn handles(&self) -> Vec<String> {
        self.form
            .as_ref()
            .map(teams::team_handles)
            .unwrap_or_default()
    }

    pub(super) fn instructions_dirty(&self) -> bool {
        let handles = self.handles();
        self.instructions
            .as_ref()
            .is_some_and(|d| d.dirty(&handles))
    }

    pub(super) fn dirty(&self, teams: &[SavedTeam]) -> bool {
        let memory = self.memory.as_ref().is_some_and(MarkdownDoc::dirty);
        self.instructions_dirty() || memory || self.team_dirty(teams)
    }

    /// Whether Save has something to write now: a valid roster, and instructions that wait for
    /// no answer or choice.
    pub(super) fn can_save(&self, teams: &[SavedTeam]) -> bool {
        let Some(form) = &self.form else {
            return false;
        };
        if xade_core::validate_team(form).is_err() {
            return false;
        }
        match &self.instructions {
            Some(doc) if self.instructions_dirty() => doc.saving.is_none() && !doc.conflict,
            _ => self.team_dirty(teams),
        }
    }

    /// Whether the footer Save button can save the active tab now.
    pub(super) fn save_enabled(&self, teams: &[SavedTeam]) -> bool {
        match self.tab() {
            Tab::Memory => self
                .memory
                .as_ref()
                .is_some_and(|doc| doc.dirty() && doc.saving.is_none() && !doc.conflict),
            Tab::Members | Tab::Instructions => self.can_save(teams),
        }
    }

    pub(super) fn clear_detail(&mut self) {
        self.instructions = None;
        self.memory = None;
        self.detail_error = None;
    }

    /// Shows a saved team and asks for its files.
    pub(super) fn select(&mut self, team: &SavedTeam, cmd: &impl Fn(ManagerCmd)) {
        self.selected = Some(team.id);
        self.name.clone_from(&team.name);
        self.form = Some(team.clone());
        self.worktree_choice = loaded_worktree_choice(team);
        self.clear_detail();
        cmd(ManagerCmd::ReadTeamDetail(team.id));
    }

    // ----- reports from the runtime -------------------------------------------------------

    pub fn on_detail(
        &mut self,
        team_id: TeamId,
        instructions: String,
        instructions_hash: u64,
        memory: String,
        memory_hash: u64,
    ) {
        if self.selected != Some(team_id) {
            return;
        }
        self.detail_error = None;
        // Unsaved typing is never replaced.
        if !self.instructions_dirty() {
            let handles = self.handles();
            let doc = InstructionsDoc::from_loaded(&instructions, instructions_hash, &handles);
            self.instructions = Some(doc);
        }
        if self.memory.as_ref().is_none_or(|d| !d.dirty()) {
            self.memory = Some(MarkdownDoc::from_loaded(memory, memory_hash));
        }
    }

    pub fn on_instructions_saved(&mut self, team_id: TeamId, hash: u64) {
        if let Some(doc) = self
            .instructions
            .as_mut()
            .filter(|_| self.selected == Some(team_id))
        {
            doc.on_saved(hash);
        }
    }

    pub fn on_instructions_conflict(&mut self, team_id: TeamId) {
        let Some(doc) = self
            .instructions
            .as_mut()
            .filter(|_| self.selected == Some(team_id))
        else {
            return;
        };
        doc.on_conflict();
        self.tab = Some(Tab::Instructions);
    }

    pub fn on_memory_saved(&mut self, team_id: TeamId, hash: u64) {
        if let Some(doc) = self
            .memory
            .as_mut()
            .filter(|_| self.selected == Some(team_id))
        {
            doc.on_saved(hash);
        }
    }

    pub fn on_memory_conflict(&mut self, team_id: TeamId) {
        if let Some(doc) = self
            .memory
            .as_mut()
            .filter(|_| self.selected == Some(team_id))
        {
            doc.on_conflict();
        }
    }

    /// `before` is what the app held for the team until now.
    pub fn on_team_saved(
        &mut self,
        before: Option<&SavedTeam>,
        saved: &SavedTeam,
        cmd: &impl Fn(ManagerCmd),
    ) {
        let Some(form) = self.form.as_mut().filter(|f| f.id == saved.id) else {
            return;
        };
        if self.selected.is_none() {
            // The new team now exists.
            self.select(saved, cmd);
            return;
        }
        // An untouched roster, style or name follows what was saved elsewhere.
        if before.is_none_or(|b| b.members == form.members) {
            form.members.clone_from(&saved.members);
        }
        if before.is_none_or(|b| b.style == form.style) {
            form.style = saved.style;
        }
        if before.is_none_or(|b| b.builders_use_worktrees == form.builders_use_worktrees) {
            form.builders_use_worktrees = saved.builders_use_worktrees;
            self.worktree_choice = loaded_worktree_choice(form);
        }
        if before.is_none_or(|b| b.name == self.name) {
            self.name.clone_from(&saved.name);
        }
        form.name.clone_from(&saved.name);
    }

    pub fn on_team_copied(&mut self, copy: &SavedTeam, cmd: &impl Fn(ManagerCmd)) {
        if std::mem::take(&mut self.awaiting_copy) {
            self.select(copy, cmd);
        }
    }

    /// `rest` is the list without the deleted team.
    pub fn on_team_deleted(&mut self, id: TeamId, rest: &[SavedTeam], cmd: &impl Fn(ManagerCmd)) {
        if self.selected != Some(id) {
            return;
        }
        self.selected = None;
        self.form = None;
        self.leaving = None;
        self.clear_detail();
        if let Some(next) = rest.first() {
            self.select(next, cmd);
        }
    }

    pub fn is_selected(&self, team_id: TeamId) -> bool {
        self.selected == Some(team_id)
    }

    pub fn on_detail_failed(&mut self, team_id: TeamId, message: String) {
        if self.selected == Some(team_id) {
            self.detail_error = Some(message);
        }
    }

    pub fn on_error(&mut self) {
        if let Some(i) = self.instructions.as_mut() {
            i.saving = None;
        }
        if let Some(m) = self.memory.as_mut() {
            m.saving = None;
        }
        self.awaiting_copy = false;
    }
}

impl App {
    /// Opens the Teams dialog on `team` (else the first one), at `tab`.
    pub fn open_teams(&mut self, team: Option<TeamId>, tab: Tab) {
        // Another Xade Code window may have saved teams since the list was read.
        self.list_teams();
        let mut modal = match self.teams_modal.take() {
            // Already open: what is typed there stays.
            Some(modal) if modal.dirty(&self.saved_teams) => modal,
            _ => TeamsModal::default(),
        };
        modal.tab = Some(tab);
        // Else the team last shown, else the first.
        let wanted = team
            .or(self.last_team)
            .and_then(|id| self.saved_team(id))
            .or_else(|| self.saved_teams.first());
        match wanted {
            Some(team) if modal.dirty(&self.saved_teams) => {
                if modal.selected != Some(team.id) {
                    modal.leaving = Some(Leave::Select(team.id));
                }
            }
            Some(team) => {
                let cmd = |c| {
                    let _ = self.cmd_tx.send(c);
                };
                modal.select(team, &cmd);
            }
            None => {}
        }
        self.teams_modal = Some(modal);
    }

    /// The save shortcut, while the dialog is open.
    pub(crate) fn save_in_teams_modal(&mut self) {
        let Some(mut modal) = self.teams_modal.take() else {
            return;
        };
        let save = match modal.tab() {
            Tab::Members | Tab::Instructions => Action::Save { overwrite: false },
            Tab::Memory => Action::SaveMemory { overwrite: false },
        };
        self.apply_team_action(&mut modal, save);
        self.teams_modal = Some(modal);
    }

    /// Carries out a click; returns false when the dialog should close.
    pub(super) fn apply_team_action(&mut self, modal: &mut TeamsModal, action: Action) -> bool {
        let send = |c| {
            let _ = self.cmd_tx.send(c);
        };
        let team = modal.saved(&self.saved_teams);
        match action {
            Action::Go(to) => {
                if modal.dirty(&self.saved_teams) {
                    modal.leaving = Some(to);
                } else {
                    return self.leave_team(modal, to);
                }
            }
            Action::Discard => {
                if let Some(to) = modal.leaving.take() {
                    return self.leave_team(modal, to);
                }
            }
            Action::KeepEditing => modal.leaving = None,
            Action::Rename => {
                let name = modal.name.trim();
                match team {
                    Some(team) if !name.is_empty() && name != team.name => {
                        send(ManagerCmd::SaveTeam(SavedTeam {
                            name: name.to_string(),
                            ..team.clone()
                        }));
                    }
                    Some(team) => modal.name.clone_from(&team.name),
                    None => {}
                }
            }
            Action::Copy => {
                if let Some(team) = team {
                    modal.awaiting_copy = true;
                    send(ManagerCmd::CopyTeam {
                        source_id: team.id,
                        members_override: None,
                    });
                }
            }
            Action::Delete => {
                if let Some(team) = team {
                    self.pending_delete = Some(PendingDelete {
                        target: PendingDeleteTarget::Team(team.id),
                        title: team.name.clone(),
                        provider: xade_core::ProviderId::Claude,
                    });
                }
            }
            Action::Save { overwrite } => {
                let instructions = modal.instructions_dirty() || overwrite;
                // A new team has no file yet to have changed.
                let new = modal.selected.is_none();
                let changed = modal.team_dirty(&self.saved_teams);
                let handles = modal.handles();
                let Some(form) = modal.form.clone().filter(|f| validate_team(f).is_ok()) else {
                    return true;
                };
                match modal.instructions.as_mut() {
                    Some(doc) if instructions => {
                        // A conflict waits for the user to choose.
                        if doc.saving.is_none() && (overwrite || !doc.conflict) {
                            let text = doc.text(&handles);
                            doc.saving = Some(text.clone());
                            send(ManagerCmd::SaveTeamWithInstructions {
                                team: form,
                                text,
                                expected_hash: (!overwrite && !new).then_some(doc.hash),
                            });
                        }
                    }
                    _ if changed => send(ManagerCmd::SaveTeam(form)),
                    _ => {}
                }
            }
            Action::SaveMemory { overwrite } => {
                if let (Some(team_id), Some(doc)) = (modal.selected, modal.memory.as_mut()) {
                    let changed = doc.dirty() || overwrite;
                    if changed && doc.saving.is_none() && (overwrite || !doc.conflict) {
                        doc.saving = Some(doc.text.clone());
                        send(ManagerCmd::WriteTeamMemory {
                            team_id,
                            text: doc.text.clone(),
                            expected_hash: (!overwrite).then_some(doc.hash),
                        });
                    }
                }
            }
            Action::Reload => {
                if let Some(team) = team {
                    modal.select(team, &send);
                }
            }
            Action::Template(template) => {
                let providers = self.selectable_providers();
                if providers.is_empty() {
                    self.warn(crate::i18n::t().agents.teams_no_provider);
                    return true;
                }
                let choices: Vec<(xade_core::ProviderId, String)> = providers
                    .iter()
                    .map(|&p| (p, modal::default_spec(self, p).model_id))
                    .collect();
                let has_model = choices.iter().any(|(_, model)| !model.trim().is_empty());
                let choices: Vec<_> = if has_model {
                    choices
                        .into_iter()
                        .filter(|(_, model)| !model.trim().is_empty())
                        .collect()
                } else {
                    choices
                };
                let t = &crate::i18n::t().agents;
                let name = if template == Template::Blank {
                    ""
                } else {
                    template.name(t)
                };
                let form = templates::draft(template, name, &choices);
                modal.selected = None;
                modal.clear_detail();
                modal.name.clear();
                modal.tab = Some(Tab::Members);
                let handles = teams::team_handles(&form);
                modal.instructions = Some(InstructionsDoc::from_loaded("", 0, &handles));
                modal.worktree_choice = loaded_worktree_choice(&form);
                modal.form = Some(form);
            }
        }
        true
    }

    pub(super) fn leave_team(&mut self, modal: &mut TeamsModal, to: Leave) -> bool {
        match to {
            Leave::Close => return false,
            Leave::Editor(doc) => {
                let Some(team) = modal.saved(&self.saved_teams) else {
                    return true;
                };
                match doc {
                    Doc::Instructions => self.open_team_instructions(team.id),
                    Doc::Memory => self.open_memory(MemoryScope::Team, Some(team_place(team))),
                }
                // A New Multi-Session dialog under this one comes back as it was left.
                if let Some(draft) = self.multi_create.take() {
                    self.multi_create_parked = Some(draft);
                }
                return false;
            }
            Leave::Start => {
                let Some(team) = modal.saved(&self.saved_teams).cloned() else {
                    return true;
                };
                return !self.start_team(&team);
            }
            Leave::Select(id) => {
                if let Some(team) = self.saved_teams.iter().find(|t| t.id == id) {
                    let cmd = |c| {
                        let _ = self.cmd_tx.send(c);
                    };
                    modal.select(team, &cmd);
                }
            }
            Leave::New => {
                modal.selected = None;
                modal.form = None;
                modal.name.clear();
                modal.worktree_choice = None;
                modal.clear_detail();
            }
        }
        true
    }
}
