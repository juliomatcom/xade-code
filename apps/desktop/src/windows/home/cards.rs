//! The session card grid.

use super::*;

pub fn grid(app: &mut App, ui: &mut egui::Ui) {
    let t = &crate::i18n::t().windows;
    // Only once every startup check has reported and no provider is usable: using a single
    // provider is valid, and the Status modal lists the rest. One banner per installed provider
    // that failed, each with its own Retry; if none is installed, a single provider-neutral note.
    let none_usable = !app.any_available() && app.home.pending.is_empty();
    let failing: Vec<_> = if none_usable {
        app.visible_providers()
            .into_iter()
            .filter_map(|id| Some((id, app.unavailable_text(id)?)))
            .collect()
    } else {
        vec![]
    };
    if none_usable && failing.is_empty() {
        egui::Frame::new()
            .fill(theme::glass(theme::bg_raised()))
            .stroke(egui::Stroke::new(1.0, theme::danger()))
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.label(RichText::new(t.home_no_cli).color(theme::danger()));
                if ui.button(icons::with(icons::RETRY, t.home_retry)).clicked() {
                    app.recheck_providers();
                }
            });
        ui.add_space(12.0);
    }
    for (id, text) in failing {
        egui::Frame::new()
            .fill(theme::glass(theme::bg_raised()))
            .stroke(egui::Stroke::new(1.0, theme::danger()))
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.label(RichText::new(text).color(theme::danger()));
                if ui.button(icons::with(icons::RETRY, t.home_retry)).clicked() {
                    app.retry_preflight(id);
                }
            });
        ui.add_space(12.0);
    }
    if none_usable {
        if ui
            .button(icons::with(icons::GUIDE, t.home_setup_guide))
            .clicked()
        {
            app.open_guide();
        }
        ui.add_space(12.0);
    }
    // Nothing can start without a folder, and past CLI sessions keep the guide closed.
    let ready = app.selectable_providers();
    let needs_folder = !ready.is_empty()
        && app.home.pending.is_empty()
        && !app.home.workspaces.iter().any(|w| w.is_open);
    if needs_folder {
        egui::Frame::new()
            .fill(theme::glass(theme::bg_raised()))
            .stroke(egui::Stroke::new(1.0, theme::border()))
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                if crate::windows::guide::open_folder_step(ui, &ready) {
                    app.open_chosen_folder();
                }
            });
        ui.add_space(12.0);
    }
    origin_filter(app, ui);
    let pages = app.home.total.div_ceil(u64::from(PAGE_SIZE)).max(1);
    egui::Panel::bottom("pager")
        .frame(egui::Frame::new().inner_margin(egui::Margin {
            top: CARD_GAP as i8,
            ..Default::default()
        }))
        .show_separator_line(false)
        .show(ui, |ui| {
            // Centered by the width the row took last frame, since a row cannot be centered blind.
            let width_id = egui::Id::unique("pager_width");
            let width = ui.data(|d| d.get_temp::<f32>(width_id)).unwrap_or(0.0);
            ui.horizontal(|ui| {
                ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
                let start = ui.cursor().left();
                let page = app.home.page;
                let mut next_page = None;
                if ui
                    .add_enabled(
                        page > 0,
                        egui::Button::new(icons::with(icons::PREV, t.home_prev)),
                    )
                    .clicked()
                {
                    next_page = Some(page.saturating_sub(1));
                }
                ui.label(
                    RichText::new((t.home_page_of)(u64::from(page) + 1, pages))
                        .color(theme::text_muted()),
                );
                if ui
                    .add_enabled(
                        u64::from(page) + 1 < pages,
                        egui::Button::new(icons::with(icons::NEXT, t.home_next)),
                    )
                    .clicked()
                {
                    next_page = Some(page + 1);
                }
                if let Some(p) = next_page {
                    app.home.page = p;
                    app.refresh_cards();
                }
                // The cursor sits one item gap past the last widget.
                let used = ui.cursor().left() - start - ui.spacing().item_spacing.x;
                ui.data_mut(|d| d.insert_temp(width_id, used));
            });
        });
    ui.add_space(CARD_GAP);
    let area = ui.available_rect_before_wrap();
    let mut open: Option<SessionCard> = None;
    let mut delete: Option<SessionCard> = None;
    let mut open_window: Option<SessionCard> = None;
    let mut unarchive: Option<SessionCard> = None;
    let searching = !app.home.search.trim().is_empty();
    if app.home.cards.is_empty() && (searching || !needs_folder) {
        let msg = if searching {
            t.home_empty_search
        } else if !app.home.workspaces.iter().any(|w| w.is_open) {
            t.home_empty_no_directory
        } else {
            t.home_empty_no_sessions
        };
        ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
            ui.label(RichText::new(msg).color(theme::text_muted()));
        });
    }
    for (card, rect) in app.home.cards.iter().zip(tile_rects(area)) {
        let mut excerpt = None;
        match card_ui(app, ui, card, rect, &mut excerpt) {
            Some(CardClick::Open) => open = Some(card.clone()),
            Some(CardClick::OpenInWindow) => open_window = Some(card.clone()),
            Some(CardClick::Delete) => delete = Some(card.clone()),
            Some(CardClick::Unarchive) => unarchive = Some(card.clone()),
            None => {}
        }
        if let Some(r) = excerpt {
            card_excerpt(ui, &mut app.md_cache, card, r);
        }
    }
    if let Some(card) = delete {
        app.request_delete(&card);
    }
    if let Some(card) = unarchive {
        app.set_archived(card.target, false);
    }
    if let Some(card) = open_window {
        app.request_new_window(None);
        app.request_open(&card, false);
        // Nothing is waiting on a confirmation: the window was shown (or could not be) now.
        if app.pending_open.is_none() {
            app.pending_new_window = None;
        }
    }
    if let Some(card) = open {
        // A request of an earlier "open in new window" is not for this open.
        app.pending_new_window = None;
        // Cmd+click keeps Home and just adds the window.
        if ui.input(|i| i.modifiers.command) {
            app.request_open(&card, true);
        } else {
            app.request_open(&card, false);
        }
    }
}

/// The 3x3 tile rects (row-major) that exactly fill `area` with `CARD_GAP` between them.
pub(super) fn tile_rects(area: egui::Rect) -> impl Iterator<Item = egui::Rect> {
    let n = GRID as f32;
    let w = ((area.width() - CARD_GAP * (n - 1.0)) / n).max(0.0);
    let h = ((area.height() - CARD_GAP * (n - 1.0)) / n).max(0.0);
    (0..GRID * GRID).map(move |i| {
        let (col, row) = ((i % GRID) as f32, (i / GRID) as f32);
        let min = area.min + egui::vec2(col * (w + CARD_GAP), row * (h + CARD_GAP));
        egui::Rect::from_min_size(min, egui::vec2(w, h))
    })
}

/// Wrapped text of at most `max_rows` rows, ellipsized, never wider than `width`.
pub(super) fn clipped_text(
    painter: &egui::Painter,
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
    width: f32,
    max_rows: usize,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, width);
    job.wrap.max_rows = max_rows;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('\u{2026}');
    painter.layout_job(job)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CardClick {
    Open,
    /// Open in a window of its own instead of as a tab.
    OpenInWindow,
    Delete,
    Unarchive,
}

/// Side of the trash button in a card's bottom-right corner.
pub(super) const TRASH_SIZE: f32 = 22.0;

/// Side of each CLI icon in a card's top-right corner, and gap between icons.
pub(super) const CLI_ICON_SIZE: f32 = 16.0;

pub(super) const CLI_ICON_GAP: f32 = 4.0;

/// Unique CLI providers in use by `card`, in roster order for multi-sessions.
pub(super) fn card_cli_providers(card: &SessionCard) -> Vec<ProviderId> {
    if card.multi_id().is_some() && !card.members.is_empty() {
        let mut out = Vec::new();
        for m in &card.members {
            if !out.contains(&m.provider_id) {
                out.push(m.provider_id);
            }
        }
        out
    } else {
        vec![card.provider_id]
    }
}

/// The text a card previews, without a scheduled run's status tag.
pub(super) fn excerpt_of(card: &SessionCard) -> std::borrow::Cow<'_, str> {
    crate::chat::rich::message::displayed(card.excerpt.as_deref().unwrap_or(&card.preview_snippet))
}

/// The label and color of a scheduled run's badge.
fn schedule_badge(status: xade_core::ScheduleStatus) -> (&'static str, egui::Color32) {
    let t = &crate::i18n::t().schedules;
    match status {
        xade_core::ScheduleStatus::Running => (t.status_running, theme::accent()),
        xade_core::ScheduleStatus::Success => (t.status_success, theme::ok()),
        xade_core::ScheduleStatus::Blocked => (t.status_blocked, theme::warn()),
        xade_core::ScheduleStatus::Failed => (t.status_failed, theme::danger()),
        xade_core::ScheduleStatus::Missed => (t.status_missed, theme::danger()),
        xade_core::ScheduleStatus::Skipped => (t.status_skipped, theme::text_muted()),
    }
}

/// Draws one card inside `rect`, clipped to it; returns what was clicked. The room left for the
/// excerpt goes to `excerpt`, for `card_excerpt` to fill: drawing it needs the app's markdown
/// cache, which the shared `&App` here keeps out of reach.
pub(super) fn card_ui(
    app: &App,
    ui: &mut egui::Ui,
    card: &SessionCard,
    rect: egui::Rect,
    excerpt: &mut Option<egui::Rect>,
) -> Option<CardClick> {
    let t = &crate::i18n::t().windows;
    let card_uuid = card.target.uuid();
    let resp = ui
        .interact(
            rect,
            ui.make_persistent_id(("card", card_uuid)),
            egui::Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = if resp.hovered() {
        theme::glass(theme::bg_hover())
    } else {
        theme::glass(theme::bg_raised())
    };
    ui.painter().rect(
        rect,
        0,
        fill,
        egui::Stroke::new(1.0, theme::border()),
        egui::StrokeKind::Inside,
    );
    let inner = rect.shrink(CARD_PAD);
    let mut menu_click = None;
    resp.context_menu(|ui| {
        if ui.button(t.open_here).clicked() {
            menu_click = Some(CardClick::Open);
            ui.close();
        }
        if ui.button(t.open_in_new_window).clicked() {
            menu_click = Some(CardClick::OpenInWindow);
            ui.close();
        }
        if card.archived {
            if ui
                .button(icons::with(icons::ARCHIVE, t.sidebar_unarchive))
                .clicked()
            {
                menu_click = Some(CardClick::Unarchive);
                ui.close();
            }
            ui.separator();
        }
    });
    let open = || menu_click.or(resp.clicked().then_some(CardClick::Open));
    if inner.width() <= 0.0 || inner.height() <= 0.0 {
        return open();
    }
    let running = app.running_for(card);
    if let Some(r) = running {
        let dot = egui::Rect::from_center_size(
            egui::pos2(
                rect.right() - CARD_PAD / 2.0 - 1.0,
                rect.top() + CARD_PAD / 2.0 + 1.0,
            ),
            egui::Vec2::splat(CARD_PAD),
        );
        ui.interact(
            dot,
            ui.make_persistent_id(("run_dot", card_uuid)),
            egui::Sense::hover(),
        )
        .on_hover_text(running::tooltip(r));
        running::paint_dot(ui, dot.center(), 4.0, r.state);
    }
    let status = match card.target {
        xade_store::CardTarget::Session(id) => app
            .sessions
            .get(&id)
            .map_or(SessionStatus::Closed, crate::app::SessionVm::shown_status),
        xade_store::CardTarget::Multi(mid) => app
            .multi_sessions
            .get(&mid)
            .map_or(SessionStatus::Closed, |vm| {
                vm.aggregate_status(&app.sessions)
            }),
    };
    let title = if card.title.is_empty() {
        if card.multi_id().is_some() {
            t.home_new_multi_session
        } else {
            t.session_untitled
        }
    } else {
        &card.title
    };
    let painter = ui.painter().with_clip_rect(inner);
    let small = egui::TextStyle::Small.resolve(ui.style());
    let line_h = painter
        .layout_no_wrap("Ag".into(), small.clone(), theme::text_muted())
        .size()
        .y;

    // Top-down: title (+ top-right CLI icons), badge row, excerpt; time/status pinned to bottom.
    let cli_providers = card_cli_providers(card);
    let icons_w = if cli_providers.is_empty() {
        0.0
    } else {
        cli_providers.len() as f32 * CLI_ICON_SIZE
            + cli_providers.len().saturating_sub(1) as f32 * CLI_ICON_GAP
            + 6.0
    };
    let title_w = (inner.width() - icons_w).max(20.0);
    let title = clipped_text(
        &painter,
        title,
        egui::TextStyle::Body.resolve(ui.style()),
        ui.visuals().strong_text_color(),
        title_w,
        2,
    );
    let mut y = inner.top();
    painter.galley(egui::pos2(inner.left(), y), title.clone(), theme::text());
    let mut icon_right = inner.right();
    for &pid in cli_providers.iter().rev() {
        let icon_rect = egui::Rect::from_min_size(
            egui::pos2(icon_right - CLI_ICON_SIZE, inner.top()),
            egui::vec2(CLI_ICON_SIZE, CLI_ICON_SIZE),
        );
        if let Some(tex) = crate::chat::conversation::cli_symbol(ui.ctx(), pid) {
            egui::Image::new(&tex).paint_at(ui, icon_rect);
        }
        icon_right -= CLI_ICON_SIZE + CLI_ICON_GAP;
    }
    y += title.size().y.max(CLI_ICON_SIZE) + ROW_GAP;

    let badge_h = line_h + 4.0;
    // Only Xade-origin sessions can be deleted; the button sits in the bottom-right corner.
    let can_delete = card.origin == SessionOrigin::Xade;
    let trash_w = if can_delete { TRASH_SIZE + 4.0 } else { 0.0 };
    let bottom = egui::Rect::from_min_max(
        egui::pos2(inner.left(), (inner.bottom() - line_h).max(inner.top())),
        egui::pos2((inner.right() - trash_w).max(inner.left()), inner.bottom()),
    );
    let badges = egui::Rect::from_min_size(
        egui::pos2(inner.left(), y),
        egui::vec2(inner.width(), badge_h),
    );
    y += badge_h + ROW_GAP;
    let rows = ((bottom.top() - ROW_GAP - y) / line_h).floor();
    if rows >= 1.0 && !excerpt_of(card).trim().is_empty() {
        *excerpt = Some(egui::Rect::from_min_size(
            egui::pos2(inner.left(), y),
            egui::vec2(inner.width(), rows * line_h),
        ));
    }

    let row = |ui: &mut egui::Ui, r: egui::Rect, content: &mut dyn FnMut(&mut egui::Ui)| {
        if r.top() >= inner.bottom() {
            return;
        }
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(r)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.shrink_clip_rect(inner);
                ui.style_mut().interaction.selectable_labels = false;
                content(ui);
            },
        );
    };
    row(ui, badges, &mut |ui| {
        if card.multi_id().is_some() {
            crate::ui::controls::outlined_badge(ui, t.top_multi, theme::accent());
            if let Some(team) = card.team_id.and_then(|id| app.saved_team(id)) {
                let label = crate::ui::clip(&team.name, 18);
                crate::ui::controls::badge(ui, &label, theme::accent());
            }
            ui.label(
                RichText::new(app.workspace_name(card.workspace_id))
                    .small()
                    .color(theme::text_muted()),
            );
            let handles = card
                .members
                .iter()
                .map(|m| format!("@{}", m.handle))
                .collect::<Vec<_>>()
                .join(" \u{00B7} ");
            if !handles.is_empty() {
                ui.add(
                    egui::Label::new(RichText::new(handles).small().color(theme::text()))
                        .truncate(),
                );
            }
        } else {
            origin_badge(ui, card.origin);
            if let Some(status) = card.schedule_status {
                let (label, color) = schedule_badge(status);
                ui.label(RichText::new(icons::SCHEDULE).small().color(color));
                crate::ui::controls::badge(ui, label, color);
            }
            ui.label(
                RichText::new(app.provider_name(card.provider_id))
                    .small()
                    .color(provider_color(card.provider_id)),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(app.workspace_name(card.workspace_id))
                        .small()
                        .color(theme::text_muted()),
                )
                .truncate(),
            );
        }
        if card.archived {
            crate::ui::controls::badge(ui, t.sidebar_archived_badge, theme::text_muted());
        }
    });
    row(ui, bottom, &mut |ui| {
        ui.label(
            RichText::new(relative_time(card.updated_at))
                .small()
                .color(theme::text_muted()),
        );
        if running.is_none() && card.multi_id().is_none() {
            ui.label(running::cache_text(card.updated_at));
        }
        let (text, color) = status_badge(&status);
        ui.label(RichText::new(text).small().color(color));
    });
    if can_delete {
        let trash = egui::Rect::from_min_size(
            egui::pos2(
                inner.right() - TRASH_SIZE,
                inner.bottom() - TRASH_SIZE + 4.0,
            ),
            egui::Vec2::splat(TRASH_SIZE),
        );
        // Added after the card so it takes the click before the tile's open handler.
        let tr = ui.interact(
            trash,
            ui.make_persistent_id(("trash", card_uuid)),
            egui::Sense::click(),
        );
        let (color, tip) = match running {
            Some(r) => (
                theme::text_muted().gamma_multiply(0.4),
                (t.home_running_in)(&r.location),
            ),
            None if tr.hovered() => (theme::danger(), t.home_delete_forever.to_string()),
            None => (theme::text_muted(), t.home_delete_forever.to_string()),
        };
        ui.painter().text(
            trash.center(),
            egui::Align2::CENTER_CENTER,
            icons::TRASH,
            egui::FontId::proportional(crate::settings::config::DEFAULT_FONT_SIZE),
            color,
        );
        let tr = tr.on_hover_text(tip);
        if tr.clicked() {
            return running.is_none().then_some(CardClick::Delete);
        }
    }
    open()
}

/// Draws a card's markdown preview inside `r`.
pub(super) fn card_excerpt(
    ui: &mut egui::Ui,
    cache: &mut CommonMarkCache,
    card: &SessionCard,
    r: egui::Rect,
) {
    // Disabled, so the preview never takes a click or hover from the card; the text is put back
    // to full opacity.
    ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
        ui.shrink_clip_rect(r);
        ui.disable();
        ui.set_opacity(1.0);
        ui.style_mut().override_text_style = Some(egui::TextStyle::Small);
        ui.visuals_mut().override_text_color = Some(theme::text_muted());
        markdown(
            ui,
            cache,
            ("card_md", card.target.uuid()),
            &excerpt_of(card),
        );
    });
}

pub(super) fn status_badge(s: &SessionStatus) -> (&'static str, egui::Color32) {
    let t = &crate::i18n::t().windows;
    match s {
        SessionStatus::Closed => (t.home_status_closed, theme::text_muted()),
        SessionStatus::Starting => (t.home_status_starting, theme::text_muted()),
        SessionStatus::Idle => (t.home_status_idle, theme::ok()),
        SessionStatus::Streaming => (t.home_status_streaming, theme::accent()),
        SessionStatus::NeedsApproval => (t.home_status_needs_approval, theme::warn()),
        SessionStatus::Error(_) => (t.home_status_error, theme::danger()),
    }
}

pub fn relative_time(t: OffsetDateTime) -> String {
    let s = &crate::i18n::t().windows;
    let secs = (OffsetDateTime::now_utc() - t).whole_seconds().max(0);
    match secs {
        0..=59 => s.home_just_now.into(),
        60..=3599 => (s.home_minutes_ago)(secs / 60),
        3600..=86_399 => (s.home_hours_ago)(secs / 3600),
        _ => (s.home_days_ago)(secs / 86_400),
    }
}
