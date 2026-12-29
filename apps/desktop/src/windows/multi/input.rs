//! The unified composer and its handle completion.

use super::*;

pub(super) fn unified_composer(
    ui: &mut egui::Ui,
    vm: &mut MultiSessionVm,
    handles: &[String],
    members: &mut HashMap<SessionId, SessionVm>,
    any_busy: bool,
    env: &Env,
    out: &mut ViewOut,
) -> egui::Rect {
    let (parsed_target, _) = parse_user_target(&vm.input, handles);
    let sticky_target = vm
        .sticky_to
        .clone()
        .filter(|h| handles.iter().any(|live| live == h));
    let effective_target = parsed_target.clone().or(sticky_target);
    let edit_id = egui::Id::unique(("multi_input", vm.multi.id));
    let input_focused = ui.memory(|m| m.has_focus(edit_id));

    if input_focused {
        if let Some(files) =
            ui.input_mut(|i| composer::take_pasted_files(&mut i.events, composer::clipboard_files))
        {
            if let Some(msg) = composer::append_mentions(&mut vm.input, &vm.cwd, &files) {
                vm.attach_note = Some((msg, std::time::Instant::now()));
            }
        }
        out.pasted_image = ui.input_mut(|i| composer::take_pasted_image(&mut i.events));
    }
    let attaching = vm.attaching > 0 || out.pasted_image.is_some();

    // Check status of the *targeted* member(s) specifically.
    let mut target_busy = false;
    let mut target_alive = false;
    for &sid in &vm.member_ids {
        let Some(m) = members.get(&sid) else {
            continue;
        };
        let matches = effective_target
            .as_deref()
            .is_none_or(|t| m.session.agent_handle.as_deref() == Some(t));
        if !matches {
            continue;
        }
        match &m.status {
            SessionStatus::Idle => target_alive = true,
            SessionStatus::Starting | SessionStatus::Streaming | SessionStatus::NeedsApproval => {
                target_alive = true;
                target_busy = true;
            }
            SessionStatus::Error(_) | SessionStatus::Closed => {}
        }
    }

    // `@` handle autocomplete popup: keep visible while pointer is over the popup so clicks land
    // before focus leaves `edit_id`; keyboard navigation stays strictly gated on `input_focused`.
    let completion_matches = if vm.handle_popup_dismissed {
        Vec::new()
    } else {
        handle_completions(&vm.input, handles)
    };
    let on_popup = vm
        .handle_popup_rect
        .is_some_and(|r| ui.input(|i| i.pointer.latest_pos().is_some_and(|p| r.contains(p))));
    // Drawn after the message box, floating above it, so the layout never moves.
    let mut show_handle_popup = false;
    if !completion_matches.is_empty() && (input_focused || on_popup) {
        vm.handle_popup_sel = vm
            .handle_popup_sel
            .min(completion_matches.len().saturating_sub(1));
        let (up, down, pick, esc) = if input_focused {
            ui.input_mut(|i| {
                (
                    i.consume_key(Modifiers::NONE, Key::ArrowUp),
                    i.consume_key(Modifiers::NONE, Key::ArrowDown),
                    i.consume_key(Modifiers::NONE, Key::Tab)
                        || i.consume_key(Modifiers::NONE, Key::Enter),
                    i.consume_key(Modifiers::NONE, Key::Escape),
                )
            })
        } else {
            (false, false, false, false)
        };
        if esc {
            vm.handle_popup_dismissed = true;
            vm.handle_popup_rect = None;
        } else if pick {
            let chosen = completion_matches[vm.handle_popup_sel].clone();
            vm.input = format!("@{chosen}: ");
            vm.focus_input = true;
            vm.handle_popup_rect = None;
        } else {
            if up {
                vm.handle_popup_sel = vm.handle_popup_sel.saturating_sub(1);
            }
            if down {
                vm.handle_popup_sel = (vm.handle_popup_sel + 1).min(completion_matches.len() - 1);
            }
            show_handle_popup = true;
        }
    } else {
        vm.handle_popup_rect = None;
    }

    let mention_popup = composer::mention_popup_start_for(
        ui,
        &mut vm.input,
        &mut vm.mention,
        edit_id,
        input_focused,
        &mut out.index_files,
    );
    let pressed = if input_focused {
        ui.input_mut(|i| keymap::take_send(i, env.send_on_enter))
    } else {
        None
    };
    let hotkey_other = pressed == Some(Action::SendOther);
    let mut do_send = pressed.is_some();
    let mut steer = match env.send_mode {
        SendMode::Steer => !hotkey_other,
        SendMode::Queue => hotkey_other,
    };

    let break_all = env.break_all;
    let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap: f32| {
        let mut job = egui::text::LayoutJob::simple(
            buf.as_str().to_owned(),
            egui::TextStyle::Body.resolve(ui.style()),
            ui.visuals().text_color(),
            wrap,
        );
        job.wrap.break_anywhere = break_all;
        ui.fonts_mut(|f| f.layout_job(job))
    };

    let tw = &crate::i18n::t().windows;
    let hint = match (effective_target.as_deref(), target_busy) {
        (Some(handle), true) => (tw.multi_hint_busy_to)(
            handle,
            &keymap::running_send_hint(env.send_on_enter, env.send_mode),
        ),
        (Some(handle), false) => {
            (tw.multi_hint_send_to)(handle, &keymap::send_hint_key(env.send_on_enter))
        }
        (None, true) => {
            (tw.multi_hint_busy)(&keymap::running_send_hint(env.send_on_enter, env.send_mode))
        }
        (None, false) => (tw.multi_hint_send)(&keymap::send_hint_key(env.send_on_enter)),
    };
    let has_body = !parse_user_target(&vm.input, handles).1.is_empty();
    let can_send = has_body && target_alive && !attaching;

    // Input box matching standalone `composer.rs`: same min/max rows, frame, and Send and
    // Stop All buttons in its bottom right corner.
    let stop_label = any_busy.then_some(tw.multi_stop_all);
    // Voice input: this team's recording row, if any (the hub is the app's).
    let owner = WindowKind::MultiSession(vm.multi.id);
    let voice = composer::voice::slot(ui.ctx(), owner);
    composer::voice::take_escape(ui, &voice);
    composer::show_attach_note(ui, &mut vm.attach_note);
    card::notice(ui, WindowKind::MultiSession(vm.multi.id));
    if let Some(note) = cache_expired_note(vm, members, time::OffsetDateTime::now_utc()) {
        composer::note_frame(ui, &note);
    }
    let mut attach = false;
    let input_box = controls::message_box(input_focused).show(ui, |ui| {
        ui.vertical(|ui| {
            let w = ui.available_width();
            let max_h = INPUT_MAX_ROWS as f32 * ui.text_style_height(&egui::TextStyle::Body);
            if voice.active() {
                let h = INPUT_MIN_ROWS as f32 * ui.text_style_height(&egui::TextStyle::Body);
                composer::voice::panel(ui, egui::vec2(w, h), &voice);
            } else {
                ui.allocate_ui(egui::vec2(w, max_h), |ui| {
                    let scrolled = egui::ScrollArea::vertical()
                        .id_salt(("multi_input_scroll", vm.multi.id))
                        .animated(false)
                        .max_height(max_h)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let resp = ui.add(
                                egui::TextEdit::multiline(&mut vm.input)
                                    .id(edit_id)
                                    .frame(egui::Frame::NONE)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(INPUT_MIN_ROWS)
                                    .layouter(&mut layouter)
                                    .hint_text(hint),
                            );
                            if resp.changed() {
                                vm.handle_popup_dismissed = false;
                            }
                            if vm.focus_input && !env.focused {
                                vm.focus_input = false;
                            } else if vm.focus_input && !ui.input(|i| i.pointer.primary_down()) {
                                vm.focus_input = false;
                                if vm.renaming.is_none()
                                    && !crate::ui::selection_menu::ends_text_selection(ui.ctx())
                                {
                                    let ctx = ui.ctx();
                                    let mut state = egui::TextEdit::load_state(ctx, edit_id)
                                        .unwrap_or_default();
                                    let end = egui::text::CCursor::new(vm.input.chars().count());
                                    state
                                        .cursor
                                        .set_char_range(Some(egui::text::CCursorRange::one(end)));
                                    state.store(ctx, edit_id);
                                    resp.request_focus();
                                }
                            }
                            resp.changed()
                        });
                    composer::settle_input(ui, edit_id, &scrolled, scrolled.inner);
                });
            }
            composer::action_row(ui, &mut attach, |ui| {
                if voice.active() {
                    composer::voice::active_buttons(ui, &voice);
                    return;
                }
                if let Some(label) = stop_label {
                    if composer::stop_button(ui, label, tw.multi_stop_all_tip).clicked() {
                        let _ = env.cmd_tx.send(ManagerCmd::InterruptMultiAll {
                            multi_id: vm.multi.id,
                        });
                    }
                }
                // An input with no message body yet (empty, or only a `@handle:` target prefix)
                // offers the microphone where Send would be, busy members included: dictation
                // only writes in the box, and Send is disabled without a body.
                if voice.installed && !has_body {
                    if composer::voice::mic_button(ui, !voice.blocked && !attaching).clicked() {
                        composer::voice::request(ui.ctx(), composer::voice::Request::Start(owner));
                    }
                    if voice.retry && composer::voice::retry_button(ui).clicked() {
                        composer::voice::request(ui.ctx(), composer::voice::Request::Retry(owner));
                    }
                    return;
                }
                let mut resp =
                    composer::send_button(ui, can_send).on_disabled_hover_text(if !target_alive {
                        tw.multi_target_not_running
                    } else {
                        tw.multi_type_message
                    });
                if target_busy {
                    let other = keymap::send_other_hint_key(env.send_on_enter);
                    resp = resp.on_hover_text(match env.send_mode {
                        SendMode::Queue => (tw.multi_queue_tip)(&other),
                        SendMode::Steer => (tw.multi_steer_tip)(&other),
                    });
                }
                if resp.clicked() {
                    do_send = true;
                    steer = env.send_mode == SendMode::Steer;
                }
                if voice.retry && composer::voice::retry_button(ui).clicked() {
                    composer::voice::request(ui.ctx(), composer::voice::Request::Retry(owner));
                }
            });
        });
    });
    out.attach = attach;
    crate::ui::effects::mark(
        ui,
        crate::ui::effects::Kind::MessageBox,
        input_box.response.rect,
        crate::settings::theme::MESSAGE_BOX_RADIUS,
        input_focused,
    );
    if attaching {
        controls::paint_message_box_skeleton(ui, input_box.response.rect, &vm.input);
    }
    if show_handle_popup {
        handle_popup(ui, vm, &completion_matches, input_box.response.rect);
    }
    composer::mention_popup_show_for(
        ui,
        egui::Id::unique(("multi_mention_popup", vm.multi.id)),
        &mut vm.input,
        &mut vm.mention,
        edit_id,
        input_box.response.rect,
        mention_popup,
    );

    // Quick target pills sit directly under the input box (same row position as standalone
    // composer controls). A member tab adds that session's stats; the Team tab has none.
    let tab_usage = match vm.active_tab {
        MultiTab::Team => None,
        MultiTab::Member(sid) => {
            let now = std::time::Instant::now();
            members.get(&sid).map(|m| {
                (
                    &m.session.usage,
                    matches!(m.status, SessionStatus::Starting | SessionStatus::Streaming),
                    m.token_rate_state(now),
                    m.ttft_reading(now),
                )
            })
        }
    };
    let box_width = input_box.response.rect.width();
    let checks_on = !vm.member_ids.is_empty()
        && vm
            .member_ids
            .iter()
            .all(|sid| members.get(sid).is_some_and(|m| m.session.checks_enabled));
    let mut toggle_checks = None;
    composer::controls_row(ui, box_width, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(tw.multi_to)
                    .small()
                    .color(theme::text_muted()),
            );
            let is_all = effective_target.is_none();
            if ui
                .selectable_label(is_all, RichText::new(tw.multi_all).small())
                .clicked()
            {
                vm.sticky_to = None;
                strip_target_prefix(&mut vm.input, handles);
                vm.handle_popup_dismissed = false;
                vm.focus_input = true;
            }
            for h in handles {
                let sel = effective_target.as_deref() == Some(h.as_str());
                if ui
                    .selectable_label(sel, RichText::new(format!("@{h}")).small())
                    .clicked()
                {
                    vm.sticky_to = Some(h.clone());
                    strip_target_prefix(&mut vm.input, handles);
                    vm.handle_popup_dismissed = false;
                    vm.focus_input = true;
                }
            }
            if target_busy {
                let other = keymap::send_other_hint_key(env.send_on_enter);
                let (alt_label, alt_steer, alt_tip) = match env.send_mode {
                    SendMode::Queue => (tw.multi_steer, true, (tw.multi_steer_now_tip)(&other)),
                    SendMode::Steer => (tw.multi_queue, false, (tw.multi_queue_later_tip)(&other)),
                };
                if ui
                    .add_enabled(
                        can_send,
                        egui::Button::new(RichText::new(alt_label).small()),
                    )
                    .on_hover_text(alt_tip)
                    .clicked()
                {
                    do_send = true;
                    steer = alt_steer;
                }
            }
            toggle_checks = composer::checks_switch(ui, checks_on);
            if let Some((usage, working, rate, ttft)) = tab_usage {
                composer::session_stats(ui, usage, working, rate, ttft);
            }
        });
    });
    if let Some(on) = toggle_checks {
        for &sid in &vm.member_ids {
            if let Some(member) = members.get_mut(&sid) {
                member.session.checks_enabled = on;
            }
            let _ = env.cmd_tx.send(ManagerCmd::SetChecksEnabled {
                session_id: sid,
                on,
            });
        }
    }

    if do_send && target_alive && !attaching {
        let (inline_target, body) = parse_user_target(&vm.input, handles);
        if !body.is_empty() {
            let target = inline_target.clone().or_else(|| {
                vm.sticky_to
                    .clone()
                    .filter(|h| handles.iter().any(|live| live == h))
            });
            if let Some(request) = crate::settings::ai::parse_config_slash_cmd(body) {
                let fallback = target
                    .as_deref()
                    .and_then(|handle| {
                        vm.member_ids.iter().find_map(|sid| {
                            let member = members.get(sid)?;
                            (member.session.agent_handle.as_deref() == Some(handle)).then(|| {
                                (
                                    member.session.provider_id,
                                    member.session.model_id.clone(),
                                    member.session.effort,
                                )
                            })
                        })
                    })
                    .or_else(|| {
                        vm.member_ids.iter().find_map(|sid| {
                            let member = members.get(sid)?;
                            Some((
                                member.session.provider_id,
                                member.session.model_id.clone(),
                                member.session.effort,
                            ))
                        })
                    });
                out.config_command = Some(crate::settings::ai::ConfigCommand {
                    request: (!request.trim().is_empty()).then(|| request.trim().to_string()),
                    fallback,
                });
                vm.input.clear();
                vm.attach_note = None;
                vm.handle_popup_dismissed = false;
                return input_box.response.rect;
            }
            // `/remember` and `/forget` are Xade Code's own: nothing is sent to the team.
            let command = memory::is_command(ui.ctx(), body);
            if let (false, Some(memory)) = (command, SharedMemory::active(ui.ctx())) {
                let window = WindowKind::MultiSession(vm.multi.id);
                memory.lock().clear_notice(window);
            }
            composer::voice::request(ui.ctx(), composer::voice::Request::Forget(owner));
            let mut text = std::mem::take(&mut vm.input);
            if inline_target.is_none() {
                if let Some(handle) = &target {
                    text = format!("@{handle}: {text}");
                }
            }
            vm.attach_note = None;
            vm.handle_popup_dismissed = false;
            // Team feed scrolls when `MultiTeamMessage` arrives; if the user is on a targeted
            // member tab whose turn is queued, scroll it now too instead of waiting for drain.
            if let MultiTab::Member(sid) = vm.active_tab {
                if let Some(member) = members.get_mut(&sid).filter(|_| !command) {
                    let targeted = target
                        .as_deref()
                        .is_none_or(|t| member.session.agent_handle.as_deref() == Some(t));
                    if targeted {
                        member.scroll_to_end = true;
                    }
                }
            }
            let _ = env.cmd_tx.send(ManagerCmd::SendMulti {
                multi_id: vm.multi.id,
                text,
                steer,
                context: env.ide_context.map(str::to_string),
            });
        }
    }
    input_box.response.rect
}

/// The `@handle` picker: a popup above the message box (like the `#` file picker), so opening
/// it never pushes the chat or the box around.
pub(super) fn handle_popup(
    ui: &egui::Ui,
    vm: &mut MultiSessionVm,
    matches: &[String],
    input_box: egui::Rect,
) {
    let mut picked = None;
    let area = egui::Area::new(egui::Id::unique(("multi_handle_popup", vm.multi.id)))
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::LEFT_BOTTOM)
        .fixed_pos(input_box.left_top() - egui::vec2(0.0, 4.0))
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                // An area offers the width it last had, which wraps longer names after a shorter
                // list.
                ui.set_max_width(input_box.width() - 16.0);
                ui.horizontal_wrapped(|ui| {
                    for (idx, h) in matches.iter().enumerate() {
                        if ui
                            .selectable_label(idx == vm.handle_popup_sel, format!("@{h}"))
                            .clicked()
                        {
                            picked = Some(h.clone());
                        }
                    }
                });
            });
        });
    vm.handle_popup_rect = Some(area.response.rect);
    if let Some(h) = picked {
        vm.input = format!("@{h}: ");
        vm.focus_input = true;
        vm.handle_popup_rect = None;
    }
}

/// Warning above the team composer when at least one active member's prompt cache expired.
pub(super) fn cache_expired_note(
    vm: &MultiSessionVm,
    members: &HashMap<SessionId, SessionVm>,
    now: time::OffsetDateTime,
) -> Option<String> {
    let handles: Vec<String> = vm
        .member_ids
        .iter()
        .filter_map(|sid| {
            let member = members.get(sid)?;
            if matches!(
                member.status,
                SessionStatus::Closed | SessionStatus::Error(_)
            ) || member.session.usage.context_tokens_used == 0
            {
                return None;
            }
            let last_active = member
                .messages
                .iter()
                .rev()
                .find(|m| m.role != Role::System)
                .map_or(member.session.updated_at, |m| m.created_at);
            xade_core::cache_expired(last_active, now)
                .then(|| format!("@{}", member.session.agent_handle.as_deref().unwrap_or("?")))
        })
        .collect();
    if handles.is_empty() {
        return None;
    }
    Some((crate::i18n::t().windows.multi_cache_expired)(
        &handles.join(", "),
    ))
}

pub(super) fn handle_completions(input: &str, handles: &[String]) -> Vec<String> {
    let trimmed = input.trim_start();
    let Some(rest) = trimmed.strip_prefix('@') else {
        return Vec::new();
    };
    if rest.contains(':') || rest.contains(char::is_whitespace) {
        return Vec::new();
    }
    let q = rest.to_ascii_lowercase();
    handles
        .iter()
        .filter(|h| h.to_ascii_lowercase().starts_with(&q))
        .cloned()
        .collect()
}

pub(super) fn strip_target_prefix(input: &mut String, handles: &[String]) {
    let (target, body) = parse_user_target(input, handles);
    if target.is_some() {
        *input = body.to_string();
    }
}
