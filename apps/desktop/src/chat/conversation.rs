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
use crate::chat::media::MediaCache;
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

/// Draws the transcript; returns a file link the user clicked.
pub fn show(
    ui: &mut egui::Ui,
    vm: &mut SessionVm,
    md_cache: &mut CommonMarkCache,
    media: &MediaCache,
    team_handles: &[String],
) -> Option<ChatLink> {
    let t = &crate::i18n::t().chat;
    let mark_target = match vm.session.multi_session_id {
        Some(mid) => crate::workspace::WindowKind::MultiSession(mid),
        None => crate::workspace::WindowKind::Session(vm.session.id),
    };
    let find_mark = crate::workspace::find::mark(ui.ctx(), mark_target);
    let session_id = vm.session.id;
    let provider = vm.session.provider_id;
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
        turn_files,
        live_text,
        thinking_tokens,
        status_text,
        status,
        background,
        pending_permission,
        error,
        scroll_to_end,
        transcript,
        row_heights,
        reviewers,
        provider_names,
        review_running,
        rewind,
        ..
    } = &mut *vm;
    // The card's review button: any provider while none is reviewing.
    let review_with: &[(ProviderId, &'static str)] = match review_running {
        None => reviewers,
        Some(_) => &[],
    };
    transcript.sync(messages);
    let transcript = &*transcript;
    let busy = matches!(
        status,
        SessionStatus::Streaming | SessionStatus::NeedsApproval
    );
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
                            force: current == Some(i),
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
                                            let mut view = RichView {
                                                md_cache,
                                                links: path_links,
                                                blocks: rich_blocks,
                                                media,
                                                cwd,
                                                find: chat_find.as_mut(),
                                                shader_owner,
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
                    let ends = !is_diff_review(m)
                        && messages[i + 1..]
                            .iter()
                            .find(|n| !is_diff_review(n))
                            .map_or(!busy, |n| n.role == Role::User);
                    if ends {
                        // What the working tree shows (Bash edits included) beats what the
                        // edit tools reported; the latter is all a reopened session has.
                        let tree = turn_files.get(&m.id).filter(|c| !c.files.is_empty());
                        let spec = RowSpec {
                            key: scroll_list::key((m.id, "changes")),
                            estimate: 34.0,
                            force: false,
                        };
                        if let Some(c) = tree {
                            rows.row(ui, spec, |ui| {
                                row(ui, |ui| {
                                    let list: Vec<changes_summary::FileChange> = c
                                        .files
                                        .iter()
                                        .map(changes_summary::FileChange::from)
                                        .collect();
                                    let source = changes_summary::Source::Tree;
                                    let card = changes_summary::show_with_review(
                                        ui,
                                        m.id,
                                        cwd,
                                        &list,
                                        source,
                                        review_with,
                                    );
                                    review_pick = review_pick.take().or(card.review);
                                    if let Some(n) = card.file {
                                        turn_review = Some((m.id, n));
                                    }
                                })
                            });
                            ui.add_space(6.0);
                        } else {
                            let files = changes.get(&messages[turn_start..=i], cwd);
                            if !files.is_empty() {
                                rows.row(ui, spec, |ui| {
                                    row(ui, |ui| {
                                        let card = changes_summary::show_with_review(
                                            ui,
                                            m.id,
                                            cwd,
                                            files,
                                            changes_summary::Source::Edits,
                                            review_with,
                                        );
                                        review_pick = review_pick.take().or(card.review);
                                        if let Some(n) = card.file {
                                            changes_review = Some(files[n].calls.clone());
                                        }
                                    })
                                });
                                ui.add_space(6.0);
                            }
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
                rows.end(ui, jump || nav.top || nav.bottom || *scroll_to_end);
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
