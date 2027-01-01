//! Unit tests of `home`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::app::StubProvider;

fn window(pct: f32, resets_in_secs: Option<i64>, now: OffsetDateTime) -> QuotaWindow {
    QuotaWindow {
        kind: QuotaKind::FiveHour,
        utilization_pct: pct,
        resets_at: resets_in_secs.map(|s| now + time::Duration::seconds(s)),
    }
}

#[test]
fn past_reset_shows_zero_and_no_reset_text() {
    let now = OffsetDateTime::now_utc();
    let past = window(80.0, Some(-60), now);
    assert_eq!(quota_pct(&past, now), 0.0);
    assert_eq!(reset_text(&past, now), None);
    let future = window(80.0, Some(5400), now);
    assert_eq!(quota_pct(&future, now), 80.0);
    assert_eq!(
        reset_text(&future, now).as_deref(),
        Some("Resets in 1h 30m")
    );
    assert_eq!(reset_text(&window(10.0, None, now), now), None);
}

#[test]
fn quota_groups_give_way_to_the_toggle_and_cap_at_the_providers() {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let slot = |groups| {
        let mut width = 0.0;
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            width = quota_slot_width(ui, groups);
        });
        out.drop_without_applying_deltas();
        width
    };
    let one = slot(1);
    assert_eq!(quota_groups_that_fit(200.0, 190.0, &[one, one]), 0);
    assert_eq!(
        quota_groups_that_fit(190.0 + 24.0 + one, 190.0, &[one, one]),
        1
    );
    assert_eq!(quota_groups_that_fit(2000.0, 190.0, &[one, one]), 2);
    assert_eq!(quota_groups_that_fit(2000.0, 190.0, &[]), 0);
    // Wider glyphs (several model groups) take their own room.
    let two = slot(2);
    assert!(two > one && two < 2.0 * one);
    assert_eq!(
        quota_groups_that_fit(190.0 + 24.0 + two, 190.0, &[two, one]),
        1
    );
}

#[test]
fn a_providers_quota_joins_its_events_and_its_answered_groups() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-ui-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    let now = OffsetDateTime::now_utc();
    app.quota = vec![(ProviderId::Claude, window(10.0, None, now))];
    let group = QuotaGroup {
        name: "Gemini".into(),
        windows: vec![window(30.0, None, now)],
    };
    app.on_msg(crate::app::UiMsg::ProviderQuota(
        ProviderId::Antigravity,
        Ok(vec![group.clone()]),
    ));
    assert_eq!(quota_groups(&app, ProviderId::Claude).len(), 1);
    assert_eq!(quota_groups(&app, ProviderId::Claude)[0].name, "");
    assert_eq!(quota_groups(&app, ProviderId::Antigravity), vec![group]);
    // A failed ask keeps what was shown.
    app.on_msg(crate::app::UiMsg::ProviderQuota(
        ProviderId::Antigravity,
        Err(xade_core::ProviderError::NotLoggedIn),
    ));
    assert_eq!(quota_groups(&app, ProviderId::Antigravity).len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `(text rects, frame rects)` the top bar draws at window width `width`.
fn top_bar_rects(width: f32, two: bool) -> (Vec<egui::Rect>, Vec<egui::Rect>) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-ui-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    if two {
        app.providers
            .push(std::sync::Arc::new(StubProvider::antigravity()));
    }
    let now = OffsetDateTime::now_utc();
    app.quota = vec![
        (ProviderId::Claude, window(80.0, Some(5400), now)),
        (
            ProviderId::Claude,
            QuotaWindow {
                kind: QuotaKind::SevenDay,
                ..window(20.0, Some(90_000), now)
            },
        ),
    ];
    if two {
        // Two model groups: the widest glyph the top bar draws.
        let group = |name: &str| QuotaGroup {
            name: name.into(),
            windows: vec![window(30.0, Some(5400), now)],
        };
        app.provider_quota.insert(
            ProviderId::Antigravity,
            vec![group("Gemini Models"), group("Claude and GPT models")],
        );
    }
    let input = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(width, 760.0),
        )),
        ..Default::default()
    };
    // The extra passes settle sizes that depend on the previous frame.
    for _ in 0..2 {
        ctx.run_ui(input(), |ui| top_bar(&mut app, ui))
            .textures_delta
            .clear();
    }
    let mut out = ctx.run_ui(input(), |ui| top_bar(&mut app, ui));
    out.textures_delta.clear();
    let _ = std::fs::remove_dir_all(&dir);
    let (mut texts, mut frames) = (Vec::new(), Vec::new());
    fn collect(shape: &egui::Shape, width: f32, t: &mut Vec<egui::Rect>, f: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Text(s) => t.push(s.galley.rect.translate(s.pos.to_vec2())),
            // The bar's own background spans the window; widget frames never do.
            egui::Shape::Rect(r) if r.rect.width() < width * 0.9 => f.push(r.rect),
            egui::Shape::Vec(v) => v.iter().for_each(|s| collect(s, width, t, f)),
            _ => {}
        }
    }
    for c in &out.shapes {
        collect(&c.shape, width, &mut texts, &mut frames);
    }
    (texts, frames)
}

fn assert_no_overlaps(width: f32, two: bool) {
    let (texts, frames) = top_bar_rects(width, two);
    assert!(texts.len() > 8, "top bar drew {} texts", texts.len());
    for (i, a) in texts.iter().enumerate() {
        assert!(a.max.x <= width, "text {a:?} leaves the window at {width}");
        for b in &texts[i + 1..] {
            let o = a.intersect(*b);
            assert!(
                o.width() < 0.5 || o.height() < 0.5,
                "text overlap {a:?} / {b:?} at width {width}"
            );
        }
    }
    // Frames may nest (a bar inside its track) but never partly cover one another.
    for (i, a) in frames.iter().enumerate() {
        for b in &frames[i + 1..] {
            let o = a.intersect(*b);
            let nested = a.contains_rect(*b) || b.contains_rect(*a);
            assert!(
                nested || o.width() < 0.5 || o.height() < 0.5,
                "frame overlap {a:?} / {b:?} at width {width}"
            );
        }
    }
}

#[test]
fn top_bar_has_no_overlaps_from_min_window_width_up() {
    for width in [crate::MIN_WINDOW_SIZE[0], 1400.0, 1600.0, 2000.0, 3000.0] {
        assert_no_overlaps(width, false);
        assert_no_overlaps(width, true);
    }
}

#[test]
fn quota_chips_show_the_session_percentage_and_skip_providers_without_groups() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-ui-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    let now = OffsetDateTime::now_utc();
    app.quota = vec![(ProviderId::Claude, window(42.0, None, now))];
    app.providers
        .push(std::sync::Arc::new(StubProvider::opencode()));
    assert!(quota_groups(&app, ProviderId::OpenCode).is_empty());

    let glyph_width = |groups: usize| {
        let mut width = 0.0;
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            width = quota_glyph_width(ui, groups);
        });
        out.drop_without_applying_deltas();
        width
    };
    let width1 = glyph_width(1);

    // The chip draws its 5h percentage text and its `bg_button` pill.
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 60.0));
    let groups = quota_groups(&app, ProviderId::Claude);
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| {
            quota_group(ui, ProviderId::Claude, "Claude", &groups);
        },
    );
    out.textures_delta.clear();
    let mut texts = Vec::new();
    let mut chips = Vec::new();
    fn walk(s: &egui::Shape, t: &mut Vec<String>, chips: &mut Vec<egui::Rect>) {
        match s {
            egui::Shape::Text(x) => t.push(x.galley.text().to_string()),
            egui::Shape::Rect(r) if r.fill == theme::bg_button() => chips.push(r.rect),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, t, chips)),
            _ => {}
        }
    }
    out.shapes
        .iter()
        .for_each(|c| walk(&c.shape, &mut texts, &mut chips));
    assert!(texts.iter().any(|t| t == "42%"), "{texts:?}");
    assert!(
        chips.iter().any(|r| (r.width() - width1).abs() < 0.5),
        "no quota chip at {width1} wide: {chips:?}"
    );

    // A missing 5h window leaves its percentage out but keeps the reserved width.
    let weekly_only = [QuotaGroup {
        name: String::new(),
        windows: vec![QuotaWindow {
            kind: QuotaKind::SevenDay,
            ..window(30.0, None, now)
        }],
    }];
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| {
            quota_group(ui, ProviderId::Claude, "Claude", &weekly_only);
        },
    );
    out.textures_delta.clear();
    let (mut texts, mut chips) = (Vec::new(), Vec::new());
    out.shapes
        .iter()
        .for_each(|c| walk(&c.shape, &mut texts, &mut chips));
    assert!(!texts.iter().any(|t| t.ends_with('%')), "{texts:?}");
    assert!(
        chips.iter().any(|r| (r.width() - width1).abs() < 0.5),
        "missing 5h still reserves the chip width: {chips:?}"
    );

    // A provider with no groups is hidden from the top bar: still one quota-sized chip.
    let quota_chips = |app: &mut App, ctx: &egui::Context| -> usize {
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 760.0),
            )),
            ..Default::default()
        };
        for _ in 0..2 {
            ctx.run_ui(input(), |ui| top_bar(app, ui))
                .textures_delta
                .clear();
        }
        let mut out = ctx.run_ui(input(), |ui| top_bar(app, ui));
        out.textures_delta.clear();
        let mut chips = 0;
        fn walk(s: &egui::Shape, chips: &mut usize, width1: f32) {
            match s {
                egui::Shape::Rect(r)
                    if r.fill == theme::bg_button() && (r.rect.width() - width1).abs() < 0.5 =>
                {
                    *chips += 1;
                }
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, chips, width1)),
                _ => {}
            }
        }
        out.shapes
            .iter()
            .for_each(|c| walk(&c.shape, &mut chips, width1));
        chips
    };
    assert_eq!(
        quota_chips(&mut app, &ctx),
        1,
        "OpenCode had no quota groups"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn solo_and_team_are_buttons_of_their_own_on_the_left() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut app, ctx, dir) = home_app(&rt, true);
    let input = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 760.0),
        )),
        ..Default::default()
    };
    for _ in 0..2 {
        ctx.run_ui(input(), |ui| top_bar(&mut app, ui))
            .textures_delta
            .clear();
    }
    let mut out = ctx.run_ui(input(), |ui| top_bar(&mut app, ui));
    out.textures_delta.clear();
    let (mut texts, mut frames) = (Vec::new(), Vec::new());
    fn walk(shape: &egui::Shape, t: &mut Vec<(String, egui::Rect)>, f: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Text(s) => t.push((
                s.galley.text().to_string(),
                s.galley.rect.translate(s.pos.to_vec2()),
            )),
            egui::Shape::Rect(r) if r.rect.width() < 1600.0 * 0.9 => f.push(r.rect),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, t, f)),
            _ => {}
        }
    }
    out.shapes
        .iter()
        .for_each(|c| walk(&c.shape, &mut texts, &mut frames));
    let find = |needle: &str| {
        texts
            .iter()
            .find(|(t, _)| t.contains(needle))
            .map(|(_, r)| *r)
            .unwrap_or_else(|| panic!("missing {needle:?} in {texts:?}"))
    };
    let provider = find("opus");
    let multi = find(icons::MULTI);
    let pencils = texts
        .iter()
        .filter(|(t, _)| t.contains(icons::NEW_SESSION))
        .count();
    assert_eq!(
        pencils, 2,
        "both buttons say they start something: {texts:?}"
    );
    let terminal = find(icons::TERMINAL);
    let search = find(icons::SEARCH);
    let home = find(crate::i18n::EN.windows.top_home);
    assert!(provider.right() < multi.left(), "{provider:?} vs {multi:?}");
    assert!(multi.right() < terminal.left(), "{multi:?} vs {terminal:?}");
    assert!(
        terminal.right() < search.left(),
        "{terminal:?} vs {search:?}"
    );
    assert!(search.right() < home.left(), "{search:?} vs {home:?}");
    let share = |a: egui::Rect, b: egui::Rect| {
        let both = |f: &egui::Rect| f.contains_rect(a) && f.contains_rect(b);
        frames.iter().any(both)
    };
    assert!(share(terminal, search), "the icons share a pill");
    for (a, b) in [(provider, multi), (provider, terminal), (multi, terminal)] {
        assert!(
            !share(a, b),
            "in one box a start button looks like a pressed switch: {frames:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn clicking_the_session_search_opens_home_ready_to_type() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut app, ctx, dir) = home_app(&rt, false);
    app.view = View::Workspace;
    let mut button = egui::Rect::NOTHING;
    let mut frame = |app: &mut App, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 760.0),
            )),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            top_bar(app, ui);
            if app.view == View::Home {
                egui::CentralPanel::default().show(ui, |ui| origin_filter(app, ui));
            }
        });
        out.textures_delta.clear();
        for clipped in &out.shapes {
            if let egui::Shape::Text(t) = &clipped.shape {
                if t.galley.text() == icons::SEARCH {
                    button = t.galley.rect.translate(t.pos.to_vec2());
                }
            }
        }
        button.center()
    };
    frame(&mut app, vec![]);
    frame(&mut app, vec![]);
    let pos = frame(&mut app, vec![]);
    frame(&mut app, vec![egui::Event::PointerMoved(pos)]);
    assert!(app.view == View::Workspace, "hovering changes nothing");
    for pressed in [true, false] {
        let click = egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, vec![click]);
    }
    assert!(app.view == View::Home);
    frame(&mut app, vec![]);
    assert!(!app.home.focus_search);
    frame(&mut app, vec![egui::Event::Text("ab".into())]);
    assert_eq!(app.home.search, "ab");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn search_sessions_shortcut_switches_to_home_and_focuses_search() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut app, ctx, dir) = home_app(&rt, false);
    app.view = View::Workspace;
    app.run_action(Action::SearchSessions);
    assert!(app.view == View::Home);
    assert!(app.home.focus_search);
    let frame = |events: Vec<egui::Event>| egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 760.0),
        )),
        events,
        ..Default::default()
    };
    ctx.run_ui(frame(Vec::new()), |ui| origin_filter(&mut app, ui))
        .textures_delta
        .clear();
    assert!(!app.home.focus_search);
    ctx.run_ui(frame(vec![egui::Event::Text("abc".into())]), |ui| {
        origin_filter(&mut app, ui)
    })
    .textures_delta
    .clear();
    assert_eq!(app.home.search, "abc");
    let _ = std::fs::remove_dir_all(&dir);
}

fn test_card(provider_session_id: Option<&str>, age_secs: i64) -> SessionCard {
    SessionCard {
        target: xade_store::CardTarget::Session(xade_core::SessionId::new()),
        workspace_id: xade_core::WorkspaceId::new(),
        title: "t".into(),
        preview_snippet: String::new(),
        excerpt: None,
        origin: SessionOrigin::default(),
        updated_at: OffsetDateTime::now_utc() - time::Duration::seconds(age_secs),
        model_id: String::new(),
        provider_session_id: provider_session_id.map(Into::into),
        provider_id: ProviderId::Claude,
        members: Vec::new(),
        team_id: None,
        schedule_status: None,
        archived: false,
    }
}

/// Draws `card` the way `grid` does: the card, then its excerpt.
fn draw_card(
    app: &App,
    cache: &mut CommonMarkCache,
    ui: &mut egui::Ui,
    card: &SessionCard,
    rect: egui::Rect,
) -> Option<CardClick> {
    let mut excerpt = None;
    let click = card_ui(app, ui, card, rect, &mut excerpt);
    if let Some(r) = excerpt {
        card_excerpt(ui, cache, card, r);
    }
    click
}

/// `(texts, circle count)` drawn for `card` by a headless frame.
fn render_card(app: &App, ctx: &egui::Context, card: &SessionCard) -> (Vec<String>, usize) {
    let input = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, 600.0),
        )),
        ..Default::default()
    };
    let rect = egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(300.0, 180.0));
    let mut cache = CommonMarkCache::default();
    let mut out = ctx.run_ui(input(), |ui| {
        draw_card(app, &mut cache, ui, card, rect);
    });
    out.textures_delta.clear();
    let (mut texts, mut circles) = (Vec::new(), 0);
    fn walk(s: &egui::Shape, t: &mut Vec<String>, c: &mut usize) {
        match s {
            egui::Shape::Text(x) => t.push(x.galley.text().to_string()),
            egui::Shape::Circle(_) => *c += 1,
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, t, c)),
            _ => {}
        }
    }
    for c in &out.shapes {
        walk(&c.shape, &mut texts, &mut circles);
    }
    (texts, circles)
}

/// An idle session whose background agents still run shows as streaming on its card.
#[test]
fn a_card_shows_streaming_while_background_agents_run() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-card-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    let card = test_card(None, 60);
    let xade_store::CardTarget::Session(id) = card.target else {
        unreachable!()
    };
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session.id = id;
    vm.status = SessionStatus::Idle;
    vm.background = 1;
    app.sessions.insert(id, vm);
    let t = &crate::i18n::t().windows;
    let (texts, _) = render_card(&app, &ctx, &card);
    assert!(
        texts.iter().any(|s| s == t.home_status_streaming),
        "{texts:?}"
    );

    app.sessions.get_mut(&id).unwrap().background = 0;
    let (texts, _) = render_card(&app, &ctx, &card);
    assert!(texts.iter().any(|s| s == t.home_status_idle), "{texts:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_scheduled_card_shows_its_status_and_hides_the_status_tag() {
    use xade_core::ScheduleStatus;
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-card-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    let mut card = test_card(None, 60);
    card.schedule_status = Some(ScheduleStatus::Blocked);
    card.preview_snippet = "Could not log in.\n\n<schedule_status>blocked</schedule_status>".into();
    render_card(&app, &ctx, &card);
    let (texts, _) = render_card(&app, &ctx, &card);
    let all = texts.join("|");
    assert!(all.contains("Blocked"), "{all}");
    assert!(all.contains(crate::ui::icons::SCHEDULE), "{all}");
    assert!(all.contains("Could not log in."), "{all}");
    assert!(!all.contains("schedule_status"), "{all}");

    // An ordinary card has neither.
    card.schedule_status = None;
    let (texts, _) = render_card(&app, &ctx, &card);
    assert!(!texts.join("|").contains(crate::ui::icons::SCHEDULE));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn card_preview_renders_markdown() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-card-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    let mut card = test_card(None, 60);
    card.preview_snippet = "Some **bold** and `code`\n\n- item one".into();
    // The second frame lays out what the first only measured.
    render_card(&app, &ctx, &card);
    let (texts, _) = render_card(&app, &ctx, &card);
    let _ = std::fs::remove_dir_all(&dir);
    let all = texts.join("|");
    assert!(all.contains("bold") && all.contains("item one"), "{all}");
    assert!(
        !all.contains("**") && !all.contains('`'),
        "raw markdown: {all}"
    );
}

#[test]
fn card_shows_cache_label_or_running_dot() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-card-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    let idle = test_card(Some("p-idle"), 10 * 60);
    let busy = test_card(Some("p-busy"), 10 * 60);
    let plain = test_card(Some("p-none"), 10 * 60);
    let old = test_card(None, 2 * 3600);
    for (id, state) in [
        ("p-idle", xade_core::RunState::Idle),
        ("p-busy", xade_core::RunState::Busy),
    ] {
        app.running.insert(
            id.into(),
            xade_core::RunningSession {
                provider_session_id: id.into(),
                state,
                location: "VS Code".into(),
                pid: 1,
            },
        );
    }
    let has = |t: &[String], s: &str| t.iter().any(|x| x.contains(s));

    let (texts, circles) = render_card(&app, &ctx, &plain);
    assert!(has(&texts, "Cache \u{b7} 50m left"), "{texts:?}");
    assert_eq!(circles, 0);
    let (texts, circles) = render_card(&app, &ctx, &old);
    assert!(has(&texts, "Expired") && circles == 0, "{texts:?}");
    for card in [&idle, &busy] {
        let (texts, circles) = render_card(&app, &ctx, card);
        assert_eq!(circles, 1);
        assert!(!has(&texts, "Cache"), "{texts:?}");
    }
    assert_eq!(
        running::tooltip(&app.running["p-busy"]),
        "Running in VS Code \u{b7} busy"
    );

    // Confirm before opening a session running elsewhere; open directly otherwise.
    app.request_open(&plain, false);
    assert!(app.pending_open.is_none());
    app.request_open(&idle, true);
    let p = app.pending_open.take().unwrap();
    assert_eq!(
        (p.id, p.location.as_str(), p.background),
        (idle.session_id().unwrap(), "VS Code", true)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Runs headless frames over one card with `events` on the last one; returns the click
/// and the rect of every text drawn.
fn click_card(
    app: &App,
    ctx: &egui::Context,
    card: &SessionCard,
    at: Option<egui::Pos2>,
) -> (Option<CardClick>, Vec<(String, egui::Rect)>) {
    let rect = egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(300.0, 180.0));
    let mut cache = CommonMarkCache::default();
    let mut frame = |events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            events,
            ..Default::default()
        };
        let mut click = None;
        let mut out = ctx.run_ui(input, |ui| {
            click = draw_card(app, &mut cache, ui, card, rect)
        });
        out.textures_delta.clear();
        let mut texts = Vec::new();
        fn walk(s: &egui::Shape, t: &mut Vec<(String, egui::Rect)>) {
            match s {
                egui::Shape::Text(x) => {
                    t.push((x.galley.text().to_string(), x.visual_bounding_rect()))
                }
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, t)),
                _ => {}
            }
        }
        out.shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
        (click, texts)
    };
    let Some(pos) = at else { return frame(vec![]) };
    frame(vec![egui::Event::PointerMoved(pos)]);
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(vec![button(true)]);
    frame(vec![button(false)])
}

#[test]
fn trash_sits_bottom_right_only_on_xade_cards_and_does_not_open_the_session() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-trash-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    let card_rect = egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(300.0, 180.0));
    let trash_of = |texts: &[(String, egui::Rect)]| {
        texts
            .iter()
            .find(|(t, _)| t == icons::TRASH)
            .map(|(_, r)| *r)
    };

    let mut xade = test_card(Some("p-x"), 60);
    xade.origin = SessionOrigin::Xade;
    click_card(&app, &ctx, &xade, None);
    let (_, texts) = click_card(&app, &ctx, &xade, None);
    let trash = trash_of(&texts).expect("trash icon drawn");
    let c = trash.center();
    assert!(
        c.x > card_rect.center().x && c.y > card_rect.center().y,
        "{trash:?} not bottom-right of {card_rect:?}"
    );
    assert!(card_rect.right() - trash.right() < 20.0 && card_rect.bottom() - trash.bottom() < 20.0);

    // Clicking it asks for confirmation and neither opens the session nor sends a command.
    let (click, _) = click_card(&app, &ctx, &xade, Some(c));
    assert_eq!(click, Some(CardClick::Delete));
    app.request_delete(&xade);
    assert_eq!(
        app.pending_delete.as_ref().map(|p| p.target),
        xade.session_id()
            .map(crate::app::dialogs::delete::PendingDeleteTarget::Session)
    );
    assert!(app.layout.is_empty() && cmds.try_recv().is_err());
    // A click elsewhere on the card still opens it.
    let (click, _) = click_card(&app, &ctx, &xade, Some(card_rect.center()));
    assert_eq!(click, Some(CardClick::Open));

    // Running elsewhere: the button is inert.
    app.running.insert(
        "p-x".into(),
        xade_core::RunningSession {
            provider_session_id: "p-x".into(),
            state: xade_core::RunState::Idle,
            location: "VS Code".into(),
            pid: 1,
        },
    );
    let (click, texts) = click_card(&app, &ctx, &xade, Some(c));
    assert!(trash_of(&texts).is_some());
    assert_eq!(click, None);

    // Claude Code cards have no trash at all.
    let mut cc = test_card(Some("p-cc"), 60);
    cc.origin = SessionOrigin::ClaudeCode;
    let (_, texts) = click_card(&app, &ctx, &cc, None);
    assert!(trash_of(&texts).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every text a headless frame of `draw` paints, in order.
fn painted(
    app: &mut App,
    ctx: &egui::Context,
    mut draw: impl FnMut(&mut App, &mut egui::Ui),
) -> Vec<String> {
    let input = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1400.0, 760.0),
        )),
        ..Default::default()
    };
    // The extra passes settle sizes that depend on the previous frame.
    ctx.run_ui(input(), |ui| draw(app, ui))
        .textures_delta
        .clear();
    let mut out = ctx.run_ui(input(), |ui| draw(app, ui));
    out.textures_delta.clear();
    fn walk(s: &egui::Shape, t: &mut Vec<String>) {
        match s {
            egui::Shape::Text(x) => t.push(x.galley.text().to_string()),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, t)),
            _ => {}
        }
    }
    let mut texts = Vec::new();
    out.shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
    texts
}

fn home_app(rt: &tokio::runtime::Runtime, two: bool) -> (App, egui::Context, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("xade-home-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    if two {
        app.providers
            .push(std::sync::Arc::new(StubProvider::antigravity()));
    }
    (app, ctx, dir)
}

#[test]
fn the_solo_button_names_the_model_it_starts() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let bar = |app: &mut App, ctx: &egui::Context| {
        painted(app, ctx, |app, ui| {
            solo_button(app, ui, 24.0, 400.0);
        })
        .join(" ")
    };
    let (mut app, ctx, dir) = home_app(&rt, false);
    let long = "m".repeat(40);
    let stub = StubProvider::antigravity().with_models(&["first", "picked", &long]);
    app.providers.push(std::sync::Arc::new(stub));
    let agy = ProviderId::Antigravity;
    let default = xade_core::Effort::Default;
    app.pick_solo((agy, "picked".into(), default));
    let text = bar(&mut app, &ctx);
    assert!(
        text.contains("picked") && text.contains(icons::EXPANDED),
        "{text}"
    );
    // What was stored never replaces a choice made since.
    app.on_msg(crate::app::UiMsg::LastModels(vec![(
        agy,
        "first".into(),
        default,
    )]));
    assert!(bar(&mut app, &ctx).contains("picked"));
    // A long name is cut to its most characters.
    app.pick_solo((agy, long, default));
    let text = bar(&mut app, &ctx);
    assert!(
        text.contains(&format!("{}\u{2026}", "m".repeat(24))),
        "{text}"
    );
    // A model the CLI no longer offers gives way to its default.
    app.pick_solo((agy, "retired".into(), default));
    let text = bar(&mut app, &ctx);
    assert!(
        text.contains("first") && !text.contains("retired"),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_disabled_menu_row_says_so_and_ignores_clicks() {
    use egui_kittest::kittest::{NodeT as _, Queryable as _};
    let mut h = egui_kittest::Harness::new_ui_state(
        |ui, clicked: &mut bool| {
            let team = saved_team("Crew", ProviderId::Claude);
            *clicked |= crate::agents::teams::team_menu_row(ui, &team, false, false);
        },
        false,
    );
    h.run();
    let row = h.get_by_role(egui::Role::Button);
    assert!(row.accesskit_node().is_disabled());
    row.click();
    h.run();
    assert!(!h.state());
}

fn saved_team(name: &str, provider_id: ProviderId) -> xade_core::SavedTeam {
    xade_core::SavedTeam {
        id: xade_core::TeamId::new(),
        name: name.into(),
        members: vec![xade_core::SavedTeamMember {
            provider_id,
            model_id: String::new(),
            effort: xade_core::Effort::Default,
            name: String::new(),
            lead: false,
            role: String::new(),
        }],
        style: None,
        builders_use_worktrees: false,
        bare_handles: true,
    }
}

#[test]
fn the_team_button_offers_the_team_last_used_in_the_workspace() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut app, ctx, dir) = home_app(&rt, false);
    let (here, there) = (WorkspaceId::new(), WorkspaceId::new());
    let name = |app: &App, ws| app.next_team(Some(ws)).map(|t| t.name.clone());
    let text = |app: &mut App| painted(app, &ctx, top_bar).join(" ");
    assert_eq!(name(&app, here), None);
    assert!(text(&mut app).contains("New team"));

    let mut empty = saved_team("Empty", ProviderId::Claude);
    empty.members.clear();
    let (a, b) = (
        saved_team("Alpha", ProviderId::Claude),
        saved_team("Beta", ProviderId::Claude),
    );
    app.saved_teams = vec![empty, a.clone(), b.clone()];
    assert_eq!(name(&app, here).as_deref(), Some("Alpha"), "first usable");
    app.note_team_used(there, Some(b.id));
    assert_eq!(name(&app, here).as_deref(), Some("Beta"), "used elsewhere");
    app.note_team_used(here, Some(a.id));
    app.note_team_used(there, Some(b.id));
    assert_eq!(name(&app, here).as_deref(), Some("Alpha"), "used here");
    // A one-off changes nothing.
    app.note_team_used(here, None);
    app.home.scope = Some(here);
    assert!(text(&mut app).contains("Alpha"));
    // A deleted team gives way to the next one.
    app.saved_teams.retain(|t| t.id != a.id);
    assert_eq!(name(&app, here).as_deref(), Some("Beta"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_team_starts_at_once_unless_a_member_cannot_run() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut app, _ctx, dir) = home_app(&rt, false);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    let ws = WorkspaceId::new();
    app.home.workspaces = vec![Workspace {
        id: ws,
        root_path: dir.clone(),
        display_name: "repo".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    }];
    app.home.scope = Some(ws);
    let mut ready = saved_team("Ready", ProviderId::Claude);
    ready.members[0].model_id = app
        .provider_models(ProviderId::Claude)
        .first()
        .map(|m| m.id.clone())
        .unwrap_or_default();
    let broken = saved_team("Broken", ProviderId::Codex);
    app.saved_teams = vec![broken.clone(), ready.clone()];
    let mut created = || {
        std::iter::from_fn(|| rx.try_recv().ok()).find_map(|cmd| match cmd {
            xade_runtime::ManagerCmd::CreateMulti { team_id, .. } => team_id,
            _ => None,
        })
    };

    app.start_saved_team(ready.id);
    assert_eq!(created(), Some(ready.id));
    assert!(app.multi_create.is_none());

    app.start_saved_team(broken.id);
    assert_eq!(created(), None, "a broken team must not start");
    let draft = app.multi_create.take().expect("the dialog to fix it");
    assert_eq!(draft.team, Some(broken.id));

    // The shortcut starts the remembered team, and opens the dialog with none saved.
    app.note_team_used(ws, Some(ready.id));
    app.run_action(Action::NewMultiSession);
    assert_eq!(created(), Some(ready.id));
    app.saved_teams.clear();
    app.run_action(Action::NewMultiSession);
    assert_eq!(created(), None);
    assert!(app.multi_create.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_menu_items_open_the_status_dialog_and_the_setup_guide() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut app, ctx, dir) = home_app(&rt, false);
    let run = |app: &mut App, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 760.0),
            )),
            events,
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| app_menu(app, ui));
        let mut rects = Vec::new();
        fn walk(s: &egui::Shape, v: &mut Vec<(String, egui::Rect)>) {
            match s {
                egui::Shape::Text(t) => v.push((
                    t.galley.text().to_string(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                egui::Shape::Vec(l) => l.iter().for_each(|s| walk(s, v)),
                _ => {}
            }
        }
        out.shapes.iter().for_each(|c| walk(&c.shape, &mut rects));
        out.drop_without_applying_deltas();
        rects
    };
    let click = |at: egui::Pos2| {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        vec![egui::Event::PointerMoved(at), button(true), button(false)]
    };
    let find = |texts: &[(String, egui::Rect)], needle: &str| {
        texts
            .iter()
            .find(|(t, _)| t.contains(needle))
            .map(|(_, r)| r.center())
    };
    let texts = run(&mut app, vec![]);
    let menu = find(&texts, icons::MENU).unwrap();
    run(&mut app, click(menu));
    run(&mut app, vec![]);
    let texts = run(&mut app, vec![]);
    let item = find(&texts, "Status").expect("menu item drawn");
    run(&mut app, click(item));
    assert!(app.status_open);

    // The click on Status may leave the menu open; open it only when it closed.
    run(&mut app, vec![]);
    if find(&run(&mut app, vec![]), "Setup guide").is_none() {
        run(&mut app, click(menu));
        run(&mut app, vec![]);
    }
    let texts = run(&mut app, vec![]);
    let item = find(&texts, "Setup guide").expect("menu item drawn");
    run(&mut app, click(item));
    assert!(app.guide.is_some() && app.view == View::Workspace);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_banner_shows_only_when_no_provider_is_usable_and_hides_a_missing_one() {
    use xade_core::{ProviderError, ProviderId};
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut app, ctx, dir) = home_app(&rt, true);
    let banners = |app: &mut App, ctx: &egui::Context| -> Vec<String> {
        painted(app, ctx, grid)
            .into_iter()
            .filter(|t| t.contains("is not available"))
            .collect()
    };
    assert!(banners(&mut app, &ctx).is_empty());
    // One provider signed out is fine while another works: no banner on Home.
    app.home
        .preflight
        .insert(ProviderId::Antigravity, Err(ProviderError::NotLoggedIn));
    assert!(banners(&mut app, &ctx).is_empty());
    // None usable: each installed provider gets its banner.
    app.home
        .preflight
        .insert(ProviderId::Claude, Err(ProviderError::NotLoggedIn));
    assert_eq!(banners(&mut app, &ctx).len(), 2);
    let texts = painted(&mut app, &ctx, grid);
    assert!(
        texts.iter().any(|t| t.ends_with("Setup guide")),
        "{texts:?}"
    );
    // Not installed hides Antigravity: only the installed failing provider shows.
    app.home
        .preflight
        .insert(ProviderId::Antigravity, Err(ProviderError::NotInstalled));
    assert_eq!(
        banners(&mut app, &ctx),
        vec!["Claude is not available: provider CLI is not logged in"]
    );
    // While another provider is still checking, a missing Claude never draws an error banner.
    app.home
        .preflight
        .insert(ProviderId::Claude, Err(ProviderError::NotInstalled));
    app.home.pending.insert(ProviderId::Antigravity);
    let pending_texts = painted(&mut app, &ctx, grid);
    assert!(
        !pending_texts
            .iter()
            .any(|t| t.contains("is not available") || t.contains("No coding agent CLI")),
        "no error banner while a provider is still checking: {pending_texts:?}"
    );
    // When every provider finished as NotInstalled, show a neutral banner (never Claude).
    app.home.pending.clear();
    let none_texts = painted(&mut app, &ctx, grid);
    assert!(
        none_texts
            .iter()
            .any(|t| t.contains("No coding agent CLI is installed")),
        "{none_texts:?}"
    );
    assert!(
        !none_texts.iter().any(|t| t.contains("is not available")),
        "must not show a provider-specific error when no CLI is installed: {none_texts:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_card_names_its_own_provider() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (app, ctx, dir) = home_app(&rt, true);
    let mut agy = test_card(None, 60);
    agy.provider_id = ProviderId::Antigravity;
    let claude = test_card(None, 60);
    for card in [&agy, &claude] {
        render_card(&app, &ctx, card);
    }
    let (agy_texts, _) = render_card(&app, &ctx, &agy);
    let (claude_texts, _) = render_card(&app, &ctx, &claude);
    assert!(
        agy_texts.iter().any(|t| t == "Antigravity"),
        "{agy_texts:?}"
    );
    assert!(!agy_texts.iter().any(|t| t == "Claude"));
    assert!(
        claude_texts.iter().any(|t| t == "Claude"),
        "{claude_texts:?}"
    );
    assert_ne!(
        provider_color(ProviderId::Claude),
        provider_color(ProviderId::Antigravity)
    );
    assert_eq!(
        provider_color(ProviderId::Antigravity),
        theme::text_muted(),
        "no theme colour of its own"
    );
    assert_eq!(
        provider_color(ProviderId::Codex),
        theme::text_muted(),
        "no theme colour of its own"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tiles_fill_the_area_exactly_at_any_size() {
    for (w, h) in [(700.0, 400.0), (1000.0, 640.0), (2400.0, 1200.0)] {
        let area = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(w, h));
        let tiles: Vec<_> = tile_rects(area).collect();
        assert_eq!(tiles.len(), PAGE_SIZE as usize);
        assert_eq!(tiles[0].min, area.min);
        assert!((tiles[8].max - area.max).length() < 0.01);
        assert!(tiles
            .iter()
            .all(|t| (t.width() - tiles[0].width()).abs() < 0.01));
        assert!(tiles.windows(2).all(|p| !p[0].intersects(p[1])));
    }
}

#[test]
fn only_the_focused_file_is_marked_in_the_sidebar() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-marked-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    app.view = View::Workspace;
    let (a, b) = (dir.join("a.rs"), dir.join("b.rs"));
    app.open_path(a.clone());
    app.open_path(b.clone());
    assert_eq!(focused_file(&app), Some(b));
    app.open_path(a.clone());
    assert_eq!(focused_file(&app), Some(a.clone()));
    // Switching to Home clears the sidebar mark even while the editor remains focused.
    app.view = View::Home;
    assert_eq!(focused_file(&app), None);
    app.view = View::Workspace;
    assert_eq!(focused_file(&app), Some(a));
    // A focused chat window selects no file, however many are open.
    app.layout
        .add_tab(WindowKind::Session(xade_core::SessionId::new()));
    assert_eq!(focused_file(&app), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_selected_workspace_is_highlighted_as_wide_as_the_files() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-side-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join("proj")).unwrap();
    std::fs::write(dir.join("proj/a.rs"), "").unwrap();
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    let root = dir.join("proj");
    let id = WorkspaceId::new();
    app.tree.toggle(&root);
    app.tree.loaded(&root, file_tree::read_listing(&root));
    app.home.scope = Some(id);
    app.home.sidebar_tab = SidebarTab::Files;
    app.view = View::Workspace;
    app.open_path(root.join("a.rs"));
    for name in ["proj", &"a very long workspace name ".repeat(6)] {
        app.home.workspaces = vec![Workspace {
            id,
            root_path: root.clone(),
            display_name: name.into(),
            last_opened_at: OffsetDateTime::now_utc(),
            is_open: true,
        }];
        let (mut fills, mut texts) = (Vec::new(), Vec::new());
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 600.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                sidebar(&mut app, ui);
            });
            out.textures_delta.clear();
            fills.clear();
            texts.clear();
            for clipped in &out.shapes {
                match &clipped.shape {
                    egui::Shape::Rect(r) if r.fill == theme::bg_row_selected() => {
                        fills.push(r.rect);
                    }
                    egui::Shape::Text(t) => texts.push((
                        t.galley.text().to_string(),
                        t.galley.rect.translate(t.pos.to_vec2()),
                    )),
                    _ => {}
                }
            }
        }
        let [workspace, file] = fills[..] else {
            panic!("the workspace and its open file are not both marked: {fills:?}");
        };
        assert_eq!(workspace.x_range(), file.x_range(), "{name}");
        let label = texts.iter().find(|(t, _)| t.contains(&name[..4])).unwrap();
        assert!(
            label.1.left() - workspace.left() < 54.0 && label.1.right() <= workspace.right(),
            "{label:?} in {workspace:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sidebar_renders_an_expanded_tree() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-side-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join("proj/sub/deep")).unwrap();
    std::fs::write(dir.join("proj/.env"), "").unwrap();
    std::fs::write(dir.join("proj/sub/a.rs"), "").unwrap();
    let ctx = egui::Context::default();
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    app.home.sidebar_tab = SidebarTab::Files;
    let root = dir.join("proj");
    app.home.workspaces = vec![Workspace {
        id: WorkspaceId::new(),
        root_path: root.clone(),
        display_name: "proj".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    }];
    for p in [root.clone(), root.join("sub"), root.join("missing")] {
        app.tree.toggle(&p);
        app.tree.loaded(&p, file_tree::read_listing(&p));
    }
    for width in [160.0, 220.0, 400.0] {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width + 400.0, 600.0),
            )),
            ..Default::default()
        };
        let mut full = ctx.run_ui(input, |ui| {
            sidebar(&mut app, ui);
        });
        full.textures_delta.clear();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every text painted by one frame of `draw`, with where it sits.
fn texts_at(
    app: &mut App,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
    mut draw: impl FnMut(&mut App, &mut egui::Ui),
) -> Vec<(String, egui::Rect)> {
    fn walk(s: &egui::Shape, v: &mut Vec<(String, egui::Rect)>) {
        match s {
            egui::Shape::Text(t) => v.push((
                t.galley.text().to_string(),
                t.galley.rect.translate(t.pos.to_vec2()),
            )),
            egui::Shape::Vec(l) => l.iter().for_each(|s| walk(s, v)),
            _ => {}
        }
    }
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1400.0, 760.0),
        )),
        events,
        ..Default::default()
    };
    let out = ctx.run_ui(input, |ui| draw(app, ui));
    let mut texts = Vec::new();
    out.shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
    out.drop_without_applying_deltas();
    texts
}

#[test]
fn a_workspace_menu_starts_with_new_session_and_it_starts_one_there() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut app, ctx, dir) = home_app(&rt, false);
    let id = WorkspaceId::new();
    let other = WorkspaceId::new();
    let ws = |id, name: &str| Workspace {
        id,
        root_path: dir.join(name),
        display_name: name.into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    };
    app.home.workspaces = vec![ws(other, "alpha"), ws(id, "bravo")];
    let side = |app: &mut App, ctx: &egui::Context, events| {
        texts_at(app, ctx, events, |app, ui| {
            sidebar(app, ui);
        })
    };
    side(&mut app, &ctx, vec![]);
    let row = side(&mut app, &ctx, vec![])
        .into_iter()
        .find(|(t, _)| t.contains("bravo"))
        .expect("workspace row drawn")
        .1
        .center();
    let click = |button, pressed| egui::Event::PointerButton {
        pos: row,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    side(
        &mut app,
        &ctx,
        vec![
            egui::Event::PointerMoved(row),
            click(egui::PointerButton::Secondary, true),
            click(egui::PointerButton::Secondary, false),
        ],
    );
    side(&mut app, &ctx, vec![]);
    let menu = side(&mut app, &ctx, vec![]);
    let y = |needle: &str| {
        menu.iter()
            .find(|(t, _)| t == needle)
            .unwrap_or_else(|| panic!("{needle} missing in {menu:?}"))
            .1
    };
    let item = |icon, label: &str| y(&icons::with(icon, label));
    let new = item(icons::NEW_SESSION, "New Session");
    assert!(new.min.y < item(icons::FOLDER_OPEN, "View in explorer").min.y);
    assert!(new.min.y < item(icons::DIFF_REVIEW, "Git changes").min.y);
    assert!(new.min.y < item(icons::TERMINAL, "Open in terminal").min.y);
    assert!(new.min.y < item(icons::MEMORY, "Memory").min.y);
    assert!(new.min.y < item(icons::CLOSE, "Close workspace").min.y);

    // Picking it selects that workspace, even when another one was selected.
    app.home.scope = Some(other);
    let at = new.center();
    let press = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    side(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(at), press(true), press(false)],
    );
    assert_eq!(app.home.scope, Some(id));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_app_menu_offers_backup_export_and_import_below_restore_defaults() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut app, ctx, dir) = home_app(&rt, false);
    let menu = |app: &mut App, events| texts_at(app, &ctx, events, app_menu);
    let at = menu(&mut app, vec![])
        .into_iter()
        .find(|(t, _)| t.contains(icons::MENU))
        .unwrap()
        .1
        .center();
    let press = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    menu(
        &mut app,
        vec![egui::Event::PointerMoved(at), press(true), press(false)],
    );
    menu(&mut app, vec![]);
    let items = menu(&mut app, vec![]);
    let y = |needle: &str| {
        items
            .iter()
            .find(|(t, _)| t.contains(needle))
            .unwrap_or_else(|| panic!("{needle} missing in {items:?}"))
            .1
            .min
            .y
    };
    let (restore, export, import) = (
        y("Restore Default Settings"),
        y("Export Backup"),
        y("Import Backup"),
    );
    assert!(restore < export && export < import);
    assert!(import < y("Shortcuts"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn card_cli_providers_deduplicates_multi_members_in_roster_order() {
    let now = OffsetDateTime::now_utc();
    let ws = WorkspaceId::new();
    let single = SessionCard {
        target: xade_store::CardTarget::Session(xade_core::SessionId::new()),
        workspace_id: ws,
        provider_id: ProviderId::Antigravity,
        provider_session_id: None,
        model_id: "gemini-4-neon".into(),
        origin: SessionOrigin::Xade,
        title: "Solo".into(),
        preview_snippet: String::new(),
        excerpt: None,
        updated_at: now,
        members: Vec::new(),
        team_id: None,
        schedule_status: None,
        archived: false,
    };
    assert_eq!(card_cli_providers(&single), vec![ProviderId::Antigravity]);

    let multi = SessionCard {
        target: xade_store::CardTarget::Multi(xade_core::MultiSessionId::new()),
        workspace_id: ws,
        provider_id: ProviderId::Claude,
        provider_session_id: None,
        model_id: String::new(),
        origin: SessionOrigin::Xade,
        title: "Team".into(),
        preview_snippet: String::new(),
        excerpt: None,
        updated_at: now,
        team_id: None,
        schedule_status: None,
        members: vec![
            xade_core::MultiMemberBadge {
                handle: "opus-1".into(),
                provider_id: ProviderId::Claude,
                model_id: "claude-opus-4-6".into(),
            },
            xade_core::MultiMemberBadge {
                handle: "sonnet-1".into(),
                provider_id: ProviderId::Claude,
                model_id: "claude-sonnet-4-6".into(),
            },
            xade_core::MultiMemberBadge {
                handle: "neon-1".into(),
                provider_id: ProviderId::Antigravity,
                model_id: "gemini-4-neon".into(),
            },
        ],
        archived: false,
    };
    assert_eq!(
        card_cli_providers(&multi),
        vec![ProviderId::Claude, ProviderId::Antigravity]
    );
}

#[test]
fn sidebar_action_buttons_sit_apart_inside_the_narrowest_sidebar() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-ui-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    // The sidebar's inner width at its minimum: the panel minus its 12 pt margin on each side.
    let inner = SIDEBAR_MIN - 24.0;
    let mut rects = None;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(inner, 200.0),
        )),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        rects = Some(sidebar::sidebar_header(&mut app, ui))
    });
    out.textures_delta.clear();
    let _ = std::fs::remove_dir_all(&dir);
    let [tabs, add, hide] = rects.unwrap();
    for r in [tabs, add, hide] {
        assert!(
            r.min.x >= 0.0 && r.max.x <= inner + 0.5,
            "{r:?} leaves the row in {inner}"
        );
        assert_eq!(r.height(), 26.0, "header controls share the row height");
    }
    assert!(
        tabs.max.x <= add.min.x,
        "tab pill overlaps add folder: {tabs:?} / {add:?}"
    );
    assert!(
        add.max.x <= hide.min.x,
        "add folder overlaps the hide arrow: {add:?} / {hide:?}"
    );
    assert_eq!(add.size(), egui::Vec2::splat(26.0), "buttons stay square");
    assert_eq!(hide.size(), egui::Vec2::splat(26.0), "buttons stay square");
    assert_eq!(hide.max.x, inner, "the hide arrow ends the row");
    assert_eq!(tabs.min.y, hide.min.y, "the controls share one row");
}

#[test]
fn the_sessions_menu_lists_fork_and_continue_as_multi_session() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut app, ctx, dir) = home_app(&rt, false);
    let run = |app: &mut App, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 760.0),
            )),
            events,
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| app_menu(app, ui));
        let mut texts = Vec::new();
        fn walk(s: &egui::Shape, v: &mut Vec<(String, egui::Rect)>) {
            match s {
                egui::Shape::Text(t) => v.push((
                    t.galley.text().to_string(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                egui::Shape::Vec(l) => l.iter().for_each(|s| walk(s, v)),
                _ => {}
            }
        }
        out.shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
        out.drop_without_applying_deltas();
        texts
    };
    let click = |at: egui::Pos2| {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        vec![egui::Event::PointerMoved(at), button(true), button(false)]
    };
    let find = |texts: &[(String, egui::Rect)], needle: &str| {
        texts
            .iter()
            .find(|(t, _)| t.contains(needle))
            .map(|(_, r)| r.center())
    };
    let texts = run(&mut app, vec![]);
    let menu = find(&texts, icons::MENU).unwrap();
    run(&mut app, click(menu));
    run(&mut app, vec![]);
    let texts = run(&mut app, vec![]);
    let sessions = find(&texts, "Sessions").expect("Sessions submenu drawn");
    run(&mut app, click(sessions));
    run(&mut app, vec![]);
    let texts = run(&mut app, vec![]);
    let t = &crate::i18n::EN.windows;
    for label in [
        t.menu_toggle_checks,
        t.menu_fork_session,
        t.menu_promote_multi,
    ] {
        assert!(find(&texts, label).is_some(), "missing {label}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn default_sidebar_tab_is_sessions() {
    assert_eq!(HomeState::default().sidebar_tab, SidebarTab::Sessions);
    assert_eq!(SidebarTab::default(), SidebarTab::Sessions);
}

fn test_session(ws: WorkspaceId, title: &str) -> xade_core::Session {
    let now = OffsetDateTime::now_utc();
    xade_core::Session {
        id: xade_core::SessionId::new(),
        workspace_id: ws,
        provider_id: ProviderId::Claude,
        provider_session_id: None,
        origin: SessionOrigin::Xade,
        title: title.into(),
        preview_snippet: String::new(),
        model_id: "claude-sonnet-4-6".into(),
        effort: xade_core::Effort::Default,
        sent_model_id: String::new(),
        sent_effort: xade_core::Effort::Default,
        auto_mode: false,
        checks_enabled: true,
        checks_announced: true,
        instructed_session: None,
        usage: xade_core::UsageTotals::default(),
        created_at: now,
        updated_at: now,
        multi_session_id: None,
        agent_handle: None,
        schedule_status: None,
        archived: false,
        worktree_path: None,
        worktree_landed_at: None,
    }
}

#[test]
fn focusing_a_window_syncs_its_project_without_changing_the_sidebar_tab() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, _ctx, dir) = home_app(&rt, false);
    let root_a = dir.join("alpha");
    let root_b = dir.join("bravo");
    let nested = root_a.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::create_dir_all(&root_b).unwrap();
    let ws_a = WorkspaceId::new();
    let ws_b = WorkspaceId::new();
    let ws = |id, name: &str, root: PathBuf| Workspace {
        id,
        root_path: root,
        display_name: name.into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    };
    app.home.workspaces = vec![
        ws(ws_a, "alpha", root_a.clone()),
        ws(ws_b, "bravo", root_b.clone()),
    ];
    assert_eq!(
        app.workspace_for_path(&root_a.join("nested/file.rs")),
        Some(ws_a)
    );
    let nested_id = WorkspaceId::new();
    app.home
        .workspaces
        .push(ws(nested_id, "nested", nested.clone()));
    assert_eq!(
        app.workspace_for_path(&nested.join("file.rs")),
        Some(nested_id)
    );
    app.home.workspaces.pop();

    assert_eq!(app.home.sidebar_tab, SidebarTab::Sessions);
    let session_a = test_session(ws_a, "Alpha chat");
    let id_a = session_a.id;
    app.insert_vm(session_a, Vec::new());
    app.sync_sidebar_focus();
    assert!(app.view == View::Workspace);
    assert_eq!(app.home.sidebar_tab, SidebarTab::Sessions);
    assert_eq!(app.home.scope, Some(ws_a));
    assert!(app.home.sidebar_expanded.contains(&ws_a));
    assert!(!app.home.sidebar_expanded.contains(&ws_b));

    let session_b = test_session(ws_b, "Bravo chat");
    let id_b = session_b.id;
    app.insert_vm(session_b, Vec::new());
    app.sync_sidebar_focus();
    // Switching to another project's session selects it without collapsing already-expanded projects.
    assert_eq!(app.home.scope, Some(ws_b));
    assert!(app.home.sidebar_expanded.contains(&ws_a));

    // A manual Files tab and its expanded folders are not changed or collapsed when switching windows.
    app.home.sidebar_tab = SidebarTab::Files;
    app.tree.toggle(&root_a);
    app.tree.toggle(&root_b);
    let sub_b = root_b.join("sub");
    std::fs::create_dir_all(&sub_b).unwrap();
    app.tree.toggle(&sub_b);
    let sub_a = root_a.join("sub");
    std::fs::create_dir_all(&sub_a).unwrap();
    app.tree.toggle(&sub_a);
    app.focus(WindowKind::Session(id_a));
    app.sync_sidebar_focus();
    assert_eq!(app.home.sidebar_tab, SidebarTab::Files);
    assert_eq!(app.home.scope, Some(ws_a));
    assert!(app.tree.is_expanded(&root_a));
    assert!(app.tree.is_expanded(&sub_a));
    assert!(app.tree.is_expanded(&root_b));
    assert!(app.tree.is_expanded(&sub_b));

    app.close_tabs(vec![WindowKind::Session(id_a), WindowKind::Session(id_b)]);
    app.sync_sidebar_focus();
    assert!(app.focused().is_none());
    assert!(app.home.sidebar_expanded.is_empty());
    assert!(!app.tree.has_expanded());
    assert_eq!(app.home.sidebar_tab, SidebarTab::Files);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_reopened_session_selects_its_workspace_once_it_has_loaded() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, _ctx, dir) = home_app(&rt, false);
    let ws = |name: &str| Workspace {
        id: WorkspaceId::new(),
        root_path: dir.join(name),
        display_name: name.into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    };
    app.home.workspaces = vec![ws("alpha"), ws("bravo")];
    let bravo = app.home.workspaces[1].id;
    let session = test_session(bravo, "Reopened chat");

    // The window opens at once; the session arrives from the store some frames later.
    app.home.scope = None;
    app.focus(WindowKind::Session(session.id));
    app.sync_sidebar_focus();
    assert_eq!(app.home.scope, None);
    app.insert_vm(session, Vec::new());
    app.sync_sidebar_focus();
    assert_eq!(app.home.scope, Some(bravo));
    assert!(app.home.sidebar_expanded.contains(&bravo));

    // A workspace picked by hand stays while the same window has focus.
    let alpha = app.home.workspaces[0].id;
    app.home.scope = Some(alpha);
    app.sync_sidebar_focus();
    assert_eq!(app.home.scope, Some(alpha));
    let _ = std::fs::remove_dir_all(&dir);
}

fn render_sidebar_paths(app: &mut App, ctx: &egui::Context) -> (Vec<String>, usize) {
    let input = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1400.0, 760.0),
        )),
        ..Default::default()
    };
    let mut full = None;
    for _ in 0..2 {
        let mut pass = ctx.run_ui(input(), |ui| {
            sidebar(app, ui);
        });
        pass.textures_delta.clear();
        full = Some(pass);
    }
    let mut full = full.unwrap();
    fn walk(s: &egui::Shape, texts: &mut Vec<String>, spinners: &mut usize) {
        match s {
            egui::Shape::Text(t) => texts.push(t.galley.text().to_string()),
            egui::Shape::Path(p)
                if !p.closed
                    && p.stroke.width >= 1.4
                    && p.stroke.color == egui::epaint::ColorMode::Solid(theme::ok()) =>
            {
                *spinners += 1;
            }
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, texts, spinners)),
            _ => {}
        }
    }
    let mut texts = Vec::new();
    let mut spinners = 0;
    full.shapes
        .iter()
        .for_each(|c| walk(&c.shape, &mut texts, &mut spinners));
    full.textures_delta.clear();
    full.drop_without_applying_deltas();
    (texts, spinners)
}

#[test]
fn streaming_shows_project_and_session_spinners_and_live_sessions_prepend() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ctx, dir) = home_app(&rt, false);
    let root = dir.join("proj");
    std::fs::create_dir_all(&root).unwrap();
    let ws = WorkspaceId::new();
    app.home.workspaces = vec![Workspace {
        id: ws,
        root_path: root,
        display_name: "proj".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    }];
    let session = test_session(ws, "Streaming chat");
    let id = session.id;
    app.insert_vm(session, Vec::new());
    app.home.sidebar_tab = SidebarTab::Sessions;
    app.home.sidebar_expanded.clear();
    app.home.sidebar_sessions.clear();
    app.sessions.get_mut(&id).unwrap().status = SessionStatus::Streaming;

    assert!(app.workspace_has_running(ws));
    let (texts, spinners) = render_sidebar_paths(&mut app, &ctx);
    assert_eq!(spinners, 1, "collapsed project still shows its spinner");
    assert!(
        !texts.iter().any(|text| text == "Streaming chat"),
        "collapsed project hides its sessions: {texts:?}"
    );

    // The live zero-message session is not in the stored list and still appears expanded.
    app.home.sidebar_expanded.insert(ws);
    let (texts, spinners) = render_sidebar_paths(&mut app, &ctx);
    assert_eq!(spinners, 2, "project and session spinners: {texts:?}");
    assert!(
        texts.iter().any(|text| text == "Streaming chat"),
        "live session title missing: {texts:?}"
    );

    app.sessions.get_mut(&id).unwrap().status = SessionStatus::Idle;
    assert!(!app.workspace_has_running(ws));
    let (_, spinners) = render_sidebar_paths(&mut app, &ctx);
    assert_eq!(spinners, 0, "idle draws no spinner");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Three recent sessions, then five more per page, read from the store only as far as needed; a
/// closed one that still works stays listed however old it is.
#[test]
fn recent_sessions_page_by_three_then_five() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ctx, dir) = home_app(&rt, false);
    let workspace = Workspace {
        id: WorkspaceId::new(),
        root_path: dir.join("proj"),
        display_name: "proj".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    };
    let ws = workspace.id;
    app.writer
        .send(xade_store::WriteOp::UpsertWorkspace(workspace.clone()))
        .unwrap();
    app.home.workspaces = vec![workspace];
    let mut oldest = None;
    for n in 0..10 {
        let mut session = test_session(ws, &format!("Chat {n:02}"));
        session.updated_at -= time::Duration::minutes(n);
        oldest = Some(session.clone());
        app.writer
            .send(xade_store::WriteOp::InsertSession(session))
            .unwrap();
    }
    app.home.sidebar_tab = SidebarTab::Sessions;
    app.home.sidebar_expanded.insert(ws);

    let load = |app: &mut App| {
        app.home.sidebar_sessions.clear();
        app.refresh_sidebar_sessions(ws);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !app.home.sidebar_sessions.contains_key(&ws) {
            assert!(Instant::now() < deadline, "timed out");
            if let Ok(msg) = app.events_rx.recv_timeout(Duration::from_millis(100)) {
                app.on_msg(msg);
            }
        }
    };
    let listed = |app: &mut App| {
        let (texts, _) = render_sidebar_paths(app, &ctx);
        let chats: Vec<String> = texts
            .iter()
            .filter(|t| t.starts_with("Chat "))
            .cloned()
            .collect();
        // The expanded project's own arrow, then the one that loads more.
        let arrows = texts.iter().filter(|t| *t == icons::EXPANDED).count();
        (chats, arrows == 2)
    };

    load(&mut app);
    assert_eq!(app.home.sidebar_sessions[&ws].len(), 9, "reads one page on");
    let (chats, has_more) = listed(&mut app);
    assert_eq!(chats, ["Chat 00", "Chat 01", "Chat 02"]);
    assert!(has_more);

    for (shown, left) in [(8, true), (13, false)] {
        app.home.sidebar_recent_shown.insert(ws, shown);
        load(&mut app);
        let (chats, has_more) = listed(&mut app);
        assert_eq!((chats.len(), has_more), (shown.min(10), left));
    }

    app.home.sidebar_recent_shown.clear();
    let oldest = oldest.unwrap();
    let id = oldest.id;
    app.insert_vm(oldest, Vec::new());
    app.sessions.get_mut(&id).unwrap().status = SessionStatus::Streaming;
    load(&mut app);
    let (chats, _) = listed(&mut app);
    assert_eq!(
        chats,
        ["Chat 09", "Chat 00", "Chat 01", "Chat 02"],
        "an open one does not count as recent"
    );
    app.layout.panes.clear();
    let (chats, has_more) = listed(&mut app);
    assert_eq!(chats, ["Chat 09", "Chat 00", "Chat 01"]);
    assert!(has_more);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn session_times_read_as_how_long_ago() {
    let ago = |d: time::Duration| relative_time(OffsetDateTime::now_utc() - d);
    assert_eq!(ago(time::Duration::seconds(20)), "just now");
    assert_eq!(ago(time::Duration::minutes(5)), "5m ago");
    assert_eq!(ago(time::Duration::hours(20)), "20h ago");
    assert_eq!(ago(time::Duration::days(2)), "2d ago");
}

/// Painted texts with their rects, then the min and max painted x.
type RailRender = (Vec<(String, egui::Rect)>, f32, f32);

#[test]
fn collapsed_sidebar_fits_fifty_pixels_and_reopens_on_rail_tabs() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ctx, dir) = home_app(&rt, false);
    app.sidebar_visible = false;
    app.home.sidebar_tab = SidebarTab::Files;

    let input = |events| egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(240.0, 600.0),
        )),
        events,
        ..Default::default()
    };
    let mut render = |app: &mut App, events: Vec<egui::Event>| {
        let mut out = ctx.run_ui(input(events), |ui| {
            sidebar_collapsed(app, ui);
        });
        out.textures_delta.clear();
        let mut texts = Vec::new();
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        fn walk(
            s: &egui::Shape,
            texts: &mut Vec<(String, egui::Rect)>,
            min_x: &mut f32,
            max_x: &mut f32,
        ) {
            match s {
                egui::Shape::Text(t) => {
                    let rect = t.galley.rect.translate(t.pos.to_vec2());
                    texts.push((t.galley.text().to_string(), rect));
                    *min_x = min_x.min(rect.min.x);
                    *max_x = max_x.max(rect.max.x);
                }
                egui::Shape::Rect(r) => {
                    *min_x = min_x.min(r.rect.min.x);
                    *max_x = max_x.max(r.rect.max.x);
                }
                egui::Shape::Path(p) => {
                    for point in &p.points {
                        *min_x = min_x.min(point.x);
                        *max_x = max_x.max(point.x);
                    }
                }
                egui::Shape::Vec(v) => {
                    for s in v {
                        walk(s, texts, min_x, max_x);
                    }
                }
                _ => {}
            }
        }
        for clipped in &out.shapes {
            walk(&clipped.shape, &mut texts, &mut min_x, &mut max_x);
        }
        out.drop_without_applying_deltas();
        (texts, min_x, max_x)
    };

    let (texts, min_x, max_x) = render(&mut app, vec![]);
    assert!(
        min_x >= 11.0 && max_x <= 50.0,
        "collapsed rail clipped: {min_x}..{max_x}"
    );
    let sessions_at = texts
        .iter()
        .find(|(text, _)| text == icons::OPEN_SESSION)
        .expect("Sessions rail icon")
        .1
        .center();
    let click = |app: &mut App,
                 render: &mut dyn FnMut(&mut App, Vec<egui::Event>) -> RailRender,
                 at: egui::Pos2| {
        render(app, vec![egui::Event::PointerMoved(at)]);
        render(
            app,
            vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        render(
            app,
            vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    };
    click(&mut app, &mut render, sessions_at);
    assert!(app.sidebar_visible);
    assert_eq!(app.home.sidebar_tab, SidebarTab::Sessions);

    app.sidebar_visible = false;
    app.home.sidebar_tab = SidebarTab::Sessions;
    let (texts, _, _) = render(&mut app, vec![]);
    let files_at = texts
        .iter()
        .find(|(text, _)| text == icons::FOLDER)
        .expect("Files rail icon")
        .1
        .center();
    click(&mut app, &mut render, files_at);
    assert!(app.sidebar_visible);
    assert_eq!(app.home.sidebar_tab, SidebarTab::Files);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_remote_button_counts_connected_devices_only_when_there_are_some() {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let draw = |devices: usize| {
        let mut size = egui::Vec2::ZERO;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            size = super::top_bar::remote_button(ui, devices > 0, devices)
                .rect
                .size();
        });
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        (size, texts)
    };
    let (idle, texts) = draw(0);
    assert_eq!(idle.x, idle.y);
    assert_eq!(texts, vec![icons::REMOTE_RELAY]);
    let (one, texts) = draw(1);
    assert!(one.x > idle.x);
    assert_eq!(one.y, idle.y);
    assert_eq!(texts, vec![icons::REMOTE_RELAY, "1"]);
}

/// A server in the Circuit theme stands for a provider with a session whose CLI is there, and turns
/// red only with its 5-hour quota.
#[test]
fn effects_are_told_which_providers_are_at_work() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.path().join("workspace.db"));
    let mut open = |provider, status| {
        let mut vm = crate::chat::composer::test_support::vm(String::new());
        vm.session.provider_id = provider;
        vm.status = status;
        app.sessions.insert(vm.session.id, vm);
    };
    open(ProviderId::Claude, SessionStatus::Idle);
    open(ProviderId::Claude, SessionStatus::Streaming);
    open(ProviderId::Antigravity, SessionStatus::Idle);
    open(ProviderId::Codex, SessionStatus::Closed);
    open(ProviderId::Grok, SessionStatus::Error("gone".into()));
    open(ProviderId::Copilot, SessionStatus::NeedsApproval);
    open(ProviderId::Local, SessionStatus::Streaming);
    let now = OffsetDateTime::now_utc();
    let weekly = QuotaWindow {
        kind: QuotaKind::SevenDay,
        ..window(99.0, None, now)
    };
    app.quota = vec![
        (ProviderId::Claude, window(42.0, None, now)),
        (ProviderId::Claude, weekly),
    ];
    let group = |pct| QuotaGroup {
        name: "models".into(),
        windows: vec![window(pct, None, now)],
    };
    app.provider_quota
        .insert(ProviderId::Antigravity, vec![group(10.0), group(70.0)]);
    let [claude, antigravity, codex, opencode, grok, copilot] = providers_at_work(&app);
    assert!(claude.connected && claude.busy);
    assert_eq!(claude.quota, Some(0.42));
    assert!(antigravity.connected && !antigravity.busy);
    assert_eq!(antigravity.quota, Some(0.7));
    for gone in [codex, opencode, grok] {
        assert_eq!(gone, Default::default());
    }
    assert!(copilot.connected && !copilot.busy && copilot.quota.is_none());
}
