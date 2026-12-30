//! One session window's content: header, conversation, permission banner and composer.

use egui::RichText;
use egui_commonmark::CommonMarkCache;
use xade_core::{ProviderId, SessionOrigin, SessionStatus};
use xade_runtime::ManagerCmd;

use crate::agents::running;
use crate::app::SessionVm;
use crate::chat::media::MediaCache;
use crate::chat::question::Outcome;
use crate::chat::{composer, conversation};
use crate::settings::{background, theme};
use crate::ui::controls;
use crate::ui::icons;
use crate::windows::{header, home};
use crate::workspace::diff::model::is_code_change;
use crate::workspace::Env;

pub const HEADER_HEIGHT: f32 = 36.0;

#[derive(Default)]
pub struct ViewOut {
    /// Close the session and reopen it with what other processes wrote.
    pub reload: bool,
    /// A file path clicked in the transcript, to open in Xade Code's editor.
    pub open_file: Option<crate::chat::rich::path_links::ChatLink>,
    /// Reveal this file in the sidebar file tree.
    pub reveal_in_sidebar: Option<std::path::PathBuf>,
    /// Show this directory in the system file manager.
    pub reveal_in_explorer: Option<std::path::PathBuf>,
    /// The attach button was clicked: pick files to mention.
    pub attach: bool,
    /// The `#` popup needs the folder's file list built.
    pub index_files: bool,
    /// A clipboard image to save and mention.
    pub pasted_image: Option<std::sync::Arc<egui::ColorImage>>,
    /// Fork the session to this provider.
    pub fork: Option<ProviderId>,
    /// Open the dialog to continue this single session as a multi-session with more models.
    pub promote_multi: bool,
    /// Ask which model and effort this provider reviews the uncommitted changes with.
    pub review: Option<ProviderId>,
    /// The title the user committed in the header.
    pub rename: Option<String>,
    /// The header asked to edit this saved team.
    pub edit_team: Option<xade_core::TeamId>,
    /// A button of the guide window.
    pub guide: Option<crate::windows::guide::GuideAction>,
    /// The Database window's Refresh button.
    pub refresh_database: bool,
    /// The Database window's Export backup button.
    pub export_backup: bool,
    /// A click in the Git window.
    pub git: Option<crate::windows::git::GitAction>,
    /// What the Changes Review window asked for.
    pub changes_review: Option<crate::windows::changes_review_window::PrAction>,
    /// `/config [request]` from a chat composer: request (None when bare) and fallback choice.
    pub config_command: Option<crate::settings::ai::ConfigCommand>,
}

pub fn show(
    ui: &mut egui::Ui,
    vm: &mut SessionVm,
    md_cache: &mut CommonMarkCache,
    env: &Env,
) -> ViewOut {
    let mut out = ViewOut::default();
    sync_reviewers(vm, env);
    header(ui, vm, env, &mut out);
    out.reload = fork_strips(ui, vm);
    let chat = ui.available_rect_before_wrap();
    let fresh = vm.messages.is_empty() && vm.live_text.is_empty();
    egui::Panel::bottom("composer")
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
            crate::ui::controls::with_message_box_halo(ui, chat, vm.session.id.0, fresh, |ui| {
                let c = crate::chat::column::show(ui, |ui| {
                    banner(ui, vm, env);
                    composer::show(ui, vm, env)
                });
                out.attach = c.attach;
                out.index_files = c.index;
                out.pasted_image = c.pasted_image;
                out.config_command = c.config_command;
                c.input_box
            });
        });
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE)
        .show(ui, |ui| {
            if vm.messages.is_empty() && vm.live_text.is_empty() {
                let t = &crate::i18n::t().windows;
                let name = env
                    .providers
                    .iter()
                    .find(|p| p.id() == vm.session.provider_id)
                    .map_or(t.session_agent_fallback, |p| p.display_name());
                let clis = [crate::chat::welcome::Item {
                    cli: vm.session.provider_id,
                    role: None,
                }];
                crate::chat::welcome::show(
                    ui,
                    &clis,
                    crate::chat::welcome::Row {
                        large: false,
                        lead: false,
                    },
                    &(t.welcome_single)(name),
                );
            } else {
                out.open_file = conversation::show(
                    ui,
                    vm,
                    md_cache,
                    env.media,
                    &[],
                    env.workspace_last_edit,
                    env.app_started_at,
                    env.checks_loading,
                )
            }
        });
    if let Some(reviewer) = vm.review_pick.take() {
        out.review = Some(reviewer);
    }
    flush_checks_actions(vm, env);
    flush_fix_failed_draft(vm);
    subagent_window(
        ui.ctx(),
        vm,
        md_cache,
        env.media,
        env.workspace_last_edit,
        env.app_started_at,
        env.checks_loading,
    );
    flush_checks_actions(vm, env);
    flush_fix_failed_draft(vm);
    out
}

/// Sends the checks actions the result card asked for while drawing.
pub(crate) fn flush_checks_actions(vm: &mut SessionVm, env: &Env) {
    if let Some(on) = vm.checks_changed.take() {
        let _ = env.cmd_tx.send(ManagerCmd::SetChecksEnabled {
            session_id: vm.session.id,
            on,
        });
    }
    if std::mem::take(&mut vm.request_land) && !vm.worktree_landing {
        vm.worktree_landing = true;
        vm.worktree_error = None;
        let _ = env.cmd_tx.send(ManagerCmd::LandWorktree {
            session_id: vm.session.id,
        });
    }
    if std::mem::take(&mut vm.request_remove_worktree) && !vm.worktree_removing {
        vm.worktree_removing = true;
        vm.worktree_error = None;
        let _ = env.cmd_tx.send(ManagerCmd::RemoveWorktree {
            session_id: vm.session.id,
        });
    }
    if std::mem::take(&mut vm.run_checks) {
        let _ = env.cmd_tx.send(ManagerCmd::RunChecks {
            session_id: vm.session.id,
        });
    }
    if let Some(request) = vm.run_local_check.take() {
        let busy = matches!(
            vm.status,
            SessionStatus::Streaming | SessionStatus::NeedsApproval
        );
        if !busy && vm.running_checks.is_empty() && vm.local_check.is_none() {
            vm.local_check_error = None;
            vm.attach_note = None;
            let running = crate::app::local_check::start(
                env.bridge.clone(),
                vm.session.id,
                vm.cwd.clone(),
                env.take_prints_for(vm),
                request,
            );
            vm.local_check = Some(running);
        } else {
            vm.run_all = None;
        }
    }
    if let Some((text, names)) = vm.ask_agent.take() {
        if vm.status != SessionStatus::Idle
            || !vm.running_checks.is_empty()
            || vm.local_check.is_some()
        {
            return;
        }
        if let Some(multi_id) = vm.session.multi_session_id {
            let Some(handle) = vm.session.agent_handle.clone() else {
                return;
            };
            let _ = env.cmd_tx.send(ManagerCmd::SendMulti {
                multi_id,
                text: format!("@{handle}: {text}"),
                steer: false,
                context: env.ide_context.map(str::to_string),
            });
            vm.running_checks = names;
        } else {
            if vm.rewind.sending || vm.rewind.busy {
                return;
            }
            composer::send_now(vm, env, text, None);
            vm.running_checks = names;
            vm.scroll_to_end = true;
        }
    }
}

/// Appends a drafted prompt to a composer on its own paragraph and focuses it; an already
/// present prompt only takes focus.
pub(crate) fn draft_fix_failed(input: &mut String, focus_input: &mut bool, prompt: &str) {
    if !input.contains(prompt) {
        crate::ui::selection_menu::start_paragraph(input);
        input.push_str(prompt);
    }
    *focus_input = true;
}

/// Applies the card's pending Fix failed draft to its own single-session composer; dropped
/// while a rewind is changing the transcript.
pub(crate) fn flush_fix_failed_draft(vm: &mut SessionVm) {
    let Some(prompt) = vm.fix_failed.take() else {
        return;
    };
    if vm.rewind.sending || vm.rewind.busy {
        return;
    }
    draft_fix_failed(&mut vm.input, &mut vm.focus_input, &prompt);
}

/// Takes a team member card's pending Fix failed draft; dropped while a rewind is changing the
/// member's transcript.
pub(crate) fn take_fix_failed_draft(vm: &mut SessionVm) -> Option<String> {
    let prompt = vm.fix_failed.take()?;
    if vm.rewind.sending || vm.rewind.busy {
        return None;
    }
    Some(prompt)
}

/// Width kept free after the model name for the multi button and its gap.
const MULTI_BUTTON_ROOM: f32 = 36.0;

fn header(ui: &mut egui::Ui, vm: &mut SessionVm, env: &Env, out: &mut ViewOut) {
    let t = &crate::i18n::t().windows;
    let found = env
        .providers
        .iter()
        .find(|p| p.id() == vm.session.provider_id);
    let provider = found.map_or(t.session_agent_fallback, |p| p.display_name());
    let model = found
        .and_then(|p| p.models().into_iter().find(|m| m.id == vm.session.model_id))
        .map_or_else(|| vm.session.model_id.clone(), |m| m.label);
    let title = match vm.session.title.is_empty() {
        true => t.session_untitled.to_string(),
        false => vm.session.title.clone(),
    };
    let cwd = vm
        .cwd
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let origin = vm.session.origin;
    let badge = |ui: &mut egui::Ui| controls::header_badge(ui, home::origin_label(origin));
    let fork = std::cell::Cell::new(None);
    let promote_multi = std::cell::Cell::new(false);
    let review = std::cell::Cell::new(None);
    let mut renamed = None;
    // Computed before the closures: both menus and the buttons read them, and the title takes
    // the session mutably.
    let fork_why = fork_blocker(vm, env.fork_targets);
    let multi_why = multi_blocker(vm, env.fork_targets);
    let review_why = review_blocker(vm, env.fork_targets);
    header::header_with_menu(
        ui,
        &badge,
        |ui| {
            // Actions sit at the right edge (visual order: review, fork); added first so
            // the identity block on the left takes the width left.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(target) = fork_button(ui, vm, env) {
                    fork.set(Some(target));
                }
                review_indicator(ui, vm, env);
                if let Some(target) = review_button(ui, vm, env) {
                    review.set(Some(target));
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    status_dot(ui, &vm.shown_status());
                    if !cwd.is_empty() {
                        ui.label(RichText::new(cwd).small().color(theme::text_muted()))
                            .on_hover_text(vm.cwd.display().to_string());
                    }
                    if let Some(tex) = conversation::cli_symbol(ui.ctx(), vm.session.provider_id) {
                        ui.add(egui::Image::new(&tex).fit_to_exact_size(egui::vec2(17.0, 17.0)));
                    }
                    // Leaves room for the button after it: a long model name truncates instead
                    // of pushing the button out of the header.
                    let room = (ui.available_width() - MULTI_BUTTON_ROOM).max(0.0);
                    ui.scope(|ui| {
                        ui.set_max_width(room);
                        ui.add(
                            egui::Label::new(RichText::new(model).strong())
                                .truncate()
                                .sense(egui::Sense::hover()),
                        )
                        .on_hover_text(provider);
                    });
                    // Adding models belongs beside the model it extends.
                    if multi_button(ui, vm, env) {
                        promote_multi.set(true);
                    }
                    renamed = title_label(ui, vm, &title);
                });
            });
        },
        |ui| {
            if let Some(target) = review_menu_item(ui, env, review_why) {
                review.set(Some(target));
            }
            if let Some(target) = fork_menu_item(ui, env, fork_why) {
                fork.set(Some(target));
            }
            if multi_menu_item(ui, multi_why) {
                promote_multi.set(true);
            }
            ui.separator();
        },
    );
    if let Some(reviewer) = review.get() {
        out.review = Some(reviewer);
    }
    out.fork = fork.get();
    out.promote_multi = promote_multi.get();
    out.rename = renamed;
}

/// The header title. In Xade-origin sessions a click turns it into a text field: Enter or
/// leaving the field commits (returned), Esc cancels. Imported sessions are read-only, since
/// the next import would overwrite the name.
fn title_label(ui: &mut egui::Ui, vm: &mut SessionVm, title: &str) -> Option<String> {
    let id = egui::Id::unique(("rename_title", vm.session.id));
    if let Some(buf) = vm.renaming.as_mut() {
        ui.label(RichText::new("•").strong());
        let edit = ui.add(
            egui::TextEdit::singleline(buf)
                .id(id)
                .desired_width(f32::INFINITY),
        );
        if edit.lost_focus() {
            let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
            let text = vm.renaming.take().unwrap_or_default();
            return (!cancelled).then_some(text);
        }
        return None;
    }
    let label = egui::Label::new(RichText::new(format!("• {title}")).strong()).truncate();
    if vm.session.origin != SessionOrigin::Xade {
        ui.add(label);
        return None;
    }
    let resp = ui
        .add(label.sense(egui::Sense::click()))
        .on_hover_cursor(egui::CursorIcon::Text)
        .on_hover_text(crate::i18n::t().windows.session_rename_tip);
    if resp.clicked() {
        let len = vm.session.title.chars().count();
        vm.renaming = Some(vm.session.title.clone());
        let mut state = egui::text_edit::TextEditState::default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(len),
            )));
        state.store(ui.ctx(), id);
        ui.memory_mut(|m| m.request_focus(id));
    }
    None
}

/// Why the session cannot be forked now, or `None` when it can.
pub(crate) fn fork_blocker(vm: &SessionVm, targets: &[ProviderId]) -> Option<&'static str> {
    let t = &crate::i18n::t().windows;
    if vm.fork_preparing {
        Some(t.session_fork_preparing)
    } else if vm.messages.is_empty() {
        Some(t.session_fork_empty)
    } else if vm.status != SessionStatus::Idle {
        Some(t.session_fork_busy)
    } else if targets.is_empty() {
        Some(t.session_fork_no_provider)
    } else {
        None
    }
}

/// Fork menu: one entry per available provider, enabled while the session is idle (or closed
/// and dormant) and has history; a fork mid-turn would copy a half-finished turn.
fn fork_button(ui: &mut egui::Ui, vm: &SessionVm, env: &Env) -> Option<ProviderId> {
    let t = &crate::i18n::t().windows;
    let why_not = fork_blocker(vm, env.fork_targets);
    let mut chosen = None;
    if vm.fork_preparing {
        ui.label(
            RichText::new(t.session_fork_preparing)
                .small()
                .color(theme::text_muted()),
        );
    }
    let resp = ui
        .add_enabled_ui(why_not.is_none(), |ui| {
            let button = controls::icon_button(ui, icons::FORK);
            let resp = egui::containers::menu::MenuButton::from_button(button)
                .ui(ui, |ui| {
                    if let Some(target) = fork_targets_menu(ui, env.providers, env.fork_targets) {
                        chosen = Some(target);
                    }
                })
                .0;
            controls::paint_button_glyph(ui, &resp, icons::FORK);
            resp
        })
        .inner;
    match why_not {
        Some(tip) => resp.on_disabled_hover_text(tip),
        None => resp.on_hover_text(t.session_fork_tip),
    };
    chosen
}

/// One button per provider a session can be forked to; returns the one clicked.
pub(crate) fn fork_targets_menu(
    ui: &mut egui::Ui,
    providers: &[std::sync::Arc<dyn xade_core::AgentProvider>],
    targets: &[ProviderId],
) -> Option<ProviderId> {
    let t = &crate::i18n::t().windows;
    let mut chosen = None;
    for target in targets {
        let name = providers
            .iter()
            .find(|p| p.id() == *target)
            .map_or(t.session_agent_fallback, |p| p.display_name());
        if ui.button((t.session_fork_to)(name)).clicked() {
            chosen = Some(*target);
            ui.close();
        }
    }
    chosen
}

/// The header menu's Fork submenu, disabled with `why_not` as its tip when the session cannot
/// be forked now.
fn fork_menu_item(
    ui: &mut egui::Ui,
    env: &Env,
    why_not: Option<&'static str>,
) -> Option<ProviderId> {
    let t = &crate::i18n::t().windows;
    let mut chosen = None;
    let resp = ui
        .add_enabled_ui(why_not.is_none(), |ui| {
            ui.menu_button(icons::with(icons::FORK, t.menu_fork_session), |ui| {
                chosen = fork_targets_menu(ui, env.providers, env.fork_targets);
            })
            .response
        })
        .inner;
    if let Some(tip) = why_not {
        resp.on_disabled_hover_text(tip);
    }
    chosen
}

/// Keeps `vm.reviewers` equal to the providers a review can be asked of, and `vm.provider_names`
/// to the names of all providers, with the same cheap check each frame.
fn sync_reviewers(vm: &mut SessionVm, env: &Env) {
    let all_same = vm.provider_names.len() == env.providers.len()
        && vm
            .provider_names
            .iter()
            .zip(env.providers)
            .all(|((id, _), p)| *id == p.id());
    if !all_same {
        vm.provider_names = env
            .providers
            .iter()
            .map(|p| (p.id(), p.display_name()))
            .collect();
    }
    let same = vm.reviewers.len() == env.fork_targets.len()
        && vm
            .reviewers
            .iter()
            .zip(env.fork_targets)
            .all(|((id, _), target)| id == target);
    if same {
        return;
    }
    let fallback = crate::i18n::t().windows.session_agent_fallback;
    vm.reviewers = env
        .fork_targets
        .iter()
        .map(|id| {
            let name = env.providers.iter().find(|p| p.id() == *id);
            (*id, name.map_or(fallback, |p| p.display_name()))
        })
        .collect();
}

/// Why a review cannot be asked for now, or `None` when it can. It works at any point, but only
/// once the session has changed a file: the review reads the files the session changed.
pub(crate) fn review_blocker(vm: &SessionVm, targets: &[ProviderId]) -> Option<&'static str> {
    if vm.review_running.is_some() {
        Some(crate::i18n::t().windows.session_review_tip)
    } else if targets.is_empty() {
        Some(crate::i18n::t().windows.session_review_no_provider)
    } else if !vm.has_session_changes() {
        Some(crate::i18n::t().windows.session_review_no_changes)
    } else {
        None
    }
}

/// One entry per provider a review can be asked of: `(id, name)`; returns the one clicked.
pub(crate) fn review_targets_menu(
    ui: &mut egui::Ui,
    targets: impl IntoIterator<Item = (ProviderId, &'static str)>,
) -> Option<ProviderId> {
    let t = &crate::i18n::t().windows;
    let mut chosen = None;
    for (id, name) in targets {
        let icon = conversation::cli_symbol(ui.ctx(), id)
            .map(|tex| egui::Image::new(&tex).fit_to_exact_size(egui::vec2(17.0, 17.0)));
        let button =
            egui::Button::opt_image_and_text(icon, Some((t.session_review_to)(name).into()));
        if ui.add(button).clicked() {
            chosen = Some(id);
            ui.close();
        }
    }
    chosen
}

/// A labeled Review diff button that opens the providers to ask, for dialogs' headers; returns
/// the one clicked.
pub(crate) fn review_menu_button(
    ui: &mut egui::Ui,
    targets: &[(ProviderId, &'static str)],
) -> Option<ProviderId> {
    let t = &crate::i18n::t().windows;
    let mut chosen = None;
    let button = egui::Button::new(icons::with(icons::CHANGES_REVIEW, t.menu_review_changes));
    let resp = egui::containers::menu::MenuButton::from_button(button)
        .ui(ui, |ui| {
            chosen = review_targets_menu(ui, targets.iter().copied());
        })
        .0;
    resp.on_hover_text(t.session_review_tip);
    chosen
}

/// The header's Review menu: any available provider reads the uncommitted changes. Gone while a
/// review runs, which `review_indicator` shows instead.
fn review_button(ui: &mut egui::Ui, vm: &SessionVm, env: &Env) -> Option<ProviderId> {
    if vm.review_running.is_some() {
        return None;
    }
    let t = &crate::i18n::t().windows;
    let why_not = review_blocker(vm, env.fork_targets);
    let mut chosen = None;
    let resp = ui
        .add_enabled_ui(why_not.is_none(), |ui| {
            let button = controls::icon_button(ui, icons::CHANGES_REVIEW);
            let resp = egui::containers::menu::MenuButton::from_button(button)
                .ui(ui, |ui| {
                    let names = env.fork_targets.iter().map(|id| {
                        let found = env.providers.iter().find(|p| p.id() == *id);
                        (
                            *id,
                            found.map_or(t.session_agent_fallback, |p| p.display_name()),
                        )
                    });
                    chosen = review_targets_menu(ui, names);
                })
                .0;
            controls::paint_button_glyph(ui, &resp, icons::CHANGES_REVIEW);
            resp
        })
        .inner;
    let enabled = why_not.is_none();
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, enabled, t.menu_review_changes)
    });
    match why_not {
        Some(tip) => resp.on_disabled_hover_text(tip),
        None => resp.on_hover_text(t.session_review_tip),
    };
    chosen
}

/// While a review runs: who is reviewing (the Stop button sits inline in the composer).
fn review_indicator(ui: &mut egui::Ui, vm: &SessionVm, env: &Env) {
    let Some(reviewer) = vm.review_running else {
        return;
    };
    let t = &crate::i18n::t().windows;
    let name = env
        .providers
        .iter()
        .find(|p| p.id() == reviewer)
        .map_or(t.session_agent_fallback, |p| p.display_name());
    ui.label(
        RichText::new((t.session_review_running)(name))
            .small()
            .color(theme::text_muted()),
    );
}

/// The header menu's Review changes submenu, disabled with `why_not` as its tip.
fn review_menu_item(
    ui: &mut egui::Ui,
    env: &Env,
    why_not: Option<&'static str>,
) -> Option<ProviderId> {
    let t = &crate::i18n::t().windows;
    let mut chosen = None;
    let resp = ui
        .add_enabled_ui(why_not.is_none(), |ui| {
            ui.menu_button(
                icons::with(icons::CHANGES_REVIEW, t.menu_review_changes),
                |ui| {
                    let names = env.fork_targets.iter().map(|id| {
                        let found = env.providers.iter().find(|p| p.id() == *id);
                        (
                            *id,
                            found.map_or(t.session_agent_fallback, |p| p.display_name()),
                        )
                    });
                    chosen = review_targets_menu(ui, names);
                },
            )
            .response
        })
        .inner;
    if let Some(tip) = why_not {
        resp.on_disabled_hover_text(tip);
    }
    chosen
}

/// The header menu's Continue as Multi-Session item; returns whether it was clicked.
fn multi_menu_item(ui: &mut egui::Ui, why_not: Option<&'static str>) -> bool {
    let t = &crate::i18n::t().windows;
    let resp = ui.add_enabled(
        why_not.is_none(),
        egui::Button::new(icons::with(icons::MULTI, t.menu_promote_multi)),
    );
    let clicked = resp.clicked();
    if clicked {
        ui.close();
    }
    if let Some(tip) = why_not {
        resp.on_disabled_hover_text(tip);
    }
    clicked
}

/// Why this single session cannot be promoted to a multi-session now, or `None` when it can.
pub(crate) fn multi_blocker(vm: &SessionVm, targets: &[ProviderId]) -> Option<&'static str> {
    let t = &crate::i18n::t().windows;
    if vm.fork_preparing {
        Some(t.session_fork_preparing)
    } else if vm.status != SessionStatus::Idle {
        Some(t.session_multi_busy)
    } else if targets.is_empty() {
        Some(t.session_multi_no_provider)
    } else {
        None
    }
}

/// Button in a single session's header to add models and continue as a multi-session.
fn multi_button(ui: &mut egui::Ui, vm: &SessionVm, env: &Env) -> bool {
    let why_not = multi_blocker(vm, env.fork_targets);
    let button = controls::icon_button(ui, icons::MULTI);
    let resp = ui.add_enabled(why_not.is_none(), button);
    controls::paint_button_glyph(ui, &resp, icons::MULTI);
    let clicked = resp.clicked();
    match why_not {
        Some(tip) => resp.on_disabled_hover_text(tip),
        None => resp.on_hover_text(crate::i18n::t().windows.session_multi_tip),
    };
    clicked
}

/// The fork warnings under the header: the session is open in another process too, or that
/// process appended to the transcript. Returns whether Reload was clicked.
fn fork_strips(ui: &mut egui::Ui, vm: &SessionVm) -> bool {
    let tr = &crate::i18n::t().windows;
    if let Some(location) = &vm.sync.elsewhere {
        egui::Frame::new()
            .fill(theme::warn())
            .inner_margin(egui::Margin::symmetric(10, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "{} {}",
                            icons::WARNING,
                            (tr.session_open_elsewhere)(location)
                        ))
                        .color(theme::bg_app()),
                    )
                    .truncate(),
                );
            });
    }
    let t = &vm.sync.transcript;
    let idle = vm.status == SessionStatus::Idle;
    let mut reload = false;
    if running::updated_elsewhere(t.mtime, t.own_write, idle) {
        egui::Frame::new()
            .fill(theme::glass(theme::bg_raised()))
            .stroke(egui::Stroke::new(1.0, theme::warn()))
            .inner_margin(egui::Margin::symmetric(10, 2))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr.session_updated_elsewhere)
                            .small()
                            .color(theme::warn()),
                    );
                    reload = ui
                        .add(crate::ui::controls::pill_button(tr.session_reload))
                        .clicked();
                });
            });
    }
    reload
}

pub(crate) fn status_dot(ui: &mut egui::Ui, status: &SessionStatus) {
    let t = &crate::i18n::t().windows;
    let (color, tip) = match status {
        SessionStatus::Idle => (theme::indicator_idle(), t.session_status_idle.to_string()),
        SessionStatus::Streaming => (
            theme::indicator_active(),
            t.session_status_streaming.to_string(),
        ),
        SessionStatus::NeedsApproval => (
            theme::indicator_warn(),
            t.session_status_needs_approval.to_string(),
        ),
        SessionStatus::Error(e) => (
            theme::indicator_danger(),
            (t.session_status_error)(&conversation::error_summary(e)),
        ),
        SessionStatus::Starting => (
            theme::indicator_idle(),
            t.session_status_starting.to_string(),
        ),
        SessionStatus::Closed => (theme::indicator_idle(), t.session_status_closed.to_string()),
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        let mut radius = 4.0;
        if *status == SessionStatus::Streaming {
            let t = ui.input(|i| i.time) as f32;
            radius = 3.5 + 1.0 * (t * 4.0).sin().abs();
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(66));
        }
        ui.painter().circle_filled(rect.center(), radius, color);
    }
    resp.on_hover_text(tip);
}

/// Approve / Deny for tools that are not reviewed in the diff modal; a question from the model
/// has its options instead.
pub(crate) fn banner(ui: &mut egui::Ui, vm: &mut SessionVm, env: &Env) {
    if let Some(answer) = question_banner(ui, vm) {
        let _ = env.cmd_tx.send(answer);
        vm.pending_permission = None;
        return;
    }
    let Some(p) = vm
        .pending_permission
        .as_ref()
        .filter(|p| p.question.is_none())
    else {
        return;
    };
    let t = &crate::i18n::t().windows;
    let id = vm.session.id;
    let (request_id, tool_use_id) = (p.request_id.clone(), p.tool_use_id.clone());
    let mut respond = None;
    let mut review = false;
    egui::Frame::new()
        .fill(theme::glass(theme::bg_raised()))
        .stroke(egui::Stroke::new(1.0, theme::warn()))
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let display = crate::chat::rich::tool_card::display_name(&p.tool_name);
            let summary = crate::chat::rich::tool_card::summary(&p.tool_name, &p.input_json);
            ui.label(RichText::new((t.session_allow_tool)(display)).color(theme::warn()));
            ui.add(egui::Label::new(RichText::new(summary).color(theme::text_muted())).truncate());
            ui.horizontal_wrapped(|ui| {
                if p.reviewable && is_code_change(&p.tool_name) {
                    review = ui
                        .button(icons::with(icons::REVIEW, t.session_review_changes))
                        .clicked();
                } else {
                    if ui
                        .button(icons::with(icons::APPROVE, t.session_approve))
                        .clicked()
                    {
                        respond = Some((true, false));
                    }
                    if ui
                        .button(icons::with(icons::APPROVE, t.session_approve_auto))
                        .clicked()
                    {
                        respond = Some((true, true));
                    }
                    if ui
                        .button(icons::with(icons::DENY, t.session_deny))
                        .clicked()
                    {
                        respond = Some((false, false));
                    }
                }
            });
        });
    if review {
        vm.open_diff(&tool_use_id);
    }
    if let Some((allow, enable_auto)) = respond {
        let _ = env.cmd_tx.send(ManagerCmd::RespondPermission {
            session_id: id,
            request_id,
            allow,
            enable_auto,
            updated_input: None,
        });
        if enable_auto {
            vm.session.auto_mode = true;
        }
        vm.pending_permission = None;
    }
}

/// The model's pending question, if there is one; the answer to send once the user has decided.
/// Skipping allows the tool with the input as it came, which it reads as no answer.
fn question_banner(ui: &mut egui::Ui, vm: &mut SessionVm) -> Option<ManagerCmd> {
    let session_id = vm.session.id;
    let p = vm.pending_permission.as_mut()?;
    let outcome = crate::chat::question::show(ui, p.question.as_mut()?)?;
    let updated_input = match outcome {
        Outcome::Answer(answers) => xade_core::question::answered(&p.input_json, &answers),
        Outcome::Skip => None,
    };
    Some(ManagerCmd::RespondPermission {
        session_id,
        request_id: p.request_id.clone(),
        allow: true,
        enable_auto: false,
        updated_input,
    })
}

/// The subagent chat in its own floating window: read-only, so no composer, with a note saying
/// whose chat it is. Shown while the composer's subagent badge is on.
fn subagent_window(
    ctx: &egui::Context,
    vm: &mut SessionVm,
    md_cache: &mut CommonMarkCache,
    media: &MediaCache,
    workspace_last_edit: Option<xade_proof::LastEdit>,
    app_started_at: time::OffsetDateTime,
    checks_loading: bool,
) {
    if !vm.view_subagents {
        return;
    }
    let t = &crate::i18n::t().windows;
    let mut open = true;
    egui::Window::new(t.session_subagent_title)
        .id(egui::Id::unique(("subagent_window", vm.session.id)))
        .open(&mut open)
        .default_size([480.0, 520.0])
        .resizable(true)
        .show(ctx, |ui| {
            ui.label(
                RichText::new(t.session_subagent_note)
                    .small()
                    .color(theme::text_muted()),
            );
            ui.separator();
            std::mem::swap(&mut vm.messages, &mut vm.subagent_msgs);
            conversation::show(
                ui,
                vm,
                md_cache,
                media,
                &[],
                workspace_last_edit,
                app_started_at,
                checks_loading,
            );
            std::mem::swap(&mut vm.messages, &mut vm.subagent_msgs);
        });
    vm.view_subagents = open && vm.view_subagents;
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::chat::composer::test_support;
    use crate::chat::media::MediaCache;
    use crate::settings::config::SendMode;
    use crate::workspace::Env;
    use time::OffsetDateTime;
    use xade_core::{MultiSessionId, Role, SessionStatus};
    use xade_runtime::ManagerCmd;

    fn env<'a>(
        tx: &'a tokio::sync::mpsc::UnboundedSender<ManagerCmd>,
        media: &'a MediaCache,
    ) -> Env<'a> {
        let bridge: &'static crate::app::Bridge =
            Box::leak(Box::new(crate::app::Bridge::for_test()));
        Env {
            presnap: None,
            member_checks: None,
            workspace_last_edit: None,
            app_started_at: OffsetDateTime::UNIX_EPOCH,
            checks_loading: false,
            bridge,
            take_local_prints: false,
            cmd_tx: tx,
            providers: &[],
            fork_targets: &[],
            send_mode: SendMode::Queue,
            send_on_enter: false,
            break_all: true,
            ide_context: Some("ctx"),
            focused: false,
            media,
        }
    }

    #[test]
    fn a_local_check_starts_while_the_session_is_starting_or_error() {
        for status in [SessionStatus::Starting, SessionStatus::Error("boom".into())] {
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            let media = MediaCache::default();
            let env = env(&tx, &media);
            let mut vm = test_support::vm(String::new());
            vm.status = status.clone();
            vm.run_local_check = Some(crate::app::local_check::LocalCheckRequest {
                name: "tests".into(),
                command: "echo hi".into(),
                was_failed: false,
            });
            flush_checks_actions(&mut vm, &env);
            assert!(
                vm.local_check.is_some(),
                "a local check starts in {status:?}"
            );
            vm.cancel_local_check();
            assert!(vm.local_check.is_none());
        }
    }

    #[test]
    fn starting_a_local_check_clears_the_card_error_and_keeps_vm_error() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let media = MediaCache::default();
        let env = env(&tx, &media);
        let mut vm = test_support::vm(String::new());
        vm.error = Some("api error".into());
        vm.local_check_error = Some(crate::app::local_check::LocalCheckError {
            name: "tests".into(),
            message: "Could not run tests (exit code 127)".into(),
            prompt: Some("Run this check".into()),
        });
        vm.run_local_check = Some(crate::app::local_check::LocalCheckRequest {
            name: "tests".into(),
            command: "echo hi".into(),
            was_failed: false,
        });
        flush_checks_actions(&mut vm, &env);
        assert!(vm.local_check_error.is_none());
        assert_eq!(vm.error.as_deref(), Some("api error"));
        assert!(vm.local_check.is_some());
        vm.cancel_local_check();
    }

    #[test]
    fn sending_a_prompt_clears_the_card_error() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let media = MediaCache::default();
        let env = env(&tx, &media);
        let mut vm = test_support::vm(String::new());
        vm.local_check_error = Some(crate::app::local_check::LocalCheckError {
            name: "tests".into(),
            message: "Could not run tests (exit code 127)".into(),
            prompt: Some("Run this check".into()),
        });
        crate::chat::composer::send_now(&mut vm, &env, "run it again".into(), None);
        assert!(vm.local_check_error.is_none());
    }

    #[test]
    fn ask_agent_sends_one_visible_message_and_keeps_the_draft() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let media = MediaCache::default();
        let env = env(&tx, &media);
        let mut vm = test_support::vm("my draft".into());
        let text = "Run this check:\n- tests: `cargo test`";
        let names = vec!["tests".to_string()];
        vm.ask_agent = Some((text.into(), names.clone()));
        flush_checks_actions(&mut vm, &env);
        assert_eq!(vm.running_checks, names);
        assert_eq!(vm.input, "my draft");
        assert!(vm.scroll_to_end);
        let user: Vec<_> = vm
            .messages
            .iter()
            .filter(|m| m.role == Role::User)
            .collect();
        assert_eq!(user.len(), 1);
        assert_eq!(user[0].content_text, text);
        let sent = rx.try_recv().expect("one Send");
        match sent {
            ManagerCmd::Send {
                message_id,
                session_id,
                text: sent_text,
                delivery,
                context,
            } => {
                assert_eq!(message_id, Some(user[0].id));
                assert_eq!(session_id, vm.session.id);
                assert_eq!(sent_text, text);
                assert_eq!(delivery, None);
                assert_eq!(context.as_deref(), Some("ctx"));
            }
            _ => panic!("not Send"),
        }
        assert!(rx.try_recv().is_err(), "only one command");

        // Another Run or Ask agent while the triggered checks run is dropped.
        vm.ask_agent = Some(("run".into(), vec!["build".into()]));
        flush_checks_actions(&mut vm, &env);
        assert!(vm.ask_agent.is_none(), "a second request is dropped");
        assert_eq!(vm.running_checks, names, "the first names stay");
        assert!(rx.try_recv().is_err(), "a second request sends nothing");
    }

    #[test]
    fn ask_agent_targets_one_member_with_send_multi_and_keeps_at_names_in_the_body() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let media = MediaCache::default();
        let env = env(&tx, &media);
        let mut vm = test_support::vm("draft".into());
        let multi_id = MultiSessionId::new();
        vm.session.multi_session_id = Some(multi_id);
        vm.session.agent_handle = Some("opus-1".into());
        let text = "Run this check:\n- tests: `cargo test @name`";
        let names = vec!["tests".to_string()];
        vm.ask_agent = Some((text.into(), names.clone()));
        flush_checks_actions(&mut vm, &env);
        assert_eq!(vm.input, "draft");
        assert_eq!(vm.running_checks, names);
        let sent = rx.try_recv().expect("one SendMulti");
        match sent {
            ManagerCmd::SendMulti {
                multi_id: sent_id,
                text: sent_text,
                steer,
                context,
            } => {
                assert_eq!(sent_id, multi_id);
                assert_eq!(sent_text, format!("@opus-1: {text}"));
                assert!(!steer);
                assert_eq!(context.as_deref(), Some("ctx"));
            }
            _ => panic!("not SendMulti"),
        }
        assert!(rx.try_recv().is_err(), "no separate Send");
        assert!(
            vm.messages.is_empty(),
            "the manager owns the visible message"
        );
    }

    #[test]
    fn ask_agent_sends_nothing_while_busy_or_without_a_member_handle() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let media = MediaCache::default();
        let env = env(&tx, &media);
        let mut vm = test_support::vm("draft".into());
        vm.status = SessionStatus::Streaming;
        vm.ask_agent = Some(("run".into(), vec!["tests".into()]));
        flush_checks_actions(&mut vm, &env);
        assert_eq!(vm.input, "draft");
        assert!(vm.ask_agent.is_none(), "the request is dropped");
        assert!(vm.running_checks.is_empty(), "a skipped send sets no names");
        assert!(rx.try_recv().is_err(), "busy sends nothing");

        vm.status = SessionStatus::Idle;
        vm.session.multi_session_id = Some(MultiSessionId::new());
        vm.ask_agent = Some(("run".into(), vec!["tests".into()]));
        flush_checks_actions(&mut vm, &env);
        assert!(rx.try_recv().is_err(), "no handle sends nothing");
        assert!(vm.running_checks.is_empty(), "no handle sets no names");
        assert!(vm.input.is_empty() || vm.input == "draft");
    }

    #[test]
    fn ask_agent_sends_nothing_while_rewind_is_sending() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let media = MediaCache::default();
        let env = env(&tx, &media);
        let mut vm = test_support::vm("draft".into());
        vm.rewind.sending = true;
        vm.ask_agent = Some(("run".into(), vec!["tests".into()]));
        flush_checks_actions(&mut vm, &env);
        assert!(rx.try_recv().is_err(), "rewind sending sends nothing");
        assert_eq!(vm.input, "draft");
        assert!(vm.messages.is_empty());
        assert!(vm.ask_agent.is_none());
        assert!(vm.running_checks.is_empty());
    }

    #[test]
    fn ask_agent_sends_nothing_while_rewind_is_busy() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let media = MediaCache::default();
        let env = env(&tx, &media);
        let mut vm = test_support::vm("draft".into());
        vm.rewind.busy = true;
        vm.ask_agent = Some(("run".into(), vec!["tests".into()]));
        flush_checks_actions(&mut vm, &env);
        assert!(rx.try_recv().is_err(), "rewind busy sends nothing");
        assert_eq!(vm.input, "draft");
        assert!(vm.messages.is_empty());
        assert!(vm.ask_agent.is_none());
        assert!(vm.running_checks.is_empty());
    }

    #[test]
    fn fix_failed_drafts_into_an_empty_composer_without_sending() {
        let (_tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<ManagerCmd>();
        let mut vm = test_support::vm(String::new());
        let prompt = "Fix these failed checks:\n- tests: `cargo test`\n\nRun them again.";
        vm.local_check_error = Some(crate::app::local_check::LocalCheckError {
            name: "tests".into(),
            message: "Could not run tests (exit code 127)".into(),
            prompt: Some(prompt.into()),
        });
        vm.fix_failed = Some(prompt.into());
        flush_fix_failed_draft(&mut vm);
        assert_eq!(vm.input, prompt);
        assert!(vm.focus_input, "the composer takes focus");
        assert!(vm.running_checks.is_empty(), "nothing was sent to spin");
        assert!(vm.messages.is_empty());
        assert!(rx.try_recv().is_err(), "no command was sent");
        assert!(
            vm.local_check_error.is_some(),
            "the local check error stays"
        );
    }

    #[test]
    fn fix_failed_keeps_the_existing_draft_above_the_prompt() {
        let mut vm = test_support::vm("my draft".into());
        let prompt = "Fix these failed checks:\n- tests: `cargo test`\n\nRun them again.";
        vm.local_check_error = Some(crate::app::local_check::LocalCheckError {
            name: "tests".into(),
            message: "Could not run tests".into(),
            prompt: Some(prompt.into()),
        });
        vm.fix_failed = Some(prompt.into());
        flush_fix_failed_draft(&mut vm);
        assert_eq!(vm.input, format!("my draft\n\n{prompt}"));
        assert!(vm.focus_input);
        assert!(vm.local_check_error.is_some());
    }

    #[test]
    fn fix_failed_double_click_focuses_without_duplicating_the_prompt() {
        let mut vm = test_support::vm("my draft".into());
        let prompt = "Fix these failed checks:\n- tests: `cargo test`\n\nRun them again.";
        vm.fix_failed = Some(prompt.into());
        flush_fix_failed_draft(&mut vm);
        let once = vm.input.clone();
        vm.focus_input = false;
        vm.fix_failed = Some(prompt.into());
        flush_fix_failed_draft(&mut vm);
        assert_eq!(vm.input, once);
        assert_eq!(vm.input.matches(prompt).count(), 1);
        assert!(vm.focus_input);
    }

    #[test]
    fn fix_failed_drops_the_draft_while_rewind_is_sending_or_busy() {
        for (sending, busy) in [(true, false), (false, true)] {
            let mut vm = test_support::vm("draft".into());
            vm.rewind.sending = sending;
            vm.rewind.busy = busy;
            vm.fix_failed = Some("fix".into());
            flush_fix_failed_draft(&mut vm);
            assert_eq!(vm.input, "draft");
            assert!(!vm.focus_input);
            assert!(vm.fix_failed.is_none());
        }
    }
}
