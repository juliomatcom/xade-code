//! The scrolling transcript of one session.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;

use egui::{Color32, RichText};
use egui_commonmark::CommonMarkCache;
use xade_core::{Delivery, Message, ProviderId, Role, SessionId, SessionStatus};

use crate::agents::memory::card::{self, Chat};
use crate::agents::memory::{Place, SharedMemory};
use crate::app::SessionVm;
use crate::chat::media::{MediaCache, MediaKey};
use crate::chat::rich::message::RichView;
use crate::chat::rich::path_links::{ChatLink, PathLinks};
use crate::chat::rich::tool_card::{self, CardStatus};
use crate::chat::shader::ShaderOwner;
use crate::settings::theme;
use crate::ui::scroll_list::{self, RowSpec};
use crate::ui::scroll_nav;
use crate::ui::selection_menu;
use crate::ui::working;
use crate::workspace::find::ChatFind;
use xade_proof::LastEdit;

mod bubble;
#[cfg(test)]
pub(crate) mod card_cases;
mod errors;
mod ghost;
mod symbols;
#[cfg(test)]
mod tests;
mod transcript;
mod turn_card;

pub(crate) use bubble::*;
pub(crate) use errors::*;
pub(crate) use symbols::*;
pub use transcript::*;
pub(crate) use turn_card::*;

/// Draws the transcript; returns a file link the user clicked.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    vm: &mut SessionVm,
    md_cache: &mut CommonMarkCache,
    media: &MediaCache,
    team_handles: &[String],
    workspace_last_edit: Option<LastEdit>,
    app_started_at: time::OffsetDateTime,
    checks_loading: bool,
) -> Option<ChatLink> {
    let t = &crate::i18n::t().chat;
    let mark_target = match vm.session.multi_session_id {
        Some(mid) => crate::workspace::WindowKind::MultiSession(mid),
        None => crate::workspace::WindowKind::Session(vm.session.id),
    };
    let find_mark = crate::workspace::find::mark(ui.ctx(), mark_target);
    let session_id = vm.session.id;
    let provider = vm.session.provider_id;
    let checks_enabled = vm.session.checks_enabled;
    let vm_multi = vm.session.multi_session_id.is_some();
    let multi_id = vm.session.multi_session_id;
    let shader_owner = multi_id
        .map(ShaderOwner::Multi)
        .unwrap_or(ShaderOwner::Session(session_id));
    let my_handle = vm.session.agent_handle.clone().unwrap_or_default();
    let is_worktree = vm.session.worktree_path.is_some();
    let worktree_landed_at = vm.session.worktree_landed_at;
    let worktree_exists = vm.worktree_exists;
    let worktree_landing = vm.worktree_landing;
    let worktree_removing = vm.worktree_removing;
    let worktree_error = vm.worktree_error.clone();
    let place = Place {
        workspace_id: vm.session.workspace_id,
        cwd: vm.main_cwd.clone(),
        worktree: vm.session.worktree_path.clone(),
        team: multi_id.and_then(|id| SharedMemory::active(ui.ctx())?.lock().team_of(id)),
    };
    let mut review = None;
    let mut open = None;
    let mut use_prompt: Option<String> = None;
    let mut card_click = CardClick::default();
    let rewindable = vm.rewindable();
    let mut rewind_click: Option<uuid::Uuid> = None;
    // Erased messages fade out on egui's clock; with animations off they go at once.
    let now = ui.ctx().input(|i| i.time);
    if vm.rewind.fading.is_active() {
        if ui.style().animation_time <= 0.0 {
            vm.rewind.fading.clear();
        } else if vm.rewind.fading.tick(now) {
            ui.ctx().request_repaint();
        }
        if !vm.rewind.fading.is_active() {
            vm.finish_fade();
        }
    }
    let SessionVm {
        cwd,
        messages,
        path_links,
        rich_blocks,
        changes,
        result_cards,
        shell_proxy_inactive,
        turn_files,
        turn_checks,
        background_checks,
        running_checks,
        local_check,
        local_check_error,
        local_check_runs,
        run_all,
        turn_models,
        live_text,
        thinking_tokens,
        status_text,
        status,
        pending_turn_start,
        background,
        pending_permission,
        error,
        scroll_to_end,
        scroll_to_message,
        transcript,
        row_heights,
        reviewers,
        provider_names,
        review_running,
        rewind,
        ..
    } = &mut *vm;
    let scroll_review = scroll_to_message.take();
    result_cards.set_shell_proxy_inactive(*shell_proxy_inactive);
    transcript.sync(messages);
    let transcript = &*transcript;
    let busy = matches!(
        status,
        SessionStatus::Streaming | SessionStatus::NeedsApproval
    );
    let local_check_name = local_check.as_ref().map(|running| running.name.clone());
    let can_ask_agent =
        *status == SessionStatus::Idle && running_checks.is_empty() && local_check.is_none();
    let active_checks: Vec<String> = running_checks
        .iter()
        .cloned()
        .chain(local_check_name.iter().cloned())
        .collect();
    let plan_busy = busy && !*pending_turn_start;
    let plans = TurnPlans::new(
        messages,
        plan_busy,
        cwd,
        provider,
        turn_models,
        media,
        &mut TurnCaches {
            changes,
            result_cards,
            turn_files,
            turn_checks,
            running: background_checks,
        },
    );
    let latest_card_end = plans.latest_card_end();
    // A team's member is always the same provider, whoever wrote the history it started with.
    let provider_changes = match multi_id {
        Some(_) => Vec::new(),
        None => provider_changes(messages, provider),
    };
    let mut provider_changes = provider_changes.into_iter().peekable();
    // Scrolls to the current match once per step.
    let jump = find_mark
        .as_ref()
        .is_some_and(|m| crate::workspace::find::take_jump(ui, m));
    // A call's result and how its card reads.
    let outcome = |m: &Message| {
        let result = m
            .tool_use_id
            .as_deref()
            .and_then(|t| transcript.results.get(t))
            .map(|&r| &messages[r]);
        let status = match result {
            Some(r) if r.is_error => CardStatus::Error,
            Some(_) => CardStatus::Ok,
            None if busy => CardStatus::Running,
            None => CardStatus::Unknown,
        };
        (result, status)
    };
    let scroll_id = ("conversation", session_id);
    let nav_id = ui.make_persistent_id(scroll_id);
    let nav = scroll_nav::take(ui, nav_id);
    // The search's current message is drawn even off screen, so it can be scrolled to.
    let current = find_mark
        .as_ref()
        .and_then(|m| m.matches.get(m.current).copied());
    let out = nav.show_viewport(ui, scroll_id, |ui, viewport| {
        theme::chat_text(ui);
        let content_top = ui.cursor().min;
        let dims = crate::settings::background::begin_dims(ui);
        egui::Frame::new()
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                crate::chat::column::show(ui, |ui| {
                    let width = ui.available_width();
                    let mut rows = row_heights.begin(ui, content_top.y, viewport);
                    for (i, m) in messages.iter().enumerate() {
                        if let Some((_, change)) = provider_changes.next_if(|(at, _)| *at == i) {
                            let spec = RowSpec {
                                key: scroll_list::key((m.id, "provider")),
                                estimate: ui.spacing().interact_size.y,
                                force: false,
                            };
                            rows.row(ui, spec, |ui| {
                                row(ui, |ui| provider_divider(ui, change, provider_names))
                            });
                        }
                        let run = transcript.run_of[i].as_ref();
                        // A group is drawn once, with its first call.
                        let draw = run.is_none_or(|(a, _)| *a == i)
                            && !(m.role == Role::Assistant
                                && plans
                                    .of_message(i)
                                    .is_some_and(|plan| plan.hidden_message == Some(m.id)));
                        if draw {
                            // The current message marks its own matches as it draws.
                            let mut chat_find = find_mark
                                .as_ref()
                                .filter(|_| current == Some(i))
                                .map(|mark| ChatFind {
                                    query: mark.query.clone(),
                                    len: mark.len,
                                    nth: mark.current - mark.matches.partition_point(|&x| x < i),
                                    seen: 0,
                                    jump,
                                });
                            let spec = RowSpec {
                                key: scroll_list::key((m.id, "message")),
                                estimate: estimate(m, run.is_some(), width),
                                force: current == Some(i) || scroll_review == Some(m.id),
                            };
                            let drawn = rows.row(ui, spec, |ui| {
                                row(ui, |ui| match m.role {
                                    _ if run.is_some() => {
                                        let (a, b) = *run.unwrap_or(&(i, i));
                                        let calls: Vec<tool_card::GroupCall> = messages[a..=b]
                                            .iter()
                                            .filter(|c| c.role == Role::ToolCall)
                                            .map(|call| {
                                                let (result, status) = outcome(call);
                                                tool_card::GroupCall {
                                                    call,
                                                    result,
                                                    status,
                                                }
                                            })
                                            .collect();
                                        tool_card::group(ui, md_cache, &calls);
                                    }
                                    Role::User => {
                                        let mut rewind = false;
                                        let can_rewind = rewindable.contains(&m.id);
                                        let rewind_btn = can_rewind.then_some(&mut rewind);
                                        let clicked =
                                            with_time_and(ui, m.created_at, rewind_btn, |ui| {
                                                user_bubble(
                                                    ui,
                                                    md_cache,
                                                    path_links,
                                                    media,
                                                    cwd,
                                                    shader_owner,
                                                    m,
                                                    chat_find.as_mut(),
                                                )
                                            });
                                        if rewind {
                                            rewind_click = Some(m.id);
                                        }
                                        open = open.take().or(clicked);
                                    }
                                    Role::Assistant => {
                                        let id = m.id;
                                        let text = &m.content_text;
                                        let is_multi = vm_multi;
                                        let clicked = with_time(ui, m.created_at, |ui| {
                                            assistant(ui, avatar_provider(m, provider), |ui| {
                                                if is_diff_review(m) {
                                                    review_header(ui, m, provider_names);
                                                }
                                                let plan = plans.of_message(i);
                                                let skip_media: &[MediaKey] = plan
                                                    .map_or(&[], |plan| {
                                                        plan.suppress_media.as_slice()
                                                    });
                                                let hide_checks =
                                                    plan.is_some_and(|plan| plan.hide_checks);
                                                let mut view = RichView {
                                                    md_cache,
                                                    links: path_links,
                                                    blocks: rich_blocks,
                                                    media,
                                                    cwd,
                                                    find: chat_find.as_mut(),
                                                    shader_owner,
                                                    skip_media,
                                                    hide_checks,
                                                };
                                                let chat = Chat {
                                                    place: &place,
                                                    session_id: Some(session_id),
                                                    multi_id,
                                                };
                                                let opened = if is_multi {
                                                    render_multi_assistant(
                                                        ui,
                                                        &mut view,
                                                        &chat,
                                                        id,
                                                        text,
                                                        (&my_handle, team_handles),
                                                    )
                                                } else {
                                                    card::message(ui, &mut view, &chat, id, text)
                                                };
                                                if is_diff_review(m) {
                                                    use_prompt = use_prompt
                                                        .take()
                                                        .or(suggested_prompt_card(ui, m));
                                                }
                                                opened
                                            })
                                        });
                                        open = open.take().or(clicked);
                                    }
                                    Role::ToolCall => {
                                        let (result, card_status) = outcome(m);
                                        let awaiting =
                                            pending_permission.as_ref().is_some_and(|p| {
                                                m.tool_use_id.as_deref() == Some(&*p.tool_use_id)
                                            });
                                        if tool_card::show(
                                            ui,
                                            md_cache,
                                            m,
                                            result,
                                            card_status,
                                            awaiting,
                                        ) {
                                            review = m.tool_use_id.clone();
                                        }
                                    }
                                    Role::System => {
                                        ui.label(
                                            RichText::new(&m.content_text)
                                                .color(theme::text_muted()),
                                        );
                                    }
                                    Role::ToolResult => {}
                                })
                            });
                            if let Some(rect) = drawn {
                                let kind = crate::ui::effects::Kind::Message;
                                crate::ui::effects::mark(ui, kind, rect, theme::CARD_RADIUS, false);
                            }
                            if scroll_review == Some(m.id) {
                                if let Some(rect) = drawn {
                                    ui.scroll_to_rect(rect, Some(egui::Align::Center));
                                }
                            }
                            if let (Some(f), Some(rect)) = (&chat_find, drawn) {
                                // Only the current message is tinted, not every one that matches.
                                ui.painter().rect_filled(
                                    rect.expand(3.0),
                                    0.0,
                                    theme::find_block(),
                                );
                                // The word was scrolled to as it drew; the message when none was.
                                if jump && f.seen <= f.nth {
                                    ui.scroll_to_rect(rect, Some(egui::Align::Center));
                                }
                            }
                        }
                        // Results draw nothing; cards of one run sit close together.
                        let next_call = transcript.next_is_call[i];
                        let end = run.map_or(i, |(_, b)| *b);
                        if i == end && (run.is_some() || m.role != Role::ToolResult) {
                            ui.add_space(if m.role == Role::ToolCall && next_call {
                                2.0
                            } else {
                                6.0
                            });
                        }
                        // A finished turn ends before the next user message, or at the last one once idle.
                        // A guest's review follows its turn without ending or splitting it.
                        if let Some(plan) = plans.ending_at(i) {
                            let turn = TurnView {
                                messages,
                                plan,
                                cwd,
                                provider,
                                reviewers,
                                provider_names,
                                review_running: *review_running,
                                owner: shader_owner,
                                checks_enabled,
                                shell_proxy_inactive: *shell_proxy_inactive,
                                busy,
                                running_checks: &active_checks,
                                local_check_name: local_check_name.as_deref(),
                                run_all: run_all.is_some(),
                                local_check_error: local_check_error.as_ref(),
                                can_ask_agent,
                                local_runs: local_check_runs,
                                checks_loading,
                                workspace_last_edit,
                                app_started_at,
                                worktree: is_worktree.then(|| WorktreeCard {
                                    handle: &my_handle,
                                    landed_at: worktree_landed_at,
                                    exists: worktree_exists,
                                    latest: latest_card_end == Some(plan.end),
                                    idle: *status == SessionStatus::Idle,
                                    landing: worktree_landing,
                                    removing: worktree_removing,
                                    error: worktree_error.as_deref(),
                                }),
                            };
                            let caches = TurnCaches {
                                changes,
                                result_cards,
                                turn_files,
                                turn_checks,
                                running: background_checks,
                            };
                            if let Some(click) = turn.show(ui, &mut rows, media, caches) {
                                card_click = click;
                            }
                        }
                    }
                    ghost::show(
                        ui,
                        &rewind.fading,
                        now,
                        ghost::Surroundings {
                            md_cache,
                            path_links,
                            rich_blocks,
                            media,
                            cwd,
                            place: &place,
                            provider,
                            session_id,
                            shader_owner,
                        },
                    );
                    if !live_text.is_empty() {
                        ui.scope(|ui| {
                            assistant(ui, provider, |ui| {
                                let mut view = RichView {
                                    md_cache,
                                    links: path_links,
                                    blocks: rich_blocks,
                                    media,
                                    cwd,
                                    find: None,
                                    shader_owner,
                                    skip_media: &[],
                                    hide_checks: false,
                                };
                                view.live(ui, session_id.0, live_text);
                                None
                            });
                        });
                    }
                    // What the provider says it is doing wins over the thinking estimate.
                    let progress = status_text
                        .clone()
                        .or_else(|| thinking_tokens.map(t.conversation_thinking));
                    if let (Some(text), true) = (progress, live_text.is_empty()) {
                        ui.horizontal(|ui| {
                            crate::ui::spinner(ui, 12.0);
                            ui.label(RichText::new(text).color(theme::text_muted()));
                        });
                    }
                    // When the model last answered; from the stored timestamp, so it survives a
                    // restart. Hidden while a turn runs.
                    let last_reply = transcript.last_reply.map(|r| &messages[r]);
                    if let (Some(m), false) = (last_reply, busy) {
                        ui.label(
                            RichText::new((t.conversation_last_reply)(
                                &crate::windows::home::relative_time(m.created_at),
                            ))
                            .small()
                            .color(theme::text_muted()),
                        )
                        .on_hover_text(m.created_at.to_string());
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_secs(30));
                    }
                    if let Some(e) = error {
                        error_block(ui, session_id, e);
                    }
                    let session = (provider, &*status, live_text.as_str());
                    // The reviewer's CLI works too while its review runs.
                    let reviewer = review_running.map(|r| (r, &SessionStatus::Streaming, ""));
                    working::show(ui, &working::clis(std::iter::once(session).chain(reviewer)));
                    if *background > 0 {
                        let text = RichText::new((t.chat_agents_running)(*background))
                            .small()
                            .color(theme::text_muted());
                        let galley = egui::WidgetText::from(text.clone()).into_galley(
                            ui,
                            Some(egui::TextWrapMode::Extend),
                            f32::INFINITY,
                            egui::TextStyle::Small,
                        );
                        let spinner = 10.0;
                        let width = spinner + ui.spacing().item_spacing.x + galley.size().x;
                        ui.horizontal(|ui| {
                            ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
                            crate::ui::spinner_in(ui, spinner, theme::indicator_warn());
                            ui.label(text);
                        });
                    }
                    rows.end(
                        ui,
                        jump || nav.top || nav.bottom || *scroll_to_end || scroll_review.is_some(),
                    );
                })
            });
        crate::settings::background::end_dims(ui, dims);
        // After a send: land on the end, which also re-arms `stick_to_bottom`.
        nav.jump_top(ui, content_top);
        if std::mem::take(scroll_to_end) || nav.bottom {
            ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
        }
    });
    vm.row_heights.after(&out);
    selection_menu::transcript(ui, out.inner_rect);
    scroll_nav::show(ui, &out, nav_id);
    if let Some(prompt) = use_prompt {
        vm.input = prompt;
        vm.focus_input = true;
    }
    if let Some(id) = review {
        vm.open_diff(&id);
    }
    card_click.apply(vm, ui.ctx());
    if rewind_click.is_some() {
        vm.rewind.clicked = rewind_click;
    }
    open
}

#[cfg(test)]
mod probe {
    use egui::{Id, Rect, Ui};

    /// What a row allocated and what it actually painted (visible part, in screen space).
    #[derive(Clone, Copy, Debug)]
    pub struct Row {
        pub allocated: Rect,
        pub painted: Rect,
    }

    fn id() -> Id {
        Id::unique("conversation_probe")
    }

    pub fn start(ui: &Ui) -> usize {
        ui.ctx()
            .graphics(|g| g.get(ui.layer_id()).map_or(0, |l| l.all_entries().len()))
    }

    pub fn finish(ui: &Ui, from: usize, allocated: Rect) {
        let painted = ui.ctx().graphics(|g| {
            let mut r = Rect::NOTHING;
            if let Some(l) = g.get(ui.layer_id()) {
                for cs in l.all_entries().skip(from) {
                    r = r.union(cs.shape.visual_bounding_rect());
                }
            }
            r
        });
        ui.data_mut(|d| {
            d.get_temp_mut_or_default::<Vec<Row>>(id())
                .push(Row { allocated, painted })
        });
    }

    pub fn take(ctx: &egui::Context) -> Vec<Row> {
        ctx.data_mut(|d| std::mem::take(d.get_temp_mut_or_default::<Vec<Row>>(id())))
    }
}
