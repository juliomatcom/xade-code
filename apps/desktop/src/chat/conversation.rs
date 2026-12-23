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
use crate::chat::changes_summary;
use crate::chat::media::{MediaCache, MediaKey};
use crate::chat::result_card;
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

mod bubble;
mod errors;
mod ghost;
mod symbols;
#[cfg(test)]
mod tests;
mod transcript;

pub(crate) use bubble::*;
pub(crate) use errors::*;
pub(crate) use symbols::*;
pub use transcript::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TurnCardKind {
    Full,
    PictureOnly,
    Framed,
    None,
}

struct TurnCardPlan {
    kind: TurnCardKind,
    suppress_media: Vec<MediaKey>,
    hide_checks: bool,
}

/// Draws the transcript; returns a file link the user clicked.
pub fn show(
    ui: &mut egui::Ui,
    vm: &mut SessionVm,
    md_cache: &mut CommonMarkCache,
    media: &MediaCache,
    team_handles: &[String],
    workspace_last_edit: Option<time::OffsetDateTime>,
    app_started_at: time::OffsetDateTime,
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
    let place = Place {
        workspace_id: vm.session.workspace_id,
        cwd: vm.cwd.clone(),
        team: multi_id.and_then(|id| SharedMemory::active(ui.ctx())?.lock().team_of(id)),
    };
    let mut review = None;
    let mut open = None;
    let mut changes_review = None;
    let mut turn_review: Option<(uuid::Uuid, usize)> = None;
    let mut review_pick = None;
    let mut use_prompt: Option<String> = None;
    let mut result_action: Option<crate::chat::result_card::ResultCardAction> = None;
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
        turn_files,
        live_text,
        thinking_tokens,
        status_text,
        status,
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
    // The card's review button: any provider while none is reviewing.
    let review_running_id = *review_running;
    let review_with: &[(ProviderId, &'static str)] = if review_running_id.is_none() {
        reviewers
    } else {
        &[]
    };
    let scroll_review = scroll_to_message.take();
    transcript.sync(messages);
    let transcript = &*transcript;
    let busy = matches!(
        status,
        SessionStatus::Streaming | SessionStatus::NeedsApproval
    );
    struct TurnInfo {
        start: usize,
        end: usize,
        has_files: bool,
        has_picture: bool,
        full_candidate: bool,
        suppressed_full: Vec<MediaKey>,
        suppressed_picture: Vec<MediaKey>,
    }
    let tree_for = |turn: &[Message]| -> Option<&crate::chat::turn_files::TurnChanges> {
        turn_files
            .iter()
            .filter_map(|(anchor, changes)| {
                if changes.files.is_empty() {
                    return None;
                }
                let pos = turn.iter().position(|m| m.id == *anchor)?;
                Some((pos, changes))
            })
            .max_by_key(|(pos, _)| *pos)
            .map(|(_, changes)| changes)
    };
    let mut turns = Vec::new();
    let mut turn_start = 0;
    for (i, m) in messages.iter().enumerate() {
        if m.role == Role::User {
            turn_start = i;
        }
        if !turn_ends(messages, i, busy) {
            continue;
        }
        let turn = &messages[turn_start..=i];
        let tree = tree_for(turn);
        let (has_files, code_changed) = match tree {
            Some(c) => (
                true,
                c.files
                    .iter()
                    .any(|f| !crate::workspace::changes_review::risk::is_docs_path(&f.path)),
            ),
            None => {
                let edits = changes.get(turn, cwd);
                (
                    !edits.is_empty(),
                    edits
                        .iter()
                        .any(|f| !crate::workspace::changes_review::risk::is_docs_path(&f.path)),
                )
            }
        };
        let data = result_cards.get(turn, cwd, provider);
        let has_picture = data.has_any_picture();
        let view = data.view;
        let saw_failure = data.saw_failure;
        let full_candidate = code_changed && !(has_picture && view && !saw_failure);
        turns.push(TurnInfo {
            start: turn_start,
            end: i,
            has_files,
            has_picture,
            full_candidate,
            suppressed_full: data.suppressed_media(),
            suppressed_picture: data.suppressed_media_picture_only(),
        });
    }
    let latest_full_anchor = turns
        .iter()
        .rev()
        .find(|turn| turn.full_candidate)
        .map(|turn| turn.end);
    let mut plans: HashMap<usize, TurnCardPlan> = HashMap::new();
    let mut message_end: Vec<Option<usize>> = vec![None; messages.len()];
    for turn in &turns {
        message_end[turn.start..=turn.end].fill(Some(turn.end));
        let full = turn.full_candidate && latest_full_anchor == Some(turn.end);
        let picture_only = turn.has_picture && !turn.full_candidate;
        let kind = if full {
            TurnCardKind::Full
        } else if picture_only {
            TurnCardKind::PictureOnly
        } else if turn.has_files {
            TurnCardKind::Framed
        } else {
            TurnCardKind::None
        };
        let suppress_media = match kind {
            TurnCardKind::Full => turn.suppressed_full.clone(),
            TurnCardKind::PictureOnly => turn.suppressed_picture.clone(),
            _ => Vec::new(),
        };
        let hide_checks = matches!(kind, TurnCardKind::Full | TurnCardKind::PictureOnly);
        plans.insert(
            turn.end,
            TurnCardPlan {
                kind,
                suppress_media,
                hide_checks,
            },
        );
    }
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
    let out = nav.area(scroll_id).show_viewport(ui, |ui, viewport| {
        theme::chat_text(ui);
        let content_top = ui.cursor().min;
        egui::Frame::new()
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let width = ui.available_width();
                let mut rows = row_heights.begin(ui, content_top.y, viewport);
                let mut turn_start = 0;
                for (i, m) in messages.iter().enumerate() {
                    if m.role == Role::User {
                        turn_start = i;
                    }
                    let run = transcript.run_of[i].as_ref();
                    // A group is drawn once, with its first call.
                    let draw = run.is_none_or(|(a, _)| *a == i);
                    if draw {
                        // The current message marks its own matches as it draws.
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
                                            let plan = message_end.get(i).and_then(|end| {
                                                (*end).and_then(|end| plans.get(&end))
                                            });
                                            let skip_media: &[MediaKey] = plan
                                                .map_or(&[], |plan| plan.suppress_media.as_slice());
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
                                    let awaiting = pending_permission.as_ref().is_some_and(|p| {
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
                                        RichText::new(&m.content_text).color(theme::text_muted()),
                                    );
                                }
                                Role::ToolResult => {}
                            })
                        });
                        if scroll_review == Some(m.id) {
                            if let Some(rect) = drawn {
                                ui.scroll_to_rect(rect, Some(egui::Align::Center));
                            }
                        }
                        if let (Some(f), Some(rect)) = (&chat_find, drawn) {
                            // Only the current message is tinted, not every one that matches.
                            ui.painter()
                                .rect_filled(rect.expand(3.0), 0.0, theme::find_block());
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
                    let ends = turn_ends(messages, i, busy);
                    if ends {
                        let kind = plans.get(&i).map_or(TurnCardKind::None, |plan| plan.kind);
                        if kind != TurnCardKind::None {
                            // What the working tree shows (Bash edits included) beats what the
                            // edit tools reported; the latter is all a reopened session has.
                            let turn = &messages[turn_start..=i];
                            let turn_tree = tree_for(turn);
                            let file_count = if let Some(c) = turn_tree {
                                c.files.len()
                            } else {
                                changes.get(turn, cwd).len()
                            };
                            let files_open = changes_summary::is_expanded(ui.ctx(), m.id);
                            let checks_open = crate::chat::checks::is_expanded(
                                ui.ctx(),
                                crate::chat::checks::card_state_id(m.id),
                            );
                            let result_data =
                                matches!(kind, TurnCardKind::Full | TurnCardKind::PictureOnly)
                                    .then(|| result_cards.get(turn, cwd, provider));
                            let estimate = match (kind, result_data.as_ref()) {
                                (TurnCardKind::Full, Some(data)) => result_card::row_estimate(
                                    data,
                                    file_count,
                                    files_open,
                                    checks_open,
                                    result_card::CardMode::Full,
                                ),
                                (TurnCardKind::PictureOnly, Some(data)) => {
                                    result_card::row_estimate(
                                        data,
                                        file_count,
                                        files_open,
                                        checks_open,
                                        result_card::CardMode::PictureOnly,
                                    )
                                }
                                _ => 34.0,
                            };
                            let spec = RowSpec {
                                key: scroll_list::key((m.id, "changes")),
                                estimate,
                                force: false,
                            };
                            rows.row(ui, spec, |ui| {
                                row(ui, |ui| {
                                    let tree_files = turn_tree.map(|c| {
                                        c.files
                                            .iter()
                                            .map(changes_summary::FileChange::from)
                                            .collect::<Vec<_>>()
                                    });
                                    let (files, source) = match &tree_files {
                                        Some(list) => {
                                            (list.as_slice(), changes_summary::Source::Tree)
                                        }
                                        None => {
                                            (changes.get(turn, cwd), changes_summary::Source::Edits)
                                        }
                                    };
                                    let (card_file, card_review, card_action) =
                                        match (kind, result_data) {
                                            (TurnCardKind::Full, Some(data))
                                            | (TurnCardKind::PictureOnly, Some(data)) => {
                                                let mode = if kind == TurnCardKind::Full {
                                                    result_card::CardMode::Full
                                                } else {
                                                    result_card::CardMode::PictureOnly
                                                };
                                                let fallback =
                                                    crate::i18n::t().windows.session_agent_fallback;
                                                let review_state = if mode
                                                    == result_card::CardMode::PictureOnly
                                                {
                                                    changes_summary::ReviewState::Idle
                                                } else if let Some(provider) = review_running_id {
                                                    let name = reviewers
                                                        .iter()
                                                        .chain(provider_names.iter())
                                                        .find(|(id, _)| *id == provider)
                                                        .map_or(fallback, |(_, name)| *name);
                                                    changes_summary::ReviewState::Running {
                                                        provider,
                                                        name,
                                                    }
                                                } else if let Some(review_msg) = messages[i + 1..]
                                                    .iter()
                                                    .take_while(|next| is_diff_review(next))
                                                    .last()
                                                {
                                                    let name = review_msg
                                                        .provider_id
                                                        .and_then(|id| {
                                                            provider_names
                                                                .iter()
                                                                .find(|(p, _)| *p == id)
                                                                .map(|(_, name)| *name)
                                                        })
                                                        .unwrap_or(fallback);
                                                    let stale = review_msg.created_at
                                                        < app_started_at
                                                        || workspace_last_edit.is_some_and(
                                                            |edited| review_msg.created_at < edited,
                                                        );
                                                    changes_summary::ReviewState::Done {
                                                        name,
                                                        message: review_msg.id,
                                                        stale,
                                                    }
                                                } else {
                                                    changes_summary::ReviewState::Idle
                                                };
                                                let card = result_card::show(
                                                    ui,
                                                    media,
                                                    result_card::CardView {
                                                        id: m.id,
                                                        data,
                                                        cwd,
                                                        workspace_last_edit,
                                                        app_started_at,
                                                        files,
                                                        source,
                                                        reviewers,
                                                        review: review_state,
                                                        owner: shader_owner,
                                                        mode,
                                                        checks_enabled,
                                                        show_checks_switch: true,
                                                    },
                                                );
                                                (card.file, card.review, card.action)
                                            }
                                            _ => {
                                                let card = changes_summary::show_with_review(
                                                    ui,
                                                    m.id,
                                                    cwd,
                                                    files,
                                                    source,
                                                    review_with,
                                                );
                                                (card.file, card.review, None)
                                            }
                                        };
                                    review_pick = review_pick.take().or(card_review);
                                    match (card_file, source) {
                                        (Some(n), changes_summary::Source::Tree) => {
                                            turn_review = Some((m.id, n))
                                        }
                                        (Some(n), changes_summary::Source::Edits) => {
                                            if let Some(f) = files.get(n) {
                                                changes_review = Some(f.calls.clone());
                                            }
                                        }
                                        _ => {}
                                    }
                                    if let Some(action) = card_action {
                                        result_action = Some(action);
                                    }
                                })
                            });
                            ui.add_space(6.0);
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
                        ui.add(egui::Spinner::new().size(spinner).color(theme::warn()));
                        ui.label(text);
                    });
                }
                rows.end(
                    ui,
                    jump || nav.top || nav.bottom || *scroll_to_end || scroll_review.is_some(),
                );
            });
        // After a send: land on the end, which also re-arms `stick_to_bottom`.
        nav.jump_top(ui, content_top);
        if std::mem::take(scroll_to_end) || nav.bottom {
            ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
        }
    });
    vm.row_heights.after(&out);
    selection_menu::transcript(ui, out.inner_rect);
    scroll_nav::show(ui, &out, nav_id);
    if review_pick.is_some() {
        vm.review_pick = review_pick;
    }
    if let Some(prompt) = use_prompt {
        vm.input = prompt;
        vm.focus_input = true;
    }
    if let Some(id) = review {
        vm.open_diff(&id);
    }
    if let Some(action) = result_action {
        match action {
            result_card::ResultCardAction::ScrollReview(id) => {
                vm.scroll_to_message = Some(id);
            }
            result_card::ResultCardAction::RunChecks => {
                vm.run_checks = true;
            }
            result_card::ResultCardAction::SetChecksEnabled(on) => {
                vm.session.checks_enabled = on;
                vm.checks_changed = Some(on);
            }
        }
    }
    if rewind_click.is_some() {
        vm.rewind.clicked = rewind_click;
    }
    if let Some((anchor, n)) = turn_review {
        vm.open_turn_file(anchor, n);
    }
    if let Some(calls) = changes_review {
        vm.open_changes(&calls);
    }
    open
}

/// Whether the message at `i` ends a finished turn in the transcript.
fn turn_ends(messages: &[Message], i: usize, busy: bool) -> bool {
    !is_diff_review(&messages[i])
        && messages[i + 1..]
            .iter()
            .find(|n| !is_diff_review(n))
            .map_or(!busy, |n| n.role == Role::User)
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
