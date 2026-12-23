//! Unit tests of `multi`.

#![allow(clippy::unwrap_used)]

use super::*;

#[test]
fn handle_completion_and_target_prefix_stripping() {
    let handles = vec!["opus-1".into(), "sonnet-1".into(), "neon-1".into()];
    assert_eq!(handle_completions("#", &handles), handles);
    assert_eq!(handle_completions("#so", &handles), ["sonnet-1"]);
    assert!(handle_completions("#opus-1: hi", &handles).is_empty());
    assert!(handle_completions("hello", &handles).is_empty());

    let mut input = "#opus-1: plan feature x".to_string();
    strip_target_prefix(&mut input, &handles);
    assert_eq!(input, "plan feature x");
}

/// Every text painted by the window on `tab`, with where it landed.
fn painted(tab: MultiTab, member: SessionVm) -> Vec<(String, egui::Rect)> {
    painted_with(tab, member, Vec::new())
}

/// Like [`painted`], with `team` as the prompts and broadcasts already in the Team feed.
fn painted_with(
    tab: MultiTab,
    member: SessionVm,
    team: Vec<(TeamMessageKind, &str)>,
) -> Vec<(String, egui::Rect)> {
    painted_members(tab, vec![member], team)
}

fn painted_members(
    tab: MultiTab,
    member_vms: Vec<SessionVm>,
    team: Vec<(TeamMessageKind, &str)>,
) -> Vec<(String, egui::Rect)> {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let env = Env {
        presnap: None,
        workspace_last_edit: None,
        app_started_at: time::OffsetDateTime::UNIX_EPOCH,
        cmd_tx: &tx,
        providers: &[],
        fork_targets: &[],
        send_mode: SendMode::Queue,
        send_on_enter: false,
        break_all: true,
        ide_context: None,
        focused: false,
        media: &Default::default(),
    };
    let first = member_vms.first().expect("at least one member");
    let now = first.session.created_at;
    let multi = MultiSession {
        id: xade_core::MultiSessionId::new(),
        workspace_id: first.session.workspace_id,
        title: "t".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
    };
    let team_messages = team
        .into_iter()
        .enumerate()
        .map(|(i, (kind, text))| TeamMessage {
            id: uuid::Uuid::new_v4(),
            multi_session_id: multi.id,
            seq: i as i64 + 1,
            kind,
            content_text: text.into(),
            created_at: now + time::Duration::seconds(i as i64),
        })
        .collect();
    let member_ids: Vec<SessionId> = member_vms.iter().map(|m| m.session.id).collect();
    let mut vm = MultiSessionVm::new(multi, "/tmp".into(), member_ids.clone(), team_messages);
    if tab != MultiTab::Team {
        vm.active_tab = MultiTab::Member(member_ids[0]);
    }
    let mut members = HashMap::from_iter(member_vms.into_iter().map(|m| (m.session.id, m)));
    let mut cache = CommonMarkCache::default();
    let input = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(700.0, 600.0),
        )),
        ..Default::default()
    };
    for _ in 0..2 {
        ctx.run_ui(input(), |ui| {
            show(ui, &mut vm, &mut members, &mut cache, &env);
        })
        .drop_without_applying_deltas();
    }
    let mut out = ctx.run_ui(input(), |ui| {
        show(ui, &mut vm, &mut members, &mut cache, &env);
    });
    out.textures_delta.clear();
    fn walk(s: &egui::Shape, t: &mut Vec<(String, egui::Rect)>) {
        match s {
            egui::Shape::Text(x) => t.push((x.galley.text().to_string(), s.visual_bounding_rect())),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, t)),
            _ => {}
        }
    }
    let mut texts = Vec::new();
    out.shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
    texts
}

#[test]
fn the_team_tab_pills_are_right_aligned_inside_the_pane() {
    let mut member = crate::chat::composer::test_support::vm(String::new());
    member.session.agent_handle = Some("opus-1".into());
    let texts = painted(MultiTab::Team, member);
    // The topmost: the tabs float over the chat and are painted after it.
    let at = |needle: &str| {
        texts
            .iter()
            .filter(|(t, _)| t == needle)
            .map(|(_, r)| *r)
            .min_by(|a, b| a.min.y.total_cmp(&b.min.y))
            .unwrap_or_else(|| panic!("{needle} missing: {texts:?}"))
    };
    let team = at("Team");
    let member = at("#opus-1");
    assert!(
        team.max.x < member.min.x,
        "tab order changed: {team:?} {member:?}"
    );
    assert!(team.min.x > 100.0, "pills hug the left edge: {team:?}");
    assert!(
        member.max.x <= 700.0 - 8.0 && member.max.x > 700.0 - 40.0,
        "pills not flushed right: {member:?}"
    );
}

#[test]
fn member_tab_shows_usage_and_team_tab_warns_about_expired_member_cache() {
    let member = || {
        let mut m = crate::chat::composer::test_support::vm(String::new());
        m.session.agent_handle = Some("opus-1".into());
        m.session.updated_at -= time::Duration::hours(2);
        m.session.usage.context_tokens_used = 42_000;
        m.session.usage.input_tokens = 1_200;
        m
    };
    let find = |texts: &[(String, egui::Rect)], s: &str| {
        texts.iter().find(|(t, _)| t.contains(s)).map(|(_, r)| *r)
    };

    let texts = painted(MultiTab::Member(SessionId::new()), member());
    assert!(find(&texts, "Cache expired").is_some(), "{texts:?}");
    assert!(
        find(&texts, "Cache expired for #opus-1").is_some(),
        "{texts:?}"
    );
    let stats = find(&texts, "in 1.2k").unwrap();
    let to = find(&texts, "To:").unwrap();
    assert!(
        stats.y_range().intersects(to.y_range()) && stats.left() > to.right(),
        "stats sit right of the target pills: {stats:?} {to:?}"
    );

    let texts = painted(MultiTab::Team, member());
    assert!(
        find(&texts, "Cache expired for #opus-1").is_some(),
        "{texts:?}"
    );
    assert!(find(&texts, "in 1.2k").is_none(), "{texts:?}");
}

#[test]
fn team_feed_autoscrolls_after_send_for_all_and_individual_targets() {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let env = Env {
        presnap: None,
        workspace_last_edit: None,
        app_started_at: time::OffsetDateTime::UNIX_EPOCH,
        cmd_tx: &tx,
        providers: &[],
        fork_targets: &[],
        send_mode: SendMode::Queue,
        send_on_enter: true,
        break_all: true,
        ide_context: None,
        focused: true,
        media: &Default::default(),
    };
    let mut opus = crate::chat::composer::test_support::vm(String::new());
    opus.session.agent_handle = Some("opus-1".into());
    let mut sonnet = crate::chat::composer::test_support::vm(String::new());
    sonnet.session.agent_handle = Some("sonnet-1".into());
    let opus_id = opus.session.id;
    let sonnet_id = sonnet.session.id;
    let now = opus.session.created_at;
    let multi_id = xade_core::MultiSessionId::new();
    let multi = MultiSession {
        id: multi_id,
        workspace_id: opus.session.workspace_id,
        title: "t".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
    };
    let team_msg = |seq: i64, kind: TeamMessageKind, text: &str| TeamMessage {
        id: uuid::Uuid::new_v4(),
        multi_session_id: multi_id,
        seq,
        kind,
        content_text: text.into(),
        created_at: now + time::Duration::seconds(seq),
    };
    let initial: Vec<_> = (0..30)
        .map(|i| {
            team_msg(
                i,
                TeamMessageKind::User {
                    target: None,
                    delivery: None,
                },
                &format!("filler team prompt {i}"),
            )
        })
        .collect();
    let mut vm = MultiSessionVm::new(multi, "/tmp".into(), vec![opus_id, sonnet_id], initial);
    let mut members = HashMap::from([(opus_id, opus), (sonnet_id, sonnet)]);
    let mut cache = CommonMarkCache::default();

    let mut frame = 0u64;
    let mut step = |vm: &mut MultiSessionVm,
                    members: &mut HashMap<SessionId, SessionVm>,
                    events: Vec<egui::Event>,
                    needle: &str|
     -> Option<f32> {
        fn find(s: &egui::Shape, needle: &str) -> Option<f32> {
            match s {
                egui::Shape::Text(t) if t.galley.text().contains(needle) => Some(t.pos.y),
                egui::Shape::Vec(v) => v.iter().find_map(|c| find(c, needle)),
                _ => None,
            }
        }
        frame += 1;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(700.0, 400.0),
            )),
            events,
            time: Some(frame as f64 * 0.016),
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            show(ui, vm, members, &mut cache, &env);
        });
        let found = out.shapes.iter().find_map(|c| find(&c.shape, needle));
        out.drop_without_applying_deltas();
        found
    };
    let visible = |y: Option<f32>| y.is_some_and(|y| (0.0..400.0).contains(&y));

    // Settle at the bottom.
    for _ in 0..3 {
        step(&mut vm, &mut members, vec![], "filler team prompt 29");
    }
    assert!(visible(step(
        &mut vm,
        &mut members,
        vec![],
        "filler team prompt 29"
    )));

    // 1. Send to All while already at the bottom: MultiTeamMessage arrives on the next frame,
    //    followed 16ms later by live streaming text.
    vm.team_messages.push(team_msg(
        30,
        TeamMessageKind::User {
            target: None,
            delivery: None,
        },
        "zzall_prompt",
    ));
    vm.scroll_to_end = true;
    step(&mut vm, &mut members, vec![], "zzall_prompt");
    assert!(
        visible(step(&mut vm, &mut members, vec![], "zzall_prompt")),
        "To: All prompt is visible at bottom"
    );
    members.get_mut(&opus_id).unwrap().live_text = (0..12)
        .map(|i| format!("opus live line {i}"))
        .chain(std::iter::once("zzall_stream_end".to_string()))
        .collect::<Vec<_>>()
        .join("\n\n");
    step(&mut vm, &mut members, vec![], "zzall_stream_end");
    assert!(
        visible(step(&mut vm, &mut members, vec![], "zzall_stream_end")),
        "streaming output after To: All send stays stuck to bottom"
    );
    members.get_mut(&opus_id).unwrap().live_text.clear();

    // 2. Scroll up: a model-to-model broadcast must NOT pull the reader down.
    let wheel = vec![
        egui::Event::PointerMoved(egui::pos2(300.0, 150.0)),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            source: egui::MouseWheelSource::Wheel,
            delta: egui::vec2(0.0, 5000.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        },
    ];
    step(&mut vm, &mut members, wheel, "zzall_prompt");
    // Let egui's wheel smoother finish before the broadcast and next send.
    for _ in 0..30 {
        step(&mut vm, &mut members, vec![], "zzall_prompt");
    }
    assert!(!visible(step(
        &mut vm,
        &mut members,
        vec![],
        "zzall_prompt"
    )));
    vm.team_messages.push(team_msg(
        31,
        TeamMessageKind::Broadcast {
            sender_handle: "opus-1".into(),
            sender_provider: ProviderId::Claude,
            targets: vec![],
        },
        "zzbroadcast_ignore",
    ));
    step(&mut vm, &mut members, vec![], "zzbroadcast_ignore");
    assert!(
        !visible(step(&mut vm, &mut members, vec![], "zzbroadcast_ignore")),
        "broadcast must not pull a scrolled-up reader down"
    );

    // 3. Individual `#opus-1:` prompt while scrolled up jumps to the bottom and re-arms
    //    `stick_to_bottom` for the reply arriving 16ms later.
    vm.team_messages.push(team_msg(
        32,
        TeamMessageKind::User {
            target: Some("opus-1".into()),
            delivery: None,
        },
        "zzindiv_prompt",
    ));
    vm.scroll_to_end = true;
    step(&mut vm, &mut members, vec![], "zzindiv_prompt");
    assert!(
        visible(step(&mut vm, &mut members, vec![], "zzindiv_prompt")),
        "individual #handle prompt jumps to bottom"
    );
    members
        .get_mut(&opus_id)
        .unwrap()
        .messages
        .push(xade_core::Message {
            id: uuid::Uuid::new_v4(),
            session_id: opus_id,
            seq: 1,
            role: Role::Assistant,
            content_text: "zzindiv_reply".into(),
            thinking_text: None,
            tool_name: None,
            tool_use_id: None,
            tool_payload_json: None,
            is_error: false,
            provider_id: Some(ProviderId::Claude),
            sender_handle: None,
            created_at: now + time::Duration::seconds(33),
        });
    step(&mut vm, &mut members, vec![], "zzindiv_reply");
    assert!(
        visible(step(&mut vm, &mut members, vec![], "zzindiv_reply")),
        "reply to individual prompt stays stuck to bottom"
    );
}

#[test]
fn the_team_feed_is_rebuilt_only_when_a_message_arrives() {
    let mut member = crate::chat::composer::test_support::vm(String::new());
    member.session.agent_handle = Some("opus-1".into());
    let sid = member.session.id;
    let now = member.session.created_at;
    let multi = MultiSession {
        id: xade_core::MultiSessionId::new(),
        workspace_id: member.session.workspace_id,
        title: "t".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
    };
    let team_msg = |text: &str| TeamMessage {
        id: uuid::Uuid::new_v4(),
        multi_session_id: multi.id,
        seq: 0,
        kind: TeamMessageKind::User {
            target: None,
            delivery: None,
        },
        content_text: text.into(),
        created_at: now,
    };
    let first = team_msg("hello team");
    let mut vm = MultiSessionVm::new(multi.clone(), "/tmp".into(), vec![sid], vec![first]);
    let mut members = HashMap::from([(sid, member)]);

    let a = combined_feed(&mut vm, &members);
    let b = combined_feed(&mut vm, &members);
    assert!(Arc::ptr_eq(&a, &b), "unchanged: reused");
    assert_eq!(a.len(), 1);

    vm.team_messages.push(team_msg("again"));
    let c = combined_feed(&mut vm, &members);
    assert!(
        !Arc::ptr_eq(&b, &c) && c.len() == 2,
        "a team message rebuilds it"
    );

    let m = members.get_mut(&sid).unwrap();
    let reply = crate::app::new_message(m, Role::Assistant, "a reply".into(), None);
    m.messages.push(reply);
    let d = combined_feed(&mut vm, &members);
    assert!(
        !Arc::ptr_eq(&c, &d) && d.len() == 3,
        "a member's reply rebuilds it"
    );

    // Tool rows before the last assistant message do not invalidate the feed.
    let m = members.get_mut(&sid).unwrap();
    let tool = crate::app::new_message(m, Role::ToolCall, String::new(), Some("t1".into()));
    m.messages.push(tool);
    let e = combined_feed(&mut vm, &members);
    assert!(Arc::ptr_eq(&d, &e), "a tool call must not rebuild the feed");
}

#[test]
fn the_sticky_target_starts_at_the_saved_leads_handle() {
    let mut vm = MultiSessionVm::new(
        MultiSession {
            id: xade_core::MultiSessionId::new(),
            workspace_id: xade_core::WorkspaceId::new(),
            title: "t".into(),
            preview_snippet: String::new(),
            created_at: time::OffsetDateTime::now_utc(),
            updated_at: time::OffsetDateTime::now_utc(),
            team_id: None,
            archived: false,
        },
        "/tmp".into(),
        Vec::new(),
        Vec::new(),
    );
    let member = |model: &str, name: &str, lead: bool| SavedTeamMember {
        provider_id: ProviderId::Claude,
        model_id: model.into(),
        effort: Effort::Default,
        name: name.into(),
        lead,
    };
    let handles = vec!["boss".to_string(), "opus-1".to_string()];
    vm.saved_roster = vec![
        member("claude-sonnet-4-6", "boss", true),
        member("claude-opus-4-6", "", false),
    ];
    vm.init_sticky_target(&handles);
    assert_eq!(vm.sticky_to.as_deref(), Some("boss"));
    // A lead handle no longer live falls back to All.
    let mut vm = MultiSessionVm::new(
        MultiSession {
            id: xade_core::MultiSessionId::new(),
            workspace_id: xade_core::WorkspaceId::new(),
            title: "t".into(),
            preview_snippet: String::new(),
            created_at: time::OffsetDateTime::now_utc(),
            updated_at: time::OffsetDateTime::now_utc(),
            team_id: None,
            archived: false,
        },
        "/tmp".into(),
        Vec::new(),
        Vec::new(),
    );
    vm.saved_roster = vec![member("claude-sonnet-4-6", "gone", true)];
    vm.init_sticky_target(&handles);
    assert_eq!(vm.sticky_to, None);
}

/// Frame cost of a Team feed of 3 members × 150 messages with broadcasts; see `crate::bench`.
#[test]
#[ignore = "measurement, run on --release"]
fn bench_team_feed_3_members_150_messages() {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let media = Default::default();
    let env = Env {
        presnap: None,
        workspace_last_edit: None,
        app_started_at: time::OffsetDateTime::UNIX_EPOCH,
        cmd_tx: &tx,
        providers: &[],
        fork_targets: &[],
        send_mode: SendMode::Queue,
        send_on_enter: false,
        break_all: true,
        ide_context: None,
        focused: false,
        media: &media,
    };
    let mut members = HashMap::new();
    let mut ids = Vec::new();
    for handle in ["opus-1", "sonnet-1", "neon-1"] {
        let mut m = crate::chat::composer::test_support::vm(String::new());
        m.session.agent_handle = Some(handle.into());
        let (sid, now) = (m.session.id, m.session.created_at);
        for i in 0..150_usize {
            let text = if i % 3 == 0 {
                format!(
                    "{}\n\n<broadcast>\nupdate {i} from #{handle}\n</broadcast>",
                    crate::bench::reply(i)
                )
            } else {
                crate::bench::reply(i)
            };
            m.messages.push(xade_core::Message {
                id: uuid::Uuid::new_v4(),
                session_id: sid,
                seq: i as i64,
                role: Role::Assistant,
                content_text: text,
                thinking_text: None,
                tool_name: None,
                tool_use_id: None,
                tool_payload_json: None,
                is_error: false,
                provider_id: Some(ProviderId::Claude),
                sender_handle: None,
                created_at: now + time::Duration::seconds(i as i64),
            });
        }
        ids.push(sid);
        members.insert(sid, m);
    }
    let now = time::OffsetDateTime::now_utc();
    let multi_id = xade_core::MultiSessionId::new();
    let multi = MultiSession {
        id: multi_id,
        workspace_id: members[&ids[0]].session.workspace_id,
        title: "t".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
    };
    let team: Vec<_> = (0..50)
        .map(|i| TeamMessage {
            id: uuid::Uuid::new_v4(),
            multi_session_id: multi_id,
            seq: i,
            kind: TeamMessageKind::User {
                target: None,
                delivery: None,
            },
            content_text: format!("team prompt {i}"),
            created_at: now + time::Duration::seconds(i * 3),
        })
        .collect();
    let mut vm = MultiSessionVm::new(multi, "/tmp".into(), ids, team);
    let mut cache = CommonMarkCache::default();
    crate::bench::frames("team feed 3x150", egui::vec2(700.0, 900.0), |ui| {
        show(ui, &mut vm, &mut members, &mut cache, &env);
    });
}

fn rate_member(handle: &str, rate: Option<(f32, std::time::Instant)>) -> SessionVm {
    let mut m = crate::chat::composer::test_support::vm(String::new());
    m.session.agent_handle = Some(handle.into());
    m.token_rate = rate.map(|(rate, at)| (rate, Some(at)));
    m
}

#[test]
fn the_team_feed_shows_a_row_for_a_member_with_only_a_live_rate() {
    let now = std::time::Instant::now();
    let texts = painted(MultiTab::Team, rate_member("opus-1", Some((130.0, now))));
    let has = |needle: &str| texts.iter().any(|(t, _)| t.contains(needle));
    assert!(has("#opus-1"), "{texts:?}");
    assert!(has(crate::i18n::EN.windows.multi_responding), "{texts:?}");
    assert!(has("~130 tok/s"), "{texts:?}");
}

#[test]
fn two_members_writing_at_once_show_separate_live_rates() {
    let now = std::time::Instant::now();
    let mut a = rate_member("opus-1", Some((42.0, now)));
    a.live_text = "writing a".into();
    let mut b = rate_member("sonnet-1", Some((195.0, now)));
    b.live_text = "writing b".into();
    let texts = painted_members(MultiTab::Team, vec![a, b], Vec::new());
    let has = |needle: &str| texts.iter().any(|(t, _)| t.contains(needle));
    assert!(has("#opus-1"), "{texts:?}");
    assert!(has("#sonnet-1"), "{texts:?}");
    assert!(has("~42 tok/s"), "{texts:?}");
    assert!(has("~195 tok/s"), "{texts:?}");
}

#[test]
fn a_team_feed_member_row_disappears_once_its_rate_is_over_two_seconds_old() {
    let old = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_secs(3))
        .expect("monotonic clock has 3s of history");
    let texts = painted(MultiTab::Team, rate_member("opus-1", Some((130.0, old))));
    let has = |needle: &str| texts.iter().any(|(t, _)| t.contains(needle));
    assert!(!has("~130 tok/s"), "{texts:?}");
    assert!(!has(crate::i18n::EN.windows.multi_responding), "{texts:?}");
    assert!(
        has(crate::i18n::EN.windows.multi_team_ready),
        "idle team welcome should replace the expired row: {texts:?}"
    );
}

#[test]
fn the_team_feed_marks_prompts_that_were_queued_or_steered() {
    use xade_core::Delivery;
    let user = |delivery| TeamMessageKind::User {
        target: None,
        delivery,
    };
    let mut member = crate::chat::composer::test_support::vm(String::new());
    member.session.agent_handle = Some("opus-1".into());
    let texts = painted_with(
        MultiTab::Team,
        member,
        vec![
            (user(None), "plain prompt"),
            (user(Some(Delivery::Queued)), "queued prompt"),
            (user(Some(Delivery::Steered)), "steered prompt"),
        ],
    );
    let t = &crate::i18n::EN.chat;
    let count = |label: &str| texts.iter().filter(|(s, _)| s == label).count();
    assert_eq!(count(t.bubble_queued), 1, "{texts:?}");
    assert_eq!(count(t.bubble_steering), 1, "{texts:?}");
}

/// The header's team controls over one member of a saved team, in a harness.
struct TeamHeader {
    vm: MultiSessionVm,
    members: HashMap<SessionId, SessionVm>,
    tx: tokio::sync::mpsc::UnboundedSender<ManagerCmd>,
    rx: tokio::sync::mpsc::UnboundedReceiver<ManagerCmd>,
}

fn team_header() -> egui_kittest::Harness<'static, TeamHeader> {
    let mut member = crate::chat::composer::test_support::vm(String::new());
    member.session.agent_handle = Some("opus-1".into());
    let sid = member.session.id;
    let now = member.session.created_at;
    let multi = MultiSession {
        id: xade_core::MultiSessionId::new(),
        workspace_id: member.session.workspace_id,
        title: "t".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: Some(xade_core::TeamId::new()),
        archived: false,
    };
    let mut vm = MultiSessionVm::new(multi, "/tmp".into(), vec![sid], Vec::new());
    vm.saved_team = Some(TeamRef {
        id: vm.multi.team_id.unwrap(),
        name: "Crew".into(),
    });
    let members = HashMap::from([(sid, member)]);
    vm.saved_roster = teams::live_roster(&vm.member_ids, &members, None);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let state = TeamHeader {
        vm,
        members,
        tx,
        rx,
    };
    let mut h = egui_kittest::Harness::builder()
        .with_size([600.0, 200.0])
        .with_context_setup(crate::settings::theme::apply)
        .build_ui_state(
            |ui, w: &mut TeamHeader| {
                let env = Env {
                    presnap: None,
                    workspace_last_edit: None,
                    app_started_at: time::OffsetDateTime::UNIX_EPOCH,
                    cmd_tx: &w.tx,
                    providers: &[],
                    fork_targets: &[],
                    send_mode: SendMode::Queue,
                    send_on_enter: false,
                    break_all: true,
                    ide_context: None,
                    focused: false,
                    media: &Default::default(),
                };
                toolbar::team_controls(ui, &mut w.vm, &w.members, &env);
            },
            state,
        );
    h.run();
    h
}

#[test]
fn saving_a_session_to_its_team_is_off_until_something_changed() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let tw = &crate::i18n::EN.windows;
    let mut h = team_header();
    h.get_by_label(&icons::with(icons::MULTI, "Crew")).click();
    h.run();
    let disabled = |h: &egui_kittest::Harness<'_, TeamHeader>| {
        h.get_by_label(tw.multi_save_to_team)
            .accesskit_node()
            .is_disabled()
    };
    // The roster is the team's, even though the member has no chosen name.
    assert!(disabled(&h));

    let sid = h.state().vm.member_ids[0];
    h.state_mut().members.get_mut(&sid).unwrap().session.effort = Effort::High;
    h.run();
    assert!(!disabled(&h));

    h.get_by_label(tw.multi_save_to_team).click();
    h.run();
    let Ok(ManagerCmd::SaveTeam(team)) = h.state_mut().rx.try_recv() else {
        panic!("the team was not saved");
    };
    assert_eq!(team.members[0].effort, Effort::High);
    assert!(h.state().vm.save_sent.is_some());
}

#[test]
fn the_header_says_the_team_was_saved_for_a_few_seconds() {
    use egui_kittest::kittest::Queryable;
    let tw = &crate::i18n::EN.windows;
    let mut h = team_header();
    assert!(h.query_by_label(tw.multi_team_saved).is_none());

    // Another roster than the one asked for confirms nothing.
    let sid = h.state().vm.member_ids[0];
    h.state_mut().members.get_mut(&sid).unwrap().session.effort = Effort::High;
    let asked = teams::live_roster(&[sid], &h.state().members, None);
    h.state_mut().vm.save_sent = Some(asked.clone());
    let unchanged = h.state().vm.saved_roster.clone();
    h.state_mut().vm.confirm_team_saved(&unchanged);
    h.run();
    assert!(h.query_by_label(tw.multi_team_saved).is_none());

    h.state_mut().vm.confirm_team_saved(&asked);
    h.run();
    assert!(h.query_by_label(tw.multi_team_saved).is_some());

    let past = TEAM_SAVED_FOR + std::time::Duration::from_secs(1);
    h.state_mut().vm.team_saved_at = std::time::Instant::now().checked_sub(past);
    h.run();
    assert!(h.query_by_label(tw.multi_team_saved).is_none());
}

#[test]
fn the_handle_popup_keeps_names_side_by_side_after_a_shorter_list() {
    let state = (team_header().into_state().vm, vec!["flash".to_string()]);
    let mut h = egui_kittest::Harness::builder()
        .with_size([600.0, 300.0])
        .with_context_setup(crate::settings::theme::apply)
        .build_ui_state(
            |ui, (vm, matches): &mut (MultiSessionVm, Vec<String>)| {
                let input_box =
                    egui::Rect::from_min_size(egui::pos2(20.0, 200.0), [500.0, 60.0].into());
                input::handle_popup(ui, vm, matches, input_box);
            },
            state,
        );
    h.run();
    // The picker showed one short match; the longer names that come back need more room.
    let names = ["flash", "sonnet", "a-handle-of-24-characters"];
    h.state_mut().1 = names.map(String::from).to_vec();
    h.run();
    let mut rows = Vec::new();
    for clipped in &h.output().shapes {
        if let egui::Shape::Text(t) = &clipped.shape {
            rows.push((t.galley.text().to_string(), t.galley.rows.len(), t.pos));
        }
    }
    let texts: Vec<_> = rows
        .iter()
        .map(|(t, lines, _)| (t.clone(), *lines))
        .collect();
    assert_eq!(texts, names.map(|n| (format!("#{n}"), 1)));
    assert!(
        rows.windows(2)
            .all(|w| w[0].2.y == w[1].2.y && w[0].2.x < w[1].2.x),
        "{rows:?}"
    );
}

#[test]
fn team_cache_warning_lists_only_expired_idle_members() {
    let now = time::OffsetDateTime::now_utc();
    let old = now - time::Duration::hours(2);
    let mk = |handle: &str, tokens: u64, at: time::OffsetDateTime| {
        let mut m = crate::chat::composer::test_support::vm(String::new());
        m.session.agent_handle = Some(handle.into());
        m.session.usage.context_tokens_used = tokens;
        m.messages.push(xade_core::Message {
            id: uuid::Uuid::new_v4(),
            session_id: m.session.id,
            seq: 1,
            role: Role::Assistant,
            content_text: "reply".into(),
            thinking_text: None,
            tool_name: None,
            tool_use_id: None,
            tool_payload_json: None,
            is_error: false,
            created_at: at,
            provider_id: Some(ProviderId::Claude),
            sender_handle: None,
        });
        m
    };
    let expired = mk("opus-1", 50_000, old);
    let warm = mk("sonnet-1", 50_000, now);
    let empty = mk("haiku-1", 0, old);
    let mut closed = mk("neon-1", 50_000, old);
    closed.status = SessionStatus::Closed;
    let ids = vec![
        expired.session.id,
        warm.session.id,
        empty.session.id,
        closed.session.id,
    ];
    let multi = MultiSession {
        id: xade_core::MultiSessionId::new(),
        workspace_id: expired.session.workspace_id,
        title: "t".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
    };
    let vm = MultiSessionVm::new(multi, "/tmp".into(), ids.clone(), Vec::new());
    let members = HashMap::from([
        (ids[0], expired),
        (ids[1], warm),
        (ids[2], empty),
        (ids[3], closed),
    ]);
    let note = cache_expired_note(&vm, &members, now).expect("expired member warning");
    assert!(note.contains("#opus-1"), "{note}");
    assert!(!note.contains("#sonnet-1"), "{note}");
    assert!(!note.contains("#haiku-1"), "{note}");
    assert!(!note.contains("#neon-1"), "{note}");
}

struct TeamInput {
    vm: MultiSessionVm,
    members: HashMap<SessionId, SessionVm>,
    cache: CommonMarkCache,
    tx: tokio::sync::mpsc::UnboundedSender<ManagerCmd>,
}

#[test]
fn the_team_checks_switch_toggles_every_member_and_sends_the_command() {
    use egui_kittest::kittest::Queryable;
    let t = &crate::i18n::EN.chat;
    let mut opus = crate::chat::composer::test_support::vm(String::new());
    opus.session.agent_handle = Some("opus-1".into());
    let mut sonnet = crate::chat::composer::test_support::vm(String::new());
    sonnet.session.agent_handle = Some("sonnet-1".into());
    let ids = vec![opus.session.id, sonnet.session.id];
    let now = opus.session.created_at;
    let multi = MultiSession {
        id: xade_core::MultiSessionId::new(),
        workspace_id: opus.session.workspace_id,
        title: "t".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
    };
    let vm = MultiSessionVm::new(multi, "/tmp".into(), ids.clone(), Vec::new());
    let members = HashMap::from([(opus.session.id, opus), (sonnet.session.id, sonnet)]);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let state = TeamInput {
        vm,
        members,
        cache: CommonMarkCache::default(),
        tx,
    };
    let mut h = egui_kittest::Harness::builder()
        .with_size([700.0, 600.0])
        .with_context_setup(crate::settings::theme::apply)
        .build_ui_state(
            move |ui, w: &mut TeamInput| {
                let media = Default::default();
                let env = Env {
                    presnap: None,
                    workspace_last_edit: None,
                    app_started_at: time::OffsetDateTime::UNIX_EPOCH,
                    cmd_tx: &w.tx,
                    providers: &[],
                    fork_targets: &[],
                    send_mode: SendMode::Queue,
                    send_on_enter: false,
                    break_all: true,
                    ide_context: None,
                    focused: false,
                    media: &media,
                };
                show(ui, &mut w.vm, &mut w.members, &mut w.cache, &env);
            },
            state,
        );
    h.run_steps(3);
    assert!(h.query_by_label_contains(t.checks_on).is_some());
    h.get_by_label_contains(t.checks_on).click();
    h.run_steps(2);
    assert!(h
        .state()
        .members
        .values()
        .all(|m| !m.session.checks_enabled));
    assert!(h.query_by_label_contains(t.checks_off).is_some());
    let mut toggled = Vec::new();
    while let Ok(cmd) = rx.try_recv() {
        if let ManagerCmd::SetChecksEnabled { session_id, on } = cmd {
            assert!(!on);
            toggled.push(session_id);
        }
    }
    toggled.sort_by_key(|id| id.0);
    let mut expected = ids;
    expected.sort_by_key(|id| id.0);
    assert_eq!(toggled, expected);
}
