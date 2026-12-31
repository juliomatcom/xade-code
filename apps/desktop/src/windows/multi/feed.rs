//! The combined team feed.

use std::path::Path;

use super::*;
use crate::chat::media::MediaCache;
use crate::chat::rich::path_links::ChatLink;
use crate::ui::selection_menu;
use crate::workspace::find::ChatFind;

pub(crate) enum CombinedKind {
    User {
        target: Option<String>,
        /// How the prompt reached members that were mid-turn.
        delivery: Option<xade_core::Delivery>,
    },
    MemberReply {
        handle: String,
        provider: ProviderId,
        /// The member and where the message is in its transcript.
        member: SessionId,
        message: (usize, uuid::Uuid),
    },
    Broadcast {
        sender_handle: String,
        sender_provider: ProviderId,
        /// Empty for the whole team.
        targets: Vec<String>,
        /// How the broadcast reached members that were mid-turn.
        delivery: Option<xade_core::Delivery>,
        /// Teammates named when the message was rerouted to the Lead.
        requested: Vec<String>,
        /// The Lead named no teammate, so this chat has a Lead and targets == [sender].
        undelivered: bool,
    },
}

pub(crate) struct CombinedEntry {
    pub(crate) id: uuid::Uuid,
    pub(super) created_at: time::OffsetDateTime,
    pub(super) kind_rank: u8,
    pub(super) order_key: (usize, i64, usize),
    pub(crate) kind: CombinedKind,
    pub(crate) text: String,
}

/// What the Team feed was built from: the team feed length and last id, plus each member's last
/// assistant message id and handle.
#[derive(Default, PartialEq, Eq)]
pub(super) struct FeedKey {
    team_len: usize,
    team_last: Option<uuid::Uuid>,
    members: Vec<(Option<uuid::Uuid>, Option<String>)>,
}

/// The Team feed as last built, and the key that says when to rebuild it.
#[derive(Default)]
pub struct FeedCache {
    pub(super) key: FeedKey,
    pub(super) entries: Arc<Vec<CombinedEntry>>,
}

impl FeedCache {
    pub fn invalidate(&mut self) {
        self.key = FeedKey::default();
    }
}

/// A member's last finalized assistant message id and handle.
fn member_key(m: &SessionVm) -> (Option<uuid::Uuid>, Option<String>) {
    let last_assistant = m
        .messages
        .iter()
        .rev()
        .find(|msg| msg.role == Role::Assistant)
        .map(|msg| msg.id);
    (last_assistant, m.session.agent_handle.clone())
}

/// Revision hash of everything that builds the Team feed, for `find::update` to detect changes.
pub(crate) fn feed_revision(vm: &MultiSessionVm, members: &HashMap<SessionId, SessionVm>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    vm.team_messages.len().hash(&mut h);
    vm.team_messages.last().map(|m| m.id).hash(&mut h);
    for sid in &vm.member_ids {
        if let Some(m) = members.get(sid) {
            member_key(m).hash(&mut h);
        }
    }
    h.finish()
}

/// The Team feed, from the cache unless a message arrived since it was built.
pub(crate) fn combined_feed(
    vm: &mut MultiSessionVm,
    members: &HashMap<SessionId, SessionVm>,
) -> Arc<Vec<CombinedEntry>> {
    let key = FeedKey {
        team_len: vm.team_messages.len(),
        team_last: vm.team_messages.last().map(|m| m.id),
        members: vm
            .member_ids
            .iter()
            .map(|sid| members.get(sid).map_or((None, None), member_key))
            .collect(),
    };
    if vm.feed.key != key {
        vm.feed.entries = Arc::new(collect_combined_feed(vm, members));
        vm.feed.key = key;
    }
    vm.feed.entries.clone()
}

pub(super) fn collect_combined_feed(
    vm: &MultiSessionVm,
    members: &HashMap<SessionId, SessionVm>,
) -> Vec<CombinedEntry> {
    let mut entries = Vec::new();
    for tm in &vm.team_messages {
        let (kind_rank, kind) = match &tm.kind {
            TeamMessageKind::User { target, delivery } => (
                0,
                CombinedKind::User {
                    target: target.clone(),
                    delivery: *delivery,
                },
            ),
            TeamMessageKind::Broadcast {
                sender_handle,
                sender_provider,
                targets,
                delivery,
                requested,
            } => {
                let undelivered = vm.multi.leader().is_some_and(|lead| {
                    lead.eq_ignore_ascii_case(sender_handle)
                        && targets.len() == 1
                        && targets[0].eq_ignore_ascii_case(sender_handle)
                });
                (
                    2,
                    CombinedKind::Broadcast {
                        sender_handle: sender_handle.clone(),
                        sender_provider: *sender_provider,
                        targets: targets.clone(),
                        delivery: *delivery,
                        requested: requested.clone(),
                        undelivered,
                    },
                )
            }
        };
        entries.push(CombinedEntry {
            id: tm.id,
            created_at: tm.created_at,
            kind_rank,
            order_key: (0, tm.seq, 0),
            kind,
            text: tm.content_text.clone(),
        });
    }
    for (member_idx, sid) in vm.member_ids.iter().enumerate() {
        let Some(member) = members.get(sid) else {
            continue;
        };
        let handle = member
            .session
            .agent_handle
            .as_deref()
            .unwrap_or("agent")
            .to_string();
        let default_provider = member.session.provider_id;
        for (at, msg) in member.messages.iter().enumerate() {
            if msg.role != Role::Assistant {
                continue;
            }
            let provider = msg.provider_id.unwrap_or(default_provider);
            let segs = split_broadcast_segments(&msg.content_text);
            for (seg_idx, seg) in segs.into_iter().enumerate() {
                if let TextSegment::Plain(body) = seg {
                    if body.trim().is_empty() {
                        continue;
                    }
                    let id = conversation::segment_id(msg.id, seg_idx);
                    let label = msg
                        .sender_handle
                        .clone()
                        .unwrap_or_else(|| format!("@{handle}"));
                    entries.push(CombinedEntry {
                        id,
                        created_at: msg.created_at,
                        kind_rank: 1,
                        order_key: (member_idx, msg.seq, seg_idx),
                        kind: CombinedKind::MemberReply {
                            handle: label,
                            provider,
                            member: *sid,
                            message: (at, msg.id),
                        },
                        text: if body.contains("<land>") {
                            xade_core::format_land_tags(&body)
                        } else {
                            body
                        },
                    });
                }
            }
        }
    }
    entries.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.kind_rank.cmp(&b.kind_rank))
            .then_with(|| a.order_key.cmp(&b.order_key))
    });
    entries
}

/// The finished turns of every member, and where their cards go in the feed, in time order.
struct FeedCards {
    plans: HashMap<SessionId, conversation::TurnPlans>,
    /// When a card's turn ended, its member and its last message.
    places: std::collections::VecDeque<(time::OffsetDateTime, SessionId, usize)>,
}

impl FeedCards {
    fn new(
        ids: &[SessionId],
        members: &mut HashMap<SessionId, SessionVm>,
        media: &MediaCache,
    ) -> Self {
        let mut plans = HashMap::new();
        let mut places = Vec::new();
        for id in ids {
            let Some(m) = members.get_mut(id) else {
                continue;
            };
            let busy = matches!(
                m.status,
                SessionStatus::Streaming | SessionStatus::NeedsApproval
            );
            let found = conversation::TurnPlans::new(
                &m.messages,
                busy && !m.pending_turn_start,
                &m.cwd,
                m.session.provider_id,
                &m.turn_models,
                media,
                &mut conversation::TurnCaches {
                    changes: &mut m.changes,
                    result_cards: &mut m.result_cards,
                    turn_files: &m.turn_files,
                    turn_checks: &m.turn_checks,
                    running: &m.background_checks,
                },
            );
            places.extend(
                found
                    .cards()
                    .map(|turn| (m.messages[turn.end].created_at, *id, turn.end)),
            );
            plans.insert(*id, found);
        }
        places.sort_by_key(|(at, ..)| *at);
        Self {
            plans,
            places: places.into(),
        }
    }

    /// Takes the next card that belongs before a row from `until` (any, when `None`).
    fn next(&mut self, until: Option<time::OffsetDateTime>) -> Option<(SessionId, usize)> {
        let (at, ..) = self.places.front()?;
        if until.is_some_and(|until| *at >= until) {
            return None;
        }
        self.places.pop_front().map(|(_, id, end)| (id, end))
    }

    /// Draws a member's card; returns what was clicked in it.
    fn show(
        &self,
        ui: &mut egui::Ui,
        rows: &mut scroll_list::Rows<'_>,
        (id, end): (SessionId, usize),
        members: &mut HashMap<SessionId, SessionVm>,
        owner: ShaderOwner,
        env: &Env,
    ) -> Option<(SessionId, conversation::CardClick)> {
        let m = members.get_mut(&id)?;
        let busy = matches!(
            m.status,
            SessionStatus::Streaming | SessionStatus::NeedsApproval
        );
        let local_check_name = m.local_check.as_ref().map(|r| r.name.clone());
        let can_ask_agent = m.status == SessionStatus::Idle
            && m.running_checks.is_empty()
            && m.local_check.is_none();
        let active_checks: Vec<String> = m
            .running_checks
            .iter()
            .cloned()
            .chain(local_check_name.iter().cloned())
            .collect();
        let (last_edit, checks_loading) = env.checks_for_member(id);
        let latest = self.plans.get(&id)?.latest_card_end();
        let worktree_handle = m.session.agent_handle.clone().unwrap_or_default();
        let is_worktree = m.session.worktree_path.is_some();
        let worktree_landed_at = m.session.worktree_landed_at;
        let turn = conversation::TurnView {
            messages: &m.messages,
            plan: self.plans.get(&id)?.ending_at(end)?,
            cwd: &m.cwd,
            provider: m.session.provider_id,
            reviewers: &m.reviewers,
            provider_names: &m.provider_names,
            review_running: m.review_running,
            owner,
            checks_enabled: m.session.checks_enabled,
            shell_proxy_inactive: m.shell_proxy_inactive,
            busy,
            running_checks: &active_checks,
            local_check_name: local_check_name.as_deref(),
            run_all: m.run_all.is_some(),
            local_check_error: m.local_check_error.as_ref(),
            can_ask_agent,
            local_runs: &m.local_check_runs,
            checks_loading,
            workspace_last_edit: last_edit,
            app_started_at: env.app_started_at,
            worktree: is_worktree.then(|| conversation::WorktreeCard {
                handle: &worktree_handle,
                landed_at: worktree_landed_at,
                exists: m.worktree_exists,
                latest: latest == Some(end),
                idle: m.status == SessionStatus::Idle,
                landing: m.worktree_landing,
                removing: m.worktree_removing,
                error: m.worktree_error.as_deref(),
            }),
        };
        let caches = conversation::TurnCaches {
            changes: &mut m.changes,
            result_cards: &mut m.result_cards,
            turn_files: &m.turn_files,
            turn_checks: &m.turn_checks,
            running: &m.background_checks,
        };
        let click = turn.show(ui, rows, env.media, caches)?;
        Some((id, click))
    }

    /// The turn plan of the message a reply came from.
    fn plan(
        &self,
        entry: &CombinedEntry,
        members: &HashMap<SessionId, SessionVm>,
    ) -> Option<&conversation::TurnPlan> {
        let CombinedKind::MemberReply {
            member,
            message: (at, id),
            ..
        } = &entry.kind
        else {
            return None;
        };
        // A rewound transcript no longer has it there until the feed is rebuilt.
        (members.get(member)?.messages.get(*at)?.id == *id)
            .then(|| self.plans.get(member)?.of_message(*at))?
    }
}

pub(super) fn team_feed(
    ui: &mut egui::Ui,
    vm: &mut MultiSessionVm,
    members: &mut HashMap<SessionId, SessionVm>,
    md_cache: &mut CommonMarkCache,
    env: &Env,
    handles: &[String],
) -> Option<ChatLink> {
    let media = env.media;
    let tw = &crate::i18n::t().windows;
    let now = std::time::Instant::now();
    let entries = combined_feed(vm, members);
    let mut cards = FeedCards::new(&vm.member_ids, members, media);
    let mut card_click = None;
    let owner = ShaderOwner::Multi(vm.multi.id);
    let place = Place {
        workspace_id: vm.multi.workspace_id,
        cwd: vm.cwd.clone(),
        worktree: None,
        team: vm.saved_team.clone(),
    };
    let any_live = vm.member_ids.iter().any(|sid| {
        members.get(sid).is_some_and(|m| {
            !m.live_text.is_empty()
                || m.thinking_tokens.is_some()
                || m.status_text.is_some()
                || m.live_rate(now).is_some()
        })
    });
    let working_clis = working::clis(
        vm.member_ids
            .iter()
            .filter_map(|id| members.get(id))
            .map(|m| (m.session.provider_id, &m.status, m.live_text.as_str())),
    );
    let mut open_file = None;
    let find_mark = crate::workspace::find::mark(
        ui.ctx(),
        crate::workspace::WindowKind::MultiSession(vm.multi.id),
    );
    let jump = find_mark
        .as_ref()
        .is_some_and(|m| crate::workspace::find::take_jump(ui, m));
    let current = find_mark
        .as_ref()
        .and_then(|m| m.matches.get(m.current).copied());
    let feed_id = ("team_feed", vm.multi.id);
    let nav_id = ui.make_persistent_id(feed_id);
    let nav = scroll_nav::take(ui, nav_id);
    let (ids, lead) = super::tabs::tab_order(vm, members);
    let feed_cwd = vm.cwd.clone();
    let out = nav.show_viewport(ui, feed_id, |ui, viewport| {
        theme::chat_text(ui);
        let content_top = ui.cursor().min;
        let dims = crate::settings::background::begin_dims(ui);
        egui::Frame::new()
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                crate::chat::column::show(ui, |ui| {
                    let width = ui.available_width();
                    let mut rows = vm.row_heights.begin(ui, content_top.y, viewport);
                    if entries.is_empty() && !any_live {
                        let ta = &crate::i18n::t().agents;
                        let member_roles: Vec<(xade_core::ProviderId, Option<String>)> = ids
                            .iter()
                            .filter_map(|id| members.get(id))
                            .map(|m| {
                                let role = m
                                    .session
                                    .agent_handle
                                    .as_deref()
                                    .and_then(|handle| {
                                        vm.multi.roles.iter().find(|r| {
                                            r.handle.eq_ignore_ascii_case(handle)
                                                && !r.role.trim().is_empty()
                                        })
                                    })
                                    .map(|r| {
                                        crate::agents::teams::modal::role_display(&r.role, ta)
                                    });
                                (m.session.provider_id, role)
                            })
                            .collect();
                        let clis: Vec<crate::chat::welcome::Item<'_>> = member_roles
                            .iter()
                            .map(|(cli, role)| crate::chat::welcome::Item {
                                cli: *cli,
                                role: role.as_deref(),
                            })
                            .collect();
                        crate::chat::welcome::show(
                            ui,
                            &clis,
                            crate::chat::welcome::Row {
                                large: true,
                                lead: lead.is_some(),
                            },
                            tw.multi_team_ready,
                        );
                    }
                    for (i, entry) in entries.iter().enumerate() {
                        while let Some(at) = cards.next(Some(entry.created_at)) {
                            card_click = card_click
                                .take()
                                .or(cards.show(ui, &mut rows, at, members, owner, env));
                        }
                        let lines = entry.text.len() as f32 / (width / 8.0).max(20.0);
                        let spec = RowSpec {
                            key: scroll_list::key(entry.id),
                            estimate: (58.0 + lines * 18.0).clamp(66.0, 622.0),
                            force: current == Some(i),
                        };
                        let mut chat_find =
                            find_mark
                                .as_ref()
                                .filter(|_| current == Some(i))
                                .map(|mark| ChatFind {
                                    query: mark.query.clone(),
                                    len: mark.len,
                                    nth: mark.current - mark.matches.partition_point(|&x| x < i),
                                    seen: 0,
                                    jump,
                                });
                        let plan = cards.plan(entry, members);
                        let drawn = rows.row(ui, spec, |ui| {
                            let mut view = RichView {
                                md_cache: &mut *md_cache,
                                links: &mut vm.path_links,
                                blocks: &mut vm.rich_blocks,
                                media,
                                cwd: entry_cwd(entry, &feed_cwd, members),
                                find: chat_find.as_mut(),
                                shader_owner: ShaderOwner::Multi(vm.multi.id),
                                skip_media: plan.map_or(&[], |plan| &plan.suppress_media),
                                hide_checks: plan.is_some_and(|plan| plan.hide_checks),
                            };
                            let pending = vm.pending_messages.contains(&entry.id);
                            let drawn = ui.scope(|ui| {
                                let chat = (&place, vm.multi.id);
                                combined_entry_row(ui, &mut view, chat, entry, pending, env)
                            });
                            if open_file.is_none() {
                                open_file = drawn.inner;
                            }
                            drawn.response.rect
                        });
                        if let Some(rect) = drawn {
                            let kind = crate::ui::effects::Kind::Message;
                            crate::ui::effects::mark(ui, kind, rect, theme::CARD_RADIUS, false);
                        }
                        if let (Some(f), Some(rect)) = (&chat_find, drawn) {
                            ui.painter()
                                .rect_filled(rect.expand(3.0), 0.0, theme::find_block());
                            // The word was scrolled to as it drew; the message when none was.
                            if jump && f.seen <= f.nth {
                                ui.scroll_to_rect(rect, Some(egui::Align::Center));
                            }
                        }
                        ui.add_space(8.0);
                    }
                    while let Some(at) = cards.next(None) {
                        card_click = card_click
                            .take()
                            .or(cards.show(ui, &mut rows, at, members, owner, env));
                    }
                    // Show live streaming output or thinking state for busy members at the bottom.
                    for sid in &vm.member_ids {
                        let Some(member) = members.get(sid) else {
                            continue;
                        };
                        if member.live_text.is_empty()
                            && member.thinking_tokens.is_none()
                            && member.status_text.is_none()
                            && member.live_rate(now).is_none()
                        {
                            continue;
                        }
                        let handle = member.session.agent_handle.as_deref().unwrap_or("agent");
                        let provider = member.session.provider_id;
                        ui.horizontal_top(|ui| {
                            let (rect, _) = ui
                                .allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
                            if let Some(tex) = conversation::cli_symbol(ui.ctx(), provider) {
                                egui::Image::new(&tex).paint_at(ui, rect);
                            }
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!("@{handle}"))
                                            .small()
                                            .strong()
                                            .color(theme::text()),
                                    );
                                    ui.label(
                                        RichText::new(tw.multi_responding)
                                            .small()
                                            .color(theme::text_muted()),
                                    );
                                    if let Some((rate, remaining)) = member.live_rate(now) {
                                        ui.ctx().request_repaint_after(remaining);
                                        ui.label(
                                            RichText::new("\u{b7}")
                                                .small()
                                                .color(theme::text_muted()),
                                        );
                                        ui.add(egui::Label::new(
                                            RichText::new(composer::format_rate(rate))
                                                .small()
                                                .strong()
                                                .color(theme::text()),
                                        ))
                                        .on_hover_text(crate::i18n::t().chat.meters_rate_tip_live);
                                    }
                                });
                                if !member.live_text.is_empty() {
                                    let mut view = RichView {
                                        md_cache: &mut *md_cache,
                                        links: &mut vm.path_links,
                                        blocks: &mut vm.rich_blocks,
                                        media,
                                        cwd: &member.cwd,
                                        find: None,
                                        shader_owner: ShaderOwner::Multi(vm.multi.id),
                                        skip_media: &[],
                                        hide_checks: false,
                                    };
                                    background::backed(ui, |ui| {
                                        view.live(ui, ("team_live", sid.0), &member.live_text);
                                    });
                                } else if let Some(text) =
                                    member.status_text.clone().or_else(|| {
                                        member.thinking_tokens.map(tw.multi_thinking_tokens)
                                    })
                                {
                                    ui.horizontal(|ui| {
                                        crate::ui::spinner(ui, 12.0);
                                        ui.label(RichText::new(text).color(theme::text_muted()));
                                    });
                                }
                            });
                        });
                        ui.add_space(8.0);
                    }
                    working::show(ui, &working_clis);
                    rows.end(ui, jump || nav.top || nav.bottom || vm.scroll_to_end);
                })
            });
        crate::settings::background::end_dims(ui, dims);
        nav.jump_top(ui, content_top);
        if std::mem::take(&mut vm.scroll_to_end) || nav.bottom {
            ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
        }
    });
    vm.row_heights.after(&out);
    selection_menu::transcript(ui, out.inner_rect);
    scroll_nav::show(ui, &out, nav_id);
    if let Some((id, click)) = card_click {
        if let Some(m) = members.get_mut(&id) {
            if click.shows_review() {
                vm.active_tab = MultiTab::Member(id);
            }
            click.apply(m, ui.ctx());
            session::flush_checks_actions(m, env);
            if let Some(prompt) = session::take_fix_failed_draft(m) {
                let handle = m.session.agent_handle.clone();
                draft_fix_failed_for_member(vm, handles, handle.as_deref(), &prompt);
            }
        }
    }
    open_file
}

pub(super) fn combined_entry_row(
    ui: &mut egui::Ui,
    view: &mut RichView<'_>,
    (place, multi_id): (&Place, MultiSessionId),
    entry: &CombinedEntry,
    pending: bool,
    env: &Env,
) -> Option<ChatLink> {
    let tw = &crate::i18n::t().windows;
    conversation::with_time(ui, entry.created_at, |ui| match &entry.kind {
        CombinedKind::User { target, delivery } => {
            let to = target
                .as_deref()
                .map_or_else(|| tw.multi_to_all.to_string(), |h| (tw.multi_to_handle)(h));
            let beside = conversation::Beside {
                header: Some(&to),
                badge: pending || delivery.is_some(),
                button: None,
                pictures: crate::chat::rich::message::has_attached_images(&entry.text),
            };
            let width = conversation::snug_width(ui, &entry.text, beside);
            conversation::bubble_of(
                ui,
                conversation::Side::Right,
                theme::glass(theme::bg_hover()),
                egui::Stroke::NONE,
                width,
                |ui| {
                    theme::user_text(ui);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&to).small().strong().color(theme::accent()));
                        if pending {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if crate::ui::controls::queued_steer_pill(ui) {
                                        let _ = env.cmd_tx.send(ManagerCmd::SteerTeamMessage {
                                            multi_id,
                                            message_id: entry.id,
                                        });
                                    }
                                },
                            );
                        } else if let Some(d) = delivery {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    crate::ui::controls::delivery_badge(ui, *d);
                                },
                            );
                        }
                    });
                    let find = view.find.as_deref_mut();
                    let clicked = view.links.markdown(
                        ui,
                        view.md_cache,
                        view.cwd,
                        entry.id,
                        &entry.text,
                        find,
                    );
                    crate::chat::rich::message::attached_image_previews(
                        ui,
                        view.md_cache,
                        view.media,
                        view.cwd,
                        view.shader_owner,
                        entry.id,
                        &entry.text,
                    );
                    clicked
                },
            )
        }
        CombinedKind::MemberReply {
            handle, provider, ..
        } => {
            ui.horizontal_top(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
                if let Some(tex) = conversation::cli_symbol(ui.ctx(), *provider) {
                    egui::Image::new(&tex).paint_at(ui, rect);
                }
                background::backed(ui, |ui| {
                    ui.label(RichText::new(handle).small().strong().color(theme::text()));
                    let chat = Chat {
                        place,
                        session_id: None,
                        multi_id: Some(multi_id),
                    };
                    card::message(ui, view, &chat, entry.id, &entry.text)
                })
            })
            .inner
        }
        CombinedKind::Broadcast {
            sender_handle,
            sender_provider,
            targets,
            delivery,
            requested,
            undelivered,
        } => {
            // Subtle bluish bubble on the left, so model-to-model messages stand out from the
            // user's (right) while blending with the window background.
            conversation::bubble(
                ui,
                conversation::Side::Left,
                theme::glass(theme::broadcast_bg()),
                egui::Stroke::new(1.0, theme::broadcast_border()),
                |ui| {
                    ui.horizontal(|ui| {
                        if let Some(tex) = conversation::cli_symbol(ui.ctx(), *sender_provider) {
                            ui.add(
                                egui::Image::new(&tex).fit_to_exact_size(egui::vec2(17.0, 17.0)),
                            );
                        }
                        let label = if *undelivered {
                            (tw.multi_not_delivered)(sender_handle)
                        } else if !requested.is_empty() {
                            (tw.multi_rerouted)(
                                sender_handle,
                                &handles_label(targets),
                                &handles_label(requested),
                            )
                        } else if targets.is_empty() {
                            (tw.multi_to_team)(sender_handle)
                        } else {
                            (tw.multi_to_members)(sender_handle, &handles_label(targets))
                        };
                        ui.label(RichText::new(label).small().strong().color(theme::text()));
                        crate::ui::controls::badge(
                            ui,
                            tw.multi_model_to_model,
                            theme::text_muted(),
                        );
                        if pending {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if crate::ui::controls::queued_steer_pill(ui) {
                                        let _ = env.cmd_tx.send(ManagerCmd::SteerTeamMessage {
                                            multi_id,
                                            message_id: entry.id,
                                        });
                                    }
                                },
                            );
                        } else if let Some(d) = delivery {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| crate::ui::controls::delivery_badge(ui, *d),
                            );
                        }
                    });
                    ui.add_space(4.0);
                    view.message(ui, entry.id, &entry.text)
                },
            )
        }
    })
}

/// The folder a Team feed entry's links and file mentions resolve in: a member's own folder.
fn entry_cwd<'a>(
    entry: &CombinedEntry,
    fallback: &'a Path,
    members: &'a HashMap<SessionId, SessionVm>,
) -> &'a Path {
    match &entry.kind {
        CombinedKind::MemberReply { member, .. } => {
            members.get(member).map_or(fallback, |m| m.cwd.as_path())
        }
        CombinedKind::Broadcast { sender_handle, .. } => members
            .values()
            .find(|m| {
                m.session.agent_handle.as_deref().is_some_and(|handle| {
                    handle.eq_ignore_ascii_case(sender_handle.trim_start_matches('@'))
                })
            })
            .map_or(fallback, |m| m.cwd.as_path()),
        CombinedKind::User { .. } => fallback,
    }
}

/// `@a, @b` for a directed broadcast's targets.
pub(crate) fn handles_label(targets: &[String]) -> String {
    targets
        .iter()
        .map(|h| format!("@{h}"))
        .collect::<Vec<_>>()
        .join(", ")
}
