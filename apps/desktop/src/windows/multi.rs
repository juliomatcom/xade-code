//! Composite Multi-Session window: shared Team feed + per-member tabs + unified `@handle:` composer.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use egui::{Key, Modifiers, RichText};
use egui_commonmark::CommonMarkCache;
use xade_core::{
    parse_user_target, split_broadcast_segments, Effort, MultiSession, MultiSessionId, ProviderId,
    Role, SavedTeam, SavedTeamMember, SessionId, SessionStatus, TeamId, TeamMessage,
    TeamMessageKind, TeamStyle, TextSegment,
};
use xade_runtime::{ManagerCmd, TeamRef};

use crate::agents::memory::card::{self, Chat};
use crate::agents::memory::{self, Place, SharedMemory};
use crate::agents::teams;
use crate::app::SessionVm;
use crate::chat::rich::blocks::RichBlocksCache;
use crate::chat::rich::message::RichView;
use crate::chat::rich::path_links::PathLinks;
use crate::chat::shader::ShaderOwner;
use crate::chat::{composer, conversation};
use crate::settings::config::SendMode;
use crate::settings::keymap::{self, Action};
use crate::settings::{background, theme};
use crate::ui::controls;
use crate::ui::icons;
use crate::ui::scroll_list::{self, RowSpec};
use crate::ui::scroll_nav;
use crate::ui::working;
use crate::windows::header;
use crate::windows::session::{self, ViewOut};
use crate::workspace::{Env, WindowKind};

mod feed;
mod input;
pub mod modal;
mod tabs;
#[cfg(test)]
mod tests;
mod toolbar;

pub use feed::*;
use input::*;
use tabs::*;
use toolbar::*;

/// Matches standalone `composer.rs` input sizing and button geometry.
const INPUT_MIN_ROWS: usize = 2;
const INPUT_MAX_ROWS: usize = 10;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum MultiTab {
    #[default]
    Team,
    Member(SessionId),
}

pub struct MultiSessionVm {
    pub multi: MultiSession,
    pub cwd: PathBuf,
    /// The nested repo a member last edited a file in; the status bar follows it.
    pub active_repo: Option<PathBuf>,
    /// Ordered team member session ids (each member's `SessionVm` lives in `App.sessions`).
    pub member_ids: Vec<SessionId>,
    pub team_messages: Vec<TeamMessage>,
    /// Team feed message ids still waiting to be delivered, from `MultiPendingMessages`.
    pub pending_messages: HashSet<uuid::Uuid>,
    pub active_tab: MultiTab,
    pub input: String,
    pub handle_popup_sel: usize,
    pub handle_popup_dismissed: bool,
    pub handle_popup_rect: Option<egui::Rect>,
    pub mention: crate::chat::mention::MentionState,
    pub attach_note: Option<(String, std::time::Instant)>,
    /// Pasted images still being saved; the composer shows a skeleton and holds Send.
    pub attaching: usize,
    pub broadcasts_paused: bool,
    pub paused_hops: u32,
    pub renaming: Option<String>,
    /// The sticky To: pill: `None` is All. Initialized from the saved team's lead.
    pub sticky_to: Option<String>,
    /// Whether the sticky pill was initialized from the saved roster yet.
    sticky_to_initialized: bool,
    /// The saved team this is one of, kept by `App::sync_team_links`.
    pub saved_team: Option<TeamRef>,
    /// That team's roster as last saved, kept with it by `App::sync_team_links`; empty for a
    /// one-off.
    pub saved_roster: Vec<SavedTeamMember>,
    /// That team's raw style as last saved, kept beside `saved_roster`.
    pub saved_style: Option<TeamStyle>,
    /// That team's Builder-worktree flag as last saved.
    pub saved_builders_use_worktrees: bool,
    /// Whether that team uses bare handles (false for older teams with `-1` numbering).
    pub saved_bare_handles: bool,
    /// The roster this window asked the team to save, until the team reports it saved.
    pub save_sent: Option<Vec<SavedTeamMember>>,
    /// When the team confirmed that save; the header says so for `TEAM_SAVED_FOR`.
    pub team_saved_at: Option<std::time::Instant>,
    /// The name being typed to save this one-off team.
    pub naming_team: Option<String>,
    /// The name field takes the keyboard on its next frame.
    focus_team_name: bool,
    pub path_links: PathLinks,
    pub rich_blocks: RichBlocksCache,
    pub scroll_to_end: bool,
    pub focus_input: bool,
    /// The Team feed, rebuilt only when a message arrives.
    pub feed: FeedCache,
    /// Heights of the Team feed's rows, so only those on screen are drawn.
    pub row_heights: crate::ui::scroll_list::VirtualHeights,
}

/// How long the header says the team was saved.
pub const TEAM_SAVED_FOR: std::time::Duration = std::time::Duration::from_secs(4);

/// Drafts a member card's "Fix failed" prompt into the team composer, targeted at that member.
pub(super) fn draft_fix_failed_for_member(
    vm: &mut MultiSessionVm,
    handles: &[String],
    member_handle: Option<&str>,
    prompt: &str,
) {
    let Some(handle) = member_handle else {
        return;
    };
    strip_target_prefix(&mut vm.input, handles);
    session::draft_fix_failed(&mut vm.input, &mut vm.focus_input, prompt);
    let mut addressed = format!("@{handle}: ");
    addressed.push_str(&vm.input);
    vm.input = addressed;
    vm.focus_input = true;
}

impl MultiSessionVm {
    /// How much longer the header says the team was saved; `None` once it stopped.
    pub fn team_saved_left(&self) -> Option<std::time::Duration> {
        TEAM_SAVED_FOR.checked_sub(self.team_saved_at?.elapsed())
    }

    /// The team reported `saved`: if it is what this window asked for, the header says so.
    pub fn confirm_team_saved(&mut self, saved: &[SavedTeamMember], bare: bool) {
        if self
            .save_sent
            .as_deref()
            .is_some_and(|sent| teams::same_roster(sent, saved, bare))
        {
            self.save_sent = None;
            self.team_saved_at = Some(std::time::Instant::now());
        }
    }

    /// Opens the header's name field, filled with the title.
    pub fn begin_naming_team(&mut self) {
        if self.saved_team.is_none() && self.naming_team.is_none() {
            self.naming_team = Some(self.multi.title.clone());
            self.focus_team_name = true;
        }
    }

    /// Sets the initial sticky To: target: the chat's Lead when live, else the saved team's first
    /// star lead, else All. Runs once.
    pub fn init_sticky_target(&mut self, handles: &[String]) {
        if self.sticky_to_initialized {
            return;
        }
        self.sticky_to_initialized = true;
        let live = |handle: &String| handles.iter().any(|h| h == handle);
        let lead = self
            .multi
            .leader()
            .map(str::to_string)
            .filter(live)
            .or_else(|| {
                teams::lead_handle(&self.saved_roster, self.saved_bare_handles).filter(live)
            });
        self.sticky_to = lead;
    }

    pub fn new(
        multi: MultiSession,
        cwd: PathBuf,
        member_ids: Vec<SessionId>,
        team_messages: Vec<TeamMessage>,
    ) -> Self {
        Self {
            multi,
            cwd,
            active_repo: None,
            member_ids,
            team_messages,
            pending_messages: HashSet::new(),
            active_tab: MultiTab::Team,
            input: String::new(),
            handle_popup_sel: 0,
            handle_popup_dismissed: false,
            handle_popup_rect: None,
            mention: crate::chat::mention::MentionState::default(),
            attach_note: None,
            attaching: 0,
            broadcasts_paused: false,
            paused_hops: 0,
            renaming: None,
            sticky_to: None,
            sticky_to_initialized: false,
            saved_team: None,
            saved_roster: Vec::new(),
            saved_style: None,
            saved_builders_use_worktrees: false,
            saved_bare_handles: false,
            save_sent: None,
            team_saved_at: None,
            naming_team: None,
            focus_team_name: false,
            path_links: PathLinks::default(),
            rich_blocks: RichBlocksCache::default(),
            scroll_to_end: false,
            focus_input: false,
            feed: FeedCache::default(),
            row_heights: Default::default(),
        }
    }

    /// Aggregate status across members: NeedsApproval > Streaming > Error > Idle.
    pub fn aggregate_status(&self, sessions: &HashMap<SessionId, SessionVm>) -> SessionStatus {
        let mut any_streaming = false;
        let mut first_error = None;
        for sid in &self.member_ids {
            if let Some(vm) = sessions.get(sid) {
                match &vm.shown_status() {
                    SessionStatus::NeedsApproval => return SessionStatus::NeedsApproval,
                    SessionStatus::Streaming | SessionStatus::Starting => any_streaming = true,
                    SessionStatus::Error(e) if first_error.is_none() => {
                        first_error = Some(e.clone())
                    }
                    _ => {}
                }
            }
        }
        if any_streaming {
            SessionStatus::Streaming
        } else if let Some(e) = first_error {
            SessionStatus::Error(e)
        } else {
            SessionStatus::Idle
        }
    }
}

pub fn show(
    ui: &mut egui::Ui,
    vm: &mut MultiSessionVm,
    members: &mut HashMap<SessionId, SessionVm>,
    md_cache: &mut CommonMarkCache,
    env: &Env,
) -> ViewOut {
    let mut out = ViewOut::default();
    let any_busy = vm.member_ids.iter().any(|id| {
        members.get(id).is_some_and(|m| {
            matches!(
                m.status,
                SessionStatus::Streaming | SessionStatus::NeedsApproval
            )
        })
    });
    let agg_status = vm.aggregate_status(members);
    header(ui, vm, members, env, &agg_status, &mut out);

    if vm.broadcasts_paused {
        paused_banner(ui, vm, env);
    }

    // Unified bottom composer stays visible on both Team and Member tabs.
    let handles: Vec<String> = vm
        .member_ids
        .iter()
        .filter_map(|id| members.get(id)?.session.agent_handle.clone())
        .collect();
    vm.init_sticky_target(&handles);
    let chat = ui.available_rect_before_wrap();
    let fresh = vm.team_messages.is_empty()
        && vm.member_ids.iter().all(|id| {
            members
                .get(id)
                .is_none_or(|m| m.messages.is_empty() && m.live_text.is_empty())
        });
    egui::Panel::bottom(("multi_composer", vm.multi.id))
        .resizable(false)
        .show_separator_line(false)
        .frame(
            egui::Frame::new()
                .fill(background::body_fill(ui.ctx()))
                // Its bottom corners are the pane's: square ones would poke out of them.
                .corner_radius(theme::pane_bottom_radius())
                .inner_margin(egui::Margin::same(8)),
        )
        .show(ui, |ui| {
            crate::ui::controls::with_message_box_halo(ui, chat, vm.multi.id.0, fresh, |ui| {
                crate::chat::column::show(ui, |ui| {
                    if let MultiTab::Member(sid) = vm.active_tab {
                        if let Some(member) = members.get_mut(&sid) {
                            session::banner(ui, member, env);
                            member.transcript.sync(&member.messages);
                            composer::cost_notes(ui, member, env);
                        }
                    }
                    Some(unified_composer(
                        ui, vm, &handles, members, any_busy, env, &mut out,
                    ))
                })
            });
        });

    egui::CentralPanel::default()
        .frame(egui::Frame::NONE)
        .show(ui, |ui| {
            // The tabs float translucent over the chat, which scrolls behind them; the chat is
            // inset by the bar's height from last frame so its first message starts below it.
            let bar_id = ui.make_persistent_id(("multi_top_bar", vm.multi.id));
            let bar_height: f32 = ui.ctx().data(|d| d.get_temp(bar_id)).unwrap_or_default();
            let area = ui.max_rect();
            scroll_nav::set_top_inset(ui, bar_height);
            match vm.active_tab {
                MultiTab::Team => {
                    out.open_file = team_feed(ui, vm, members, md_cache, env, &handles);
                }
                MultiTab::Member(sid) => {
                    let (last_edit, checks_loading) = env.checks_for_member(sid);
                    if let Some(member) = members.get_mut(&sid) {
                        out.open_file = conversation::show(
                            ui,
                            member,
                            md_cache,
                            env.media,
                            &handles,
                            last_edit,
                            env.app_started_at,
                            checks_loading,
                        );
                        session::flush_checks_actions(member, env);
                        if let Some(prompt) = session::take_fix_failed_draft(member) {
                            let handle = member.session.agent_handle.clone();
                            draft_fix_failed_for_member(vm, &handles, handle.as_deref(), &prompt);
                        }
                    }
                }
            }
            let mut bar = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(area)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            // Registered before the bar's own widgets: presses on its gaps neither select nor
            // click the chat text underneath, while the tabs on top still take theirs.
            let cover = egui::Rect::from_min_size(area.min, egui::vec2(area.width(), bar_height));
            bar.interact(cover, bar_id.with("cover"), egui::Sense::click_and_drag());
            let veil = bar.painter().add(egui::Shape::Noop);
            let shown = egui::Frame::new().show(&mut bar, |ui| {
                ui.set_width(ui.available_width());
                tab_bar(ui, vm, members, env);
                if vm.active_tab == MultiTab::Team {
                    approval_jump_strip(ui, vm, members);
                }
            });
            let rect = shown.response.rect;
            bar.painter()
                .set(veil, background::bar_veil(ui.ctx(), rect));
            let height = rect.height();
            if height != bar_height {
                ui.ctx().data_mut(|d| d.insert_temp(bar_id, height));
                ui.ctx().request_repaint();
            }
        });
    out
}
