//! Unit tests of `multi`.

#![allow(clippy::unwrap_used)]

use super::*;

#[test]
fn handle_completion_and_target_prefix_stripping() {
    let handles = vec!["opus-1".into(), "sonnet-1".into(), "neon-1".into()];
    assert_eq!(handle_completions("@", &handles), handles);
    assert_eq!(handle_completions("@so", &handles), ["sonnet-1"]);
    assert!(handle_completions("@opus-1: hi", &handles).is_empty());
    assert!(handle_completions("hello", &handles).is_empty());

    let mut input = "@opus-1: plan feature x".to_string();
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
    painted_roles(tab, member_vms, team, Vec::new())
}

/// Like [`painted_members`], in a chat with these `roles`.
fn painted_roles(
    tab: MultiTab,
    member_vms: Vec<SessionVm>,
    team: Vec<(TeamMessageKind, &str)>,
    roles: Vec<xade_core::MemberRole>,
) -> Vec<(String, egui::Rect)> {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let env = Env {
        presnap: None,
        member_checks: None,
        workspace_last_edit: None,
        app_started_at: time::OffsetDateTime::UNIX_EPOCH,
        checks_loading: false,
        bridge: &crate::app::Bridge::for_test(),
        take_local_prints: false,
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
        roles,
        style: None,

        inline_instructions: None,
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
    let member = at("opus-1");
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
fn the_leads_tab_comes_right_after_team_without_a_star() {
    let row = |roles: &[(&str, &str)]| -> Vec<String> {
        let vms = ["opus-1", "neon-1", "flash-1"]
            .into_iter()
            .map(|handle| {
                let mut vm = crate::chat::composer::test_support::vm(String::new());
                vm.session.id = SessionId::new();
                vm.session.agent_handle = Some(handle.into());
                vm
            })
            .collect();
        let roles = roles
            .iter()
            .map(|(handle, role)| xade_core::MemberRole {
                handle: handle.to_string(),
                role: role.to_string(),
            })
            .collect();
        let texts = painted_roles(MultiTab::Team, vms, Vec::new(), roles);
        let team = texts
            .iter()
            .filter(|(t, _)| t == "Team")
            .map(|(_, r)| *r)
            .min_by(|a, b| a.min.y.total_cmp(&b.min.y))
            .unwrap();
        let mut tabs: Vec<_> = texts
            .into_iter()
            .filter(|(t, r)| {
                (r.center().y - team.center().y).abs() < 8.0
                    && (t == "Team" || t == icons::STAR || t.ends_with("-1"))
            })
            .collect();
        tabs.sort_by(|a, b| a.1.min.x.total_cmp(&b.1.min.x));
        assert!(tabs.iter().all(|(_, r)| r.max.x <= 700.0), "{tabs:?}");
        tabs.into_iter().map(|(t, _)| t).collect()
    };
    assert_eq!(
        row(&[("neon-1", "Lead"), ("opus-1", "Reviewer")]),
        ["Team", "neon-1", "opus-1", "flash-1"]
    );
    // Without a Lead the row is as it always was.
    assert_eq!(
        row(&[("neon-1", "Builder")]),
        ["Team", "opus-1", "neon-1", "flash-1"]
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
        find(&texts, "Cache expired for @opus-1").is_some(),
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
        find(&texts, "Cache expired for @opus-1").is_some(),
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
        member_checks: None,
        workspace_last_edit: None,
        app_started_at: time::OffsetDateTime::UNIX_EPOCH,
        checks_loading: false,
        bridge: &crate::app::Bridge::for_test(),
        take_local_prints: false,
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
        roles: Vec::new(),
        style: None,

        inline_instructions: None,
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
            delivery: None,
            requested: Vec::new(),
        },
        "zzbroadcast_ignore",
    ));
    step(&mut vm, &mut members, vec![], "zzbroadcast_ignore");
    assert!(
        !visible(step(&mut vm, &mut members, vec![], "zzbroadcast_ignore")),
        "broadcast must not pull a scrolled-up reader down"
    );

    // 3. Individual `@opus-1:` prompt while scrolled up jumps to the bottom and re-arms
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
        "individual @handle prompt jumps to bottom"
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
            starts_turn: false,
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
        roles: Vec::new(),
        style: None,

        inline_instructions: None,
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
            roles: Vec::new(),
            style: None,

            inline_instructions: None,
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
        role: String::new(),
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
            roles: Vec::new(),
            style: None,

            inline_instructions: None,
        },
        "/tmp".into(),
        Vec::new(),
        Vec::new(),
    );
    vm.saved_roster = vec![member("claude-sonnet-4-6", "gone", true)];
    vm.init_sticky_target(&handles);
    assert_eq!(vm.sticky_to, None);
}

#[test]
fn the_sticky_target_prefers_a_live_chat_lead_and_falls_back_to_the_star() {
    let multi = |roles: Vec<xade_core::MemberRole>| MultiSession {
        id: xade_core::MultiSessionId::new(),
        workspace_id: xade_core::WorkspaceId::new(),
        title: "t".into(),
        preview_snippet: String::new(),
        created_at: time::OffsetDateTime::now_utc(),
        updated_at: time::OffsetDateTime::now_utc(),
        team_id: None,
        archived: false,
        roles,
        style: None,

        inline_instructions: None,
    };
    let handles = vec!["boss".to_string(), "opus-1".to_string()];
    let member = |model: &str, name: &str, lead: bool| SavedTeamMember {
        provider_id: ProviderId::Claude,
        model_id: model.into(),
        effort: Effort::Default,
        name: name.into(),
        lead,
        role: String::new(),
    };
    let star = vec![
        member("claude-sonnet-4-6", "boss", true),
        member("claude-opus-4-6", "", false),
    ];

    // Chat Lead wins over the saved star when live.
    let mut vm = MultiSessionVm::new(
        multi(vec![xade_core::MemberRole {
            handle: "opus-1".into(),
            role: "Lead".into(),
        }]),
        "/tmp".into(),
        Vec::new(),
        Vec::new(),
    );
    vm.saved_roster = star.clone();
    vm.init_sticky_target(&handles);
    assert_eq!(vm.sticky_to.as_deref(), Some("opus-1"));

    // Lead role not live falls back to the live saved star, and with neither stays All.
    let mut vm = MultiSessionVm::new(
        multi(vec![xade_core::MemberRole {
            handle: "gone".into(),
            role: "Lead".into(),
        }]),
        "/tmp".into(),
        Vec::new(),
        Vec::new(),
    );
    vm.saved_roster = star;
    vm.init_sticky_target(&handles);
    assert_eq!(vm.sticky_to.as_deref(), Some("boss"));

    let mut vm = MultiSessionVm::new(
        multi(vec![xade_core::MemberRole {
            handle: "opus-1".into(),
            role: "Builder".into(),
        }]),
        "/tmp".into(),
        Vec::new(),
        Vec::new(),
    );
    vm.init_sticky_target(&handles);
    assert_eq!(vm.sticky_to, None);
}

#[test]
fn feed_carries_requested_and_marks_a_lead_message_delivered_to_nobody() {
    let now = time::OffsetDateTime::now_utc();
    let mut vm = MultiSessionVm::new(
        MultiSession {
            id: xade_core::MultiSessionId::new(),
            workspace_id: xade_core::WorkspaceId::new(),
            title: "t".into(),
            preview_snippet: String::new(),
            created_at: now,
            updated_at: now,
            team_id: None,
            archived: false,
            roles: vec![xade_core::MemberRole {
                handle: "lead".into(),
                role: "Lead".into(),
            }],
            style: None,

            inline_instructions: None,
        },
        "/tmp".into(),
        Vec::new(),
        Vec::new(),
    );
    let msg = |seq, kind| TeamMessage {
        id: uuid::Uuid::new_v4(),
        multi_session_id: vm.multi.id,
        seq,
        kind,
        content_text: "text".into(),
        created_at: now,
    };
    vm.team_messages = vec![
        msg(
            1,
            TeamMessageKind::Broadcast {
                sender_handle: "flash".into(),
                sender_provider: ProviderId::Claude,
                targets: vec!["lead".into()],
                delivery: None,
                requested: vec!["peer".into()],
            },
        ),
        msg(
            2,
            TeamMessageKind::Broadcast {
                sender_handle: "lead".into(),
                sender_provider: ProviderId::Claude,
                targets: vec!["lead".into()],
                delivery: None,
                requested: Vec::new(),
            },
        ),
    ];
    let members = HashMap::new();
    let feed = collect_combined_feed(&vm, &members);
    assert!(matches!(
        &feed[0].kind,
        CombinedKind::Broadcast {
            requested,
            undelivered,
            ..
        } if requested == &["peer".to_string()] && !undelivered
    ));
    assert!(matches!(
        &feed[1].kind,
        CombinedKind::Broadcast {
            undelivered: true,
            ..
        }
    ));

    // A chat without a Lead keeps today's label for the same row.
    vm.multi.roles.clear();
    let feed = collect_combined_feed(&vm, &members);
    assert!(matches!(
        &feed[1].kind,
        CombinedKind::Broadcast {
            undelivered: false,
            ..
        }
    ));
}

/// Frame cost of a Team feed of 3 members × 150 messages with broadcasts; see `crate::bench`.
#[test]
#[ignore = "measurement, run on --release"]
fn bench_team_feed_3_members_150_messages() {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let media = Default::default();
    let env = Env {
        presnap: None,
        member_checks: None,
        workspace_last_edit: None,
        app_started_at: time::OffsetDateTime::UNIX_EPOCH,
        checks_loading: false,
        bridge: &crate::app::Bridge::for_test(),
        take_local_prints: false,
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
                    "{}\n\n<broadcast>\nupdate {i} from @{handle}\n</broadcast>",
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
                starts_turn: false,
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
        roles: Vec::new(),
        style: None,

        inline_instructions: None,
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
    assert!(has("@opus-1"), "{texts:?}");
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
    assert!(has("@opus-1"), "{texts:?}");
    assert!(has("@sonnet-1"), "{texts:?}");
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

#[test]
fn the_team_feed_marks_steered_broadcasts() {
    use xade_core::Delivery;
    let broadcast = |delivery| TeamMessageKind::Broadcast {
        sender_handle: "opus-1".into(),
        sender_provider: ProviderId::Claude,
        targets: vec!["sonnet-1".into()],
        delivery,
        requested: Vec::new(),
    };
    let mut member = crate::chat::composer::test_support::vm(String::new());
    member.session.agent_handle = Some("opus-1".into());
    let texts = painted_with(
        MultiTab::Team,
        member,
        vec![
            (broadcast(None), "plain broadcast"),
            (broadcast(Some(Delivery::Steered)), "steered broadcast"),
        ],
    );
    let t = &crate::i18n::EN.chat;
    let count = |label: &str| texts.iter().filter(|(s, _)| s == label).count();
    assert_eq!(count(t.bubble_steering), 1, "{texts:?}");
    assert_eq!(count(t.bubble_queued), 0, "{texts:?}");
}

struct PillState {
    vm: MultiSessionVm,
    members: HashMap<SessionId, SessionVm>,
    cache: CommonMarkCache,
    media: crate::chat::media::MediaCache,
    tx: tokio::sync::mpsc::UnboundedSender<ManagerCmd>,
    rx: tokio::sync::mpsc::UnboundedReceiver<ManagerCmd>,
}

fn team_user_message(delivery: Option<xade_core::Delivery>) -> TeamMessageKind {
    TeamMessageKind::User {
        target: None,
        delivery,
    }
}

fn team_broadcast_message(delivery: Option<xade_core::Delivery>) -> TeamMessageKind {
    TeamMessageKind::Broadcast {
        sender_handle: "opus-1".into(),
        sender_provider: ProviderId::Claude,
        targets: vec![],
        delivery,
        requested: Vec::new(),
    }
}

/// Builds a team window harness with `messages` in its feed and `pending` indices waiting.
fn pill_harness(
    messages: Vec<TeamMessageKind>,
    pending: &[usize],
) -> (egui_kittest::Harness<'static, PillState>, Vec<uuid::Uuid>) {
    let mut member = crate::chat::composer::test_support::vm(String::new());
    member.session.agent_handle = Some("opus-1".into());
    let sid = member.session.id;
    let now = member.session.created_at;
    let multi = MultiSession {
        id: MultiSessionId::new(),
        workspace_id: member.session.workspace_id,
        title: "t".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
        roles: Vec::new(),
        style: None,

        inline_instructions: None,
    };
    let team_messages: Vec<TeamMessage> = messages
        .into_iter()
        .enumerate()
        .map(|(i, kind)| TeamMessage {
            id: uuid::Uuid::new_v4(),
            multi_session_id: multi.id,
            seq: i as i64 + 1,
            kind,
            content_text: format!("message {i}"),
            created_at: now + time::Duration::seconds(i as i64),
        })
        .collect();
    let ids: Vec<uuid::Uuid> = team_messages.iter().map(|m| m.id).collect();
    let mut vm = MultiSessionVm::new(multi, "/tmp".into(), vec![sid], team_messages);
    vm.pending_messages = pending.iter().map(|&i| ids[i]).collect();
    let members = HashMap::from([(sid, member)]);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let state = PillState {
        vm,
        members,
        cache: Default::default(),
        media: Default::default(),
        tx,
        rx,
    };
    let mut h = egui_kittest::Harness::builder()
        .with_size([700.0, 600.0])
        .with_context_setup(crate::settings::theme::apply)
        .build_ui_state(
            |ui, w: &mut PillState| {
                ui.painter().rect_filled(
                    ui.max_rect(),
                    egui::CornerRadius::ZERO,
                    crate::settings::background::body_fill(ui.ctx()),
                );
                let env = Env {
                    presnap: None,
                    member_checks: None,
                    workspace_last_edit: None,
                    app_started_at: time::OffsetDateTime::UNIX_EPOCH,
                    checks_loading: false,
                    bridge: &crate::app::Bridge::for_test(),
                    take_local_prints: false,
                    cmd_tx: &w.tx,
                    providers: &[],
                    fork_targets: &[],
                    send_mode: SendMode::Queue,
                    send_on_enter: false,
                    break_all: true,
                    ide_context: None,
                    focused: true,
                    media: &w.media,
                };
                show(ui, &mut w.vm, &mut w.members, &mut w.cache, &env);
            },
            state,
        );
    h.run_steps(3);
    (h, ids)
}

#[test]
fn pending_team_feed_messages_show_a_clickable_steer_pill() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    use xade_core::Delivery;
    let t = &crate::i18n::EN.chat;
    let (mut h, ids) = pill_harness(
        vec![
            team_user_message(Some(Delivery::Queued)),
            team_broadcast_message(Some(Delivery::Queued)),
            team_user_message(Some(Delivery::Queued)),
        ],
        &[0, 1],
    );
    let buttons = |h: &egui_kittest::Harness<'static, PillState>| {
        let mut rects: Vec<_> = h
            .query_all_by_label(t.bubble_queued)
            .filter(|node| node.accesskit_node().role() == Role::Button)
            .map(|node| node.rect())
            .collect();
        rects.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
        rects
    };
    let pills = buttons(&h);
    assert_eq!(pills.len(), 2, "only waiting messages are pills");
    let labels = h
        .query_all_by_label(t.bubble_queued)
        .filter(|node| node.accesskit_node().role() == Role::Label)
        .count();
    assert_eq!(
        labels, 1,
        "a delivered queued prompt keeps its static badge"
    );

    for (pill, id) in pills.iter().zip(&ids) {
        h.hover_at(pill.center());
        h.run_steps(1);
        assert!(
            h.query_by_label(t.composer_steer).is_some(),
            "hover offers Steer"
        );
        h.get_by_label(t.composer_steer).click();
        h.run_steps(1);
        match h.state_mut().rx.try_recv().expect("click sends a steer") {
            ManagerCmd::SteerTeamMessage {
                multi_id,
                message_id,
            } => {
                assert_eq!(message_id, *id);
                assert_eq!(multi_id, h.state().vm.multi.id);
            }
            _ => panic!("unexpected command"),
        }
    }
}

#[test]
fn the_queued_steer_pill_keeps_the_bubble_header_still_on_hover() {
    use egui_kittest::kittest::Queryable;
    use xade_core::Delivery;
    let t = &crate::i18n::EN.chat;
    let tw = &crate::i18n::EN.windows;
    let (mut h, _) = pill_harness(
        vec![
            team_user_message(Some(Delivery::Queued)),
            team_broadcast_message(Some(Delivery::Queued)),
        ],
        &[0, 1],
    );
    let mut pills: Vec<_> = h
        .query_all_by_label(t.bubble_queued)
        .map(|node| node.rect())
        .collect();
    pills.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
    assert_eq!(pills.len(), 2);
    let user_header = h.get_by_label(tw.multi_to_all).rect();
    let broadcast_header = h.get_by_label(&(tw.multi_to_team)("opus-1")).rect();
    for (pill, header) in pills.iter().zip([user_header, broadcast_header]) {
        h.hover_at(pill.center());
        h.run_steps(1);
        let steered = h.get_by_label(t.composer_steer).rect();
        assert_eq!(steered, *pill, "the pill keeps its size and place");
        let now_header = if header == user_header {
            h.get_by_label(tw.multi_to_all).rect()
        } else {
            h.get_by_label(&(tw.multi_to_team)("opus-1")).rect()
        };
        assert_eq!(now_header, header, "the bubble header does not move");
    }
}

#[test]
#[ignore = "writes queued steer pill screenshots when XADE_SHOT_DIR is set"]
fn queued_steer_pill_screenshots() {
    use egui_kittest::kittest::Queryable;
    use xade_core::Delivery;
    let Some(dir) = std::env::var_os("XADE_SHOT_DIR").map(PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    let t = &crate::i18n::EN.chat;
    for (name, mode) in [("dark", theme::Mode::Dark), ("light", theme::Mode::Light)] {
        theme::set_palette(mode, theme::Palette::preset(mode));
        let (mut h, _) = pill_harness(
            vec![
                team_user_message(Some(Delivery::Queued)),
                team_broadcast_message(Some(Delivery::Queued)),
            ],
            &[0, 1],
        );
        crate::chat::conversation::card_cases::save_png(
            &mut h,
            &dir.join(format!("queued-steer-{name}-rest.png")),
        );
        let mut pills: Vec<_> = h
            .query_all_by_label(t.bubble_queued)
            .map(|node| node.rect())
            .collect();
        pills.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
        h.hover_at(pills[0].center());
        h.run_steps(1);
        crate::chat::conversation::card_cases::save_png(
            &mut h,
            &dir.join(format!("queued-steer-{name}-hover.png")),
        );
    }
    theme::set_palette(theme::Mode::Dark, theme::Palette::preset(theme::Mode::Dark));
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
        roles: Vec::new(),
        style: None,

        inline_instructions: None,
    };
    let mut vm = MultiSessionVm::new(multi, "/tmp".into(), vec![sid], Vec::new());
    vm.saved_team = Some(TeamRef {
        id: vm.multi.team_id.unwrap(),
        name: "Crew".into(),
    });
    let members = HashMap::from([(sid, member)]);
    vm.saved_roster = teams::live_roster(&vm.member_ids, &members, None, &vm.multi.roles, false);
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
                    member_checks: None,
                    workspace_last_edit: None,
                    app_started_at: time::OffsetDateTime::UNIX_EPOCH,
                    checks_loading: false,
                    bridge: &crate::app::Bridge::for_test(),
                    take_local_prints: false,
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
    assert!(h.state().vm.saved_roster[0].name.is_empty());
    assert!(!h.state().vm.saved_bare_handles);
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
    assert!(!team.bare_handles, "an older team must stay on -1 handles");
    assert!(h.state().vm.save_sent.is_some());
}

#[test]
fn saving_changes_to_the_team_keeps_its_style() {
    use egui_kittest::kittest::Queryable;
    let tw = &crate::i18n::EN.windows;
    let mut h = team_header();
    h.state_mut().vm.saved_style = Some(xade_core::TeamStyle::PlanTogetherFirst);
    h.state_mut().vm.saved_builders_use_worktrees = true;
    let sid = h.state().vm.member_ids[0];
    h.state_mut().members.get_mut(&sid).unwrap().session.effort = Effort::High;
    h.get_by_label(&icons::with(icons::MULTI, "Crew")).click();
    h.run();
    h.get_by_label(tw.multi_save_to_team).click();
    h.run();
    let Ok(ManagerCmd::SaveTeam(team)) = h.state_mut().rx.try_recv() else {
        panic!("the team was not saved");
    };
    assert_eq!(team.style, Some(xade_core::TeamStyle::PlanTogetherFirst));
    assert!(team.builders_use_worktrees);
    assert!(!team.bare_handles);
    assert_eq!(team.members[0].effort, Effort::High);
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
    let asked = teams::live_roster(
        &[sid],
        &h.state().members,
        None,
        &h.state().vm.multi.roles,
        false,
    );
    h.state_mut().vm.save_sent = Some(asked.clone());
    let unchanged = h.state().vm.saved_roster.clone();
    h.state_mut().vm.confirm_team_saved(&unchanged, false);
    h.run();
    assert!(h.query_by_label(tw.multi_team_saved).is_none());

    h.state_mut().vm.confirm_team_saved(&asked, false);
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
    assert_eq!(texts, names.map(|n| (format!("@{n}"), 1)));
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
            starts_turn: false,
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
        roles: Vec::new(),
        style: None,

        inline_instructions: None,
    };
    let vm = MultiSessionVm::new(multi, "/tmp".into(), ids.clone(), Vec::new());
    let members = HashMap::from([
        (ids[0], expired),
        (ids[1], warm),
        (ids[2], empty),
        (ids[3], closed),
    ]);
    let note = cache_expired_note(&vm, &members, now).expect("expired member warning");
    assert!(note.contains("@opus-1"), "{note}");
    assert!(!note.contains("@sonnet-1"), "{note}");
    assert!(!note.contains("@haiku-1"), "{note}");
    assert!(!note.contains("@neon-1"), "{note}");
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
        roles: Vec::new(),
        style: None,

        inline_instructions: None,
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
                    member_checks: None,
                    workspace_last_edit: None,
                    app_started_at: time::OffsetDateTime::UNIX_EPOCH,
                    checks_loading: false,
                    bridge: &crate::app::Bridge::for_test(),
                    take_local_prints: false,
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
    assert!(h.query_by_label(t.checks_switch_on_tip).is_some());
    h.get_by_label(t.checks_switch_on_tip).click();
    h.run_steps(2);
    assert!(h
        .state()
        .members
        .values()
        .all(|m| !m.session.checks_enabled));
    assert!(h.query_by_label(t.checks_switch_off_tip).is_some());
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

struct TeamCaseState {
    vm: MultiSessionVm,
    members: HashMap<SessionId, SessionVm>,
    cache: CommonMarkCache,
    media: crate::chat::media::MediaCache,
    workspace_last_edit: Option<xade_proof::LastEdit>,
    tx: tokio::sync::mpsc::UnboundedSender<ManagerCmd>,
    _rx: tokio::sync::mpsc::UnboundedReceiver<ManagerCmd>,
}

fn team_case_harness(
    member: SessionVm,
    workspace_last_edit: Option<xade_proof::LastEdit>,
) -> egui_kittest::Harness<'static, TeamCaseState> {
    team_case_harness_members(vec![member], None, workspace_last_edit)
}

fn team_case_harness_members(
    member_vms: Vec<SessionVm>,
    active_tab: Option<MultiTab>,
    workspace_last_edit: Option<xade_proof::LastEdit>,
) -> egui_kittest::Harness<'static, TeamCaseState> {
    use xade_core::MultiSession;
    let (now, workspace_id) = member_vms
        .first()
        .map(|m| (m.session.created_at, m.session.workspace_id))
        .expect("at least one member");
    let multi = MultiSession {
        id: xade_core::MultiSessionId::new(),
        workspace_id,
        title: "t".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
        roles: Vec::new(),
        style: None,

        inline_instructions: None,
    };
    let member_ids: Vec<SessionId> = member_vms.iter().map(|m| m.session.id).collect();
    let mut vm = MultiSessionVm::new(multi, "/tmp".into(), member_ids, Vec::new());
    if let Some(tab) = active_tab {
        vm.active_tab = tab;
    }
    let members = HashMap::from_iter(member_vms.into_iter().map(|m| (m.session.id, m)));
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let state = TeamCaseState {
        vm,
        members,
        cache: CommonMarkCache::default(),
        media: Default::default(),
        workspace_last_edit,
        tx,
        _rx: rx,
    };
    let mut h = egui_kittest::Harness::builder()
        .with_size([700.0, 900.0])
        .with_context_setup(crate::settings::theme::apply)
        .build_ui_state(
            move |ui, w: &mut TeamCaseState| {
                let env = Env {
                    presnap: None,
                    member_checks: None,
                    workspace_last_edit: w.workspace_last_edit,
                    app_started_at: time::OffsetDateTime::UNIX_EPOCH,
                    checks_loading: false,
                    bridge: &crate::app::Bridge::for_test(),
                    take_local_prints: false,
                    cmd_tx: &w.tx,
                    providers: &[],
                    fork_targets: &[],
                    send_mode: SendMode::Queue,
                    send_on_enter: false,
                    break_all: true,
                    ide_context: None,
                    focused: true,
                    media: &w.media,
                };
                show(ui, &mut w.vm, &mut w.members, &mut w.cache, &env);
            },
            state,
        );
    h.run_steps(3);
    h
}

fn load_team_media(h: &mut egui_kittest::Harness<'static, TeamCaseState>) {
    for _ in 0..8 {
        let jobs = h.state().media.take_jobs();
        if jobs.is_empty() {
            h.run_steps(1);
            continue;
        }
        let ctx = h.ctx.clone();
        let loaded: Vec<_> = jobs.into_iter().filter_map(|job| job.run()).collect();
        for loaded in loaded {
            h.state().media.on_loaded(&ctx, loaded);
        }
        h.run_steps(1);
    }
    h.run_steps(2);
}

#[test]
#[ignore = "writes no-ghost card screenshots when XADE_SHOT_DIR is set"]
fn no_ghost_card_screenshots_in_team_tab() {
    use crate::chat::conversation::card_cases;
    let Some(dir) = std::env::var_os("XADE_SHOT_DIR").map(PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    crate::settings::theme::set_palette(
        crate::settings::theme::Mode::Dark,
        crate::settings::theme::Palette::preset(crate::settings::theme::Mode::Dark),
    );
    let pictures = card_cases::Pictures::new();
    for case in card_cases::CASES {
        let mut member = crate::chat::composer::test_support::vm(String::new());
        member.session.agent_handle = Some("opus-1".into());
        if case.antigravity {
            member.session.provider_id = ProviderId::Antigravity;
        }
        member.messages = card_cases::messages(case, &pictures);
        member.status = SessionStatus::Idle;
        card_cases::apply_shared(case, &mut member);
        let mut h = team_case_harness(member, card_cases::workspace_last_edit(case));
        if card_cases::loads_media(case) {
            load_team_media(&mut h);
        }
        if case.shared_file {
            use egui_kittest::kittest::Queryable;
            h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
                .click();
            h.run_steps(2);
        }
        card_cases::save_png(&mut h, &dir.join(format!("team-{}.png", case.name)));
    }
}

#[test]
fn no_ghost_cards_case_table_in_team_tab() {
    use crate::chat::conversation::card_cases::{
        self, Expect, GroupCase, Picture, CHECK_LABEL, CHECK_NAME,
    };
    use egui_kittest::kittest::Queryable;
    let pictures = card_cases::Pictures::new();
    let t = &crate::i18n::EN.chat;
    for case in card_cases::CASES {
        let mut member = crate::chat::composer::test_support::vm(String::new());
        member.session.agent_handle = Some("opus-1".into());
        if case.antigravity {
            member.session.provider_id = ProviderId::Antigravity;
        }
        member.messages = card_cases::messages(case, &pictures);
        member.status = SessionStatus::Idle;
        card_cases::apply_shared(case, &mut member);
        let mut h = team_case_harness(member, card_cases::workspace_last_edit(case));
        if card_cases::loads_media(case) {
            load_team_media(&mut h);
        }
        let count = |label: &str| h.query_all_by_label(label).count();
        let has = |label: &str| count(label) > 0;
        let count_has = |needle: &str| h.query_all_by_label_contains(needle).count();
        let context = case.name;
        assert!(!has("0 files"), "{context}: no 0 files");
        assert!(!has("0 files changed"), "{context}: no 0 files changed");
        let show_checks = count(t.result_show_checks_files);
        let show_files = count(t.result_show_files);
        // The Team composer carries its own checks switch.
        let switches = count(t.checks_switch_on_tip) + count(t.checks_switch_off_tip);
        let card_picture = has(t.rich_canvas_open_window);
        let error = count_has("Could not load image") > 0;
        let loading = has(t.rich_loading_image);
        match case.expect {
            Expect::Full {
                picture,
                checks,
                off,
            } => {
                assert_eq!(show_checks, 1, "{context}: full card arrow");
                assert_eq!(show_files, 0, "{context}: no files-only arrow");
                assert_eq!(count("1 file"), 1, "{context}: files row");
                assert_eq!(switches, 1, "{context}: only the composer switches checks");
                assert_eq!(card_picture, picture, "{context}: card picture={picture}");
                if case.picture == Picture::Tiny {
                    assert!(has("tiny shot"), "{context}: tiny picture stays in message");
                    assert!(!has("ready shot"), "{context}: no big picture");
                } else {
                    assert_eq!(
                        count_has("ready shot") > 0,
                        picture,
                        "{context}: picture drawn={picture}"
                    );
                }
                if case.group != GroupCase::None {
                    assert!(!has("No checks reported"), "{context}: report present");
                    match case.group {
                        GroupCase::SixPassed => {
                            assert!(has("6 passed"), "{context}: passed count")
                        }
                        GroupCase::OneFailedFivePassed => {
                            assert!(has("1 failed"), "{context}: failed count");
                            assert!(has("5 passed"), "{context}: passed count");
                        }
                        GroupCase::SixOutOfDate => {
                            assert!(has("6 out of date"), "{context}: stale count")
                        }
                        GroupCase::ThreePassed => {
                            assert!(has("3 passed"), "{context}: passed count")
                        }
                        GroupCase::FiveFailed => {
                            assert!(has("5 failed"), "{context}: failed count")
                        }
                        GroupCase::None => {}
                    }
                } else if off {
                    assert!(has("Checks off"), "{context}: checks off item");
                    assert!(!has("No checks reported"), "{context}: no checks none");
                    assert_eq!(count_has(CHECK_NAME), 0, "{context}: checks off hides rows");
                } else if checks {
                    assert_eq!(count_has(CHECK_LABEL), 1, "{context}: card check row");
                    assert!(!has("No checks reported"), "{context}: report present");
                } else {
                    assert!(has("No checks reported"), "{context}: no report row");
                    assert_eq!(count_has(CHECK_NAME), 0, "{context}: no check rows");
                }
                assert_eq!(
                    error,
                    case.picture == Picture::Failed,
                    "{context}: failed picture stays in the message"
                );
                assert!(!loading, "{context}: card hides its loading picture");
            }
            Expect::DocsRow => {
                assert_eq!(show_checks, 1, "{context}: thin row arrow");
                assert_eq!(show_files, 0, "{context}: no files-only arrow");
                assert_eq!(count("1 file"), 1, "{context}: thin row files count");
                assert_eq!(count_has(CHECK_LABEL), 1, "{context}: thin row check");
                assert_eq!(switches, 1, "{context}: docs row has no shield");
                assert!(!card_picture, "{context}: no picture");
                assert!(!has("No checks reported"), "{context}: report present");
            }
            Expect::FilesRow => {
                assert_eq!(show_files, 1, "{context}: files row arrow");
                assert_eq!(show_checks, 0, "{context}: files row is not a checks row");
                assert!(has("1 file changed"), "{context}: files row title");
                assert_eq!(count_has(CHECK_NAME), 0, "{context}: no checks");
                assert_eq!(switches, 1, "{context}: files row has no shield");
                assert!(!card_picture, "{context}: no picture");
                assert!(!has("No checks reported"), "{context}: no checks row");
            }
            Expect::Nothing => {
                assert_eq!(show_checks + show_files, 0, "{context}: no card");
                assert!(!has("1 file"), "{context}: no files label");
                assert!(!has("1 file changed"), "{context}: no files title");
                assert!(!has("2 files"), "{context}: no files title");
                assert!(!has("No checks reported"), "{context}: no card row");
                assert_eq!(switches, 1, "{context}: only composer switch");
                assert!(!card_picture, "{context}: no picture");
                assert_eq!(count_has(CHECK_NAME), 0, "{context}: no loose chips");
                assert_eq!(
                    error,
                    case.picture == Picture::Failed,
                    "{context}: failed picture stays in the message"
                );
                if case.picture == Picture::Tiny {
                    assert!(has("tiny shot"), "{context}: tiny picture stays in message");
                }
                if case.picture == Picture::Loading {
                    assert!(loading, "{context}: loading stays in the message");
                }
            }
            Expect::PictureOnly => {
                assert!(card_picture, "{context}: picture-only card picture");
                assert!(has("ready shot"), "{context}: picture-only image");
                assert_eq!(show_checks + show_files, 0, "{context}: no row");
                assert!(!has("1 file"), "{context}: no files label");
                assert!(!has("No checks reported"), "{context}: no checks row");
                assert_eq!(switches, 1, "{context}: no shield");
                assert!(!has("Checks off"), "{context}: no off item");
                assert_eq!(count_has(CHECK_NAME), 0, "{context}: checks hidden");
            }
            Expect::ChipsOnly => {
                assert_eq!(show_checks + show_files, 0, "{context}: no card");
                assert_eq!(switches, 1, "{context}: only composer switch");
                assert!(!has("No checks reported"), "{context}: no card row");
                assert_eq!(count_has(CHECK_LABEL), 0, "{context}: chips not in a card");
                assert!(
                    count_has(CHECK_NAME) >= 1,
                    "{context}: chips in the message"
                );
            }
            Expect::OlderReported => {
                assert_eq!(show_checks, 2, "{context}: thin row and full card arrows");
                assert_eq!(show_files, 0, "{context}: no files-only arrow");
                assert_eq!(count("1 file"), 2, "{context}: both rows list their file");
                assert_eq!(
                    count_has(CHECK_LABEL),
                    1,
                    "{context}: older row keeps its check"
                );
                assert_eq!(switches, 1, "{context}: only the composer switches checks");
                assert!(has("No checks reported"), "{context}: newer full card");
                assert!(!card_picture, "{context}: no card picture");
                assert!(
                    has("ready shot"),
                    "{context}: older picture back in message"
                );
                assert!(
                    !has("1 file changed"),
                    "{context}: older reported row is a thin row"
                );
            }
            Expect::OlderFiles => {
                assert_eq!(show_checks, 1, "{context}: newer full card arrow");
                assert_eq!(show_files, 1, "{context}: older files row arrow");
                assert_eq!(count("1 file"), 1, "{context}: newer full card files");
                assert_eq!(count("1 file changed"), 1, "{context}: older files row");
                assert_eq!(count_has(CHECK_NAME), 0, "{context}: no checks");
                assert_eq!(switches, 1, "{context}: only the composer switches checks");
                assert!(has("No checks reported"), "{context}: newer full card");
                assert!(!card_picture, "{context}: no card picture");
                assert!(
                    has("ready shot"),
                    "{context}: older picture back in message"
                );
            }
        }
        if case.shared_file {
            h.get_by_label(t.result_show_checks_files).click();
            h.run_steps(2);
            assert!(
                h.query_all_by_label("shared").count() > 0,
                "{context}: shared tag in the file row"
            );
            assert!(
                h.query_all_by_label("a.rs").count() > 0,
                "{context}: shared file row shown"
            );
        }
    }
}

/// Role, second, text, and a tool's name and payload.
type Said = (
    Role,
    i64,
    &'static str,
    Option<(&'static str, &'static str)>,
);

/// The Team feed ends a member's finished turn with the same result card its own tab shows, right
/// after its reply even when another member wrote later, and leaves no loose checks in the reply.
#[test]
fn the_team_feed_ends_a_members_turn_with_its_result_card() {
    let start = time::OffsetDateTime::UNIX_EPOCH;
    let member = |handle: &str, turn: Vec<Said>| {
        let mut vm = crate::chat::composer::test_support::vm(String::new());
        vm.session.id = SessionId::new();
        vm.session.provider_id = ProviderId::Antigravity;
        vm.session.agent_handle = Some(handle.into());
        vm.status = SessionStatus::Idle;
        for (role, at, text, tool) in turn {
            let mut m = crate::app::new_message(&vm, role, text.into(), None);
            m.created_at = start + time::Duration::seconds(at);
            if let Some((name, payload)) = tool {
                m.tool_use_id = Some(name.into());
                m.tool_payload_json = Some(payload.into());
                m.tool_name = (role == Role::ToolCall).then(|| name.into());
            }
            vm.messages.push(m);
        }
        vm
    };
    let reply =
        "Bumped the version.\n\n```checks\npass | changelog tests | Notes match | cargo test\n```";
    let neon = || {
        let mut vm = member(
            "neon",
            vec![
                (Role::User, 0, "bump it", None),
                (
                    Role::ToolCall,
                    1,
                    "",
                    Some(("run_command", r#"{"CommandLine":"cargo test"}"#)),
                ),
                (
                    Role::ToolResult,
                    2,
                    "test result: ok. 8 passed; 0 failed",
                    Some(("run_command", r#"{"exit_code":0}"#)),
                ),
                (Role::Assistant, 3, reply, None),
            ],
        );
        let last = vm.messages.last().unwrap().id;
        vm.turn_files.insert(
            last,
            crate::chat::turn_files::TurnChanges {
                files: vec![crate::chat::turn_files::TurnFile {
                    path: "/tmp/Cargo.toml".into(),
                    added: 1,
                    removed: 1,
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
        vm
    };
    let opus = member(
        "opus",
        vec![
            (Role::User, 4, "and you", None),
            (Role::Assistant, 5, "Nothing to do.", None),
        ],
    );
    let texts = painted_members(MultiTab::Team, vec![neon(), opus], Vec::new());
    let y = |needle: &str| {
        let found: Vec<f32> = texts
            .iter()
            .filter(|(t, _)| t.contains(needle))
            .map(|(_, r)| r.min.y)
            .collect();
        assert_eq!(found.len(), 1, "{needle}: {texts:?}");
        found[0]
    };
    let card = y("1 file");
    assert!(y("Bumped the version") < card && card < y("Nothing to do"));
    assert!((y("1 passed") - card).abs() < 20.0, "in the card");

    // A reopened shell-only session no longer knows the files: its ran check still gets
    // the full card without a files section.
    let mut reopened = neon();
    reopened.turn_files.clear();
    let texts = painted_members(MultiTab::Team, vec![reopened], Vec::new());
    let has = |needle: &str| texts.iter().any(|(t, _)| t.contains(needle));
    assert!(has("Bumped the version."), "{texts:?}");
    assert!(has("1 passed"), "{texts:?}");
    assert!(
        !has("changelog tests") && !has("1 file") && !has("0 files"),
        "{texts:?}"
    );

    // Not before the turn is over.
    let mut busy = neon();
    busy.status = SessionStatus::Streaming;
    let texts = painted_members(MultiTab::Team, vec![busy], Vec::new());
    assert!(
        !texts.iter().any(|(t, _)| t.contains("1 file")),
        "{texts:?}"
    );
}

#[test]
fn a_checks_only_reply_keeps_its_handle_above_the_card_in_the_team_feed() {
    let start = time::OffsetDateTime::UNIX_EPOCH;
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session.id = SessionId::new();
    vm.session.provider_id = ProviderId::Claude;
    vm.session.agent_handle = Some("neon".into());
    vm.status = SessionStatus::Idle;
    let mut add = |role, at, text: &str, tool: Option<(&str, &str)>| {
        let mut m = crate::app::new_message(&vm, role, text.into(), None);
        m.created_at = start + time::Duration::seconds(at);
        if let Some((id, payload)) = tool {
            m.tool_use_id = Some(id.into());
            m.tool_payload_json = Some(payload.into());
            m.tool_name = (role == Role::ToolCall).then(|| "Bash".into());
        }
        vm.messages.push(m);
    };
    add(Role::User, 0, "check", None);
    add(
        Role::ToolCall,
        1,
        "",
        Some(("c1", r#"{"command":"cargo test"}"#)),
    );
    add(
        Role::ToolResult,
        2,
        "test result: ok. 8 passed; 0 failed",
        Some(("c1", r#"{"exit_code":0}"#)),
    );
    add(
        Role::Assistant,
        3,
        "```checks\npass | changelog tests | Notes match | cargo test\n```",
        None,
    );
    let texts = painted_members(MultiTab::Team, vec![vm], Vec::new());
    let y = |needle: &str| {
        let found: Vec<f32> = texts
            .iter()
            .filter(|(t, _)| t == needle)
            .map(|(_, r)| r.min.y)
            .collect();
        assert_eq!(found.len(), 1, "{needle}: {texts:?}");
        found[0]
    };
    let card = y("1 passed");
    let handle = texts
        .iter()
        .filter(|(t, _)| t == "@neon")
        .map(|(_, r)| r.min.y)
        .fold(f32::INFINITY, f32::min);
    assert!(handle.is_finite(), "@neon header: {texts:?}");
    assert!(handle < card, "@neon above the card: {texts:?}");
    assert!(
        !texts.iter().any(|(t, _)| t.contains("changelog tests")),
        "checks block hidden in the message: {texts:?}"
    );
}

fn failed_checks_member(handle: &str) -> SessionVm {
    let now = time::OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(10);
    let message = |id, role, text: &str| xade_core::Message {
        id,
        session_id: SessionId::new(),
        seq: 0,
        role,
        content_text: text.into(),
        thinking_text: None,
        tool_name: None,
        tool_use_id: None,
        tool_payload_json: None,
        is_error: false,
        created_at: now,
        provider_id: None,
        sender_handle: None,
        starts_turn: false,
    };
    let mut member = crate::chat::composer::test_support::vm(String::new());
    member.session.agent_handle = Some(handle.into());
    member.status = SessionStatus::Idle;
    member.messages = vec![
        message(uuid::Uuid::new_v4(), Role::User, "go"),
        message(
            uuid::Uuid::new_v4(),
            Role::Assistant,
            "done\n\n```checks\nfail | tests | Tests | cargo test\n```",
        ),
    ];
    member.local_check_error = Some(crate::app::local_check::LocalCheckError {
        name: "tests".into(),
        message: "Could not run tests: command not found".into(),
        prompt: Some("Run this check".into()),
    });
    member
}

#[test]
fn fix_failed_drafts_into_the_team_box_from_the_feed() {
    use egui_kittest::kittest::Queryable;
    let member = failed_checks_member("opus-1");
    let sid = member.session.id;
    let mut h = team_case_harness(member, None);
    let show = crate::i18n::EN.chat.result_show_checks_files;
    if h.query_by_label(show).is_some() {
        h.get_by_label(show).click();
        h.run_steps(2);
    }
    h.get_by_label(crate::i18n::EN.chat.checks_fix_failed)
        .click();
    h.run_steps(2);
    let vm = &h.state().vm;
    assert!(
        vm.input
            .starts_with("@opus-1: Fix these failed checks:\n- tests: `cargo test`"),
        "team box: {:?}",
        vm.input
    );
    let edit_id = egui::Id::unique(("multi_input", vm.multi.id));
    assert!(h.ctx.memory(|m| m.has_focus(edit_id)), "composer focused");
    assert_eq!(vm.sticky_to, None);
    let member = h.state().members.get(&sid).unwrap();
    assert!(member.fix_failed.is_none());
    assert!(member.running_checks.is_empty(), "nothing is running");
    assert!(member.local_check_error.is_some(), "the error stays");
    assert!(h.state_mut()._rx.try_recv().is_err(), "nothing is sent");
}

#[test]
fn fix_failed_drafts_in_a_member_tab_retargets_an_existing_draft() {
    use egui_kittest::kittest::Queryable;
    let opus = failed_checks_member("opus-1");
    let opus_id = opus.session.id;
    let mut sonnet = crate::chat::composer::test_support::vm(String::new());
    sonnet.session.agent_handle = Some("sonnet-1".into());
    sonnet.status = SessionStatus::Idle;
    let mut h =
        team_case_harness_members(vec![opus, sonnet], Some(MultiTab::Member(opus_id)), None);
    h.state_mut().vm.input = "@sonnet-1: my draft".into();
    h.state_mut().vm.sticky_to = Some("sonnet-1".into());
    h.run_steps(2);
    let show = crate::i18n::EN.chat.result_show_checks_files;
    if h.query_by_label(show).is_some() {
        h.get_by_label(show).click();
        h.run_steps(2);
    }
    h.get_by_label(crate::i18n::EN.chat.checks_fix_failed)
        .click();
    h.run_steps(2);
    let vm = &h.state().vm;
    assert!(
        vm.input
            .starts_with("@opus-1: my draft\n\nFix these failed checks:\n- tests: `cargo test`"),
        "team box: {:?}",
        vm.input
    );
    let edit_id = egui::Id::unique(("multi_input", vm.multi.id));
    assert!(h.ctx.memory(|m| m.has_focus(edit_id)), "composer focused");
    assert_eq!(vm.sticky_to.as_deref(), Some("sonnet-1"));
    let member = h.state().members.get(&opus_id).unwrap();
    assert!(member.fix_failed.is_none());
    assert!(member.running_checks.is_empty());
    assert!(member.local_check_error.is_some());
    assert!(h.state_mut()._rx.try_recv().is_err(), "nothing is sent");
}

#[test]
fn fix_failed_draft_from_a_then_b_has_one_copy_addressed_to_b() {
    let opus = failed_checks_member("opus-1");
    let sonnet = failed_checks_member("sonnet-1");
    let mut h = team_case_harness_members(vec![opus, sonnet], None, None);
    let handles = vec!["opus-1".to_string(), "sonnet-1".to_string()];
    let prompt = "Fix these failed checks:\n- tests: `cargo test`\n\nRun them again.";
    draft_fix_failed_for_member(&mut h.state_mut().vm, &handles, Some("opus-1"), prompt);
    draft_fix_failed_for_member(&mut h.state_mut().vm, &handles, Some("sonnet-1"), prompt);
    assert_eq!(h.state().vm.input, format!("@sonnet-1: {prompt}"));
    assert_eq!(h.state().vm.input.matches(prompt).count(), 1);
    assert!(
        h.state().vm.focus_input
            || h.ctx
                .memory(|m| m.has_focus(egui::Id::unique(("multi_input", h.state().vm.multi.id))))
    );
    assert!(h.state().vm.sticky_to.is_none());
}

#[test]
fn clicking_a_check_row_opens_its_output_in_the_team_feed() {
    use egui_kittest::kittest::Queryable;
    let output = "test result: ok. 3 passed; 0 failed";
    let m =
        |role, text: &str, tool: Option<(&str, &str)>, payload: Option<&str>| xade_core::Message {
            id: uuid::Uuid::new_v4(),
            session_id: SessionId::new(),
            seq: 0,
            role,
            content_text: text.into(),
            thinking_text: None,
            tool_name: tool.map(|t| t.0.to_string()),
            tool_use_id: tool.map(|t| t.1.to_string()),
            tool_payload_json: payload.map(str::to_string),
            is_error: false,
            created_at: time::OffsetDateTime::now_utc(),
            provider_id: None,
            sender_handle: None,
            starts_turn: false,
        };
    let mut member = crate::chat::composer::test_support::vm(String::new());
    member.session.agent_handle = Some("opus-1".into());
    member.messages = vec![
        m(Role::User, "go", None, None),
        m(
            Role::ToolCall,
            "",
            Some(("Edit", "e1")),
            Some(r#"{"file_path":"/tmp/a.rs","old_string":"a","new_string":"b"}"#),
        ),
        m(Role::ToolResult, "ok", Some(("Edit", "e1")), Some("{}")),
        m(
            Role::ToolCall,
            "",
            Some(("Bash", "c0")),
            Some(r#"{"command":"cargo test"}"#),
        ),
        m(Role::ToolResult, output, Some(("Bash", "c0")), None),
        m(
            Role::Assistant,
            "done\n\n```checks\npass | tests | Tests | cargo test\n```",
            None,
            None,
        ),
    ];
    member.status = SessionStatus::Idle;
    let mut h = team_case_harness(member, None);
    h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
        .click();
    h.run_steps(2);
    h.get_by_label_contains("Passed  tests").click();
    h.run_steps(2);
    assert_eq!(
        crate::chat::checks::take_open_scripts(&h.ctx),
        vec![(
            "output.txt".to_string(),
            format!("$ cargo test\n\n{output}")
        )]
    );
}

#[test]
fn builder_cards_show_their_worktree_line_land_button_and_landed_trash() {
    use egui_kittest::kittest::Queryable;
    let builder = |landed_at, error: Option<&str>, exists: bool| {
        let mut m = failed_checks_member("builder-1");
        m.session.worktree_path = Some(PathBuf::from("/tmp"));
        m.worktree_exists = exists;
        m.session.worktree_landed_at = landed_at;
        m.worktree_error = error.map(str::to_string);
        m
    };
    let has = |texts: &[(String, egui::Rect)], needle: &str| {
        texts.iter().any(|(t, _)| t.contains(needle))
    };
    let exact =
        |texts: &[(String, egui::Rect)], needle: &str| texts.iter().any(|(t, _)| t == needle);
    let end = time::OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(10);

    let unlanded = painted(MultiTab::Team, builder(None, None, true));
    assert!(has(
        &unlanded,
        "In @builder-1's worktree \u{00b7} not in the main folder yet"
    ));
    assert!(exact(&unlanded, crate::i18n::EN.chat.worktree_land_button));

    let landed = painted(
        MultiTab::Team,
        builder(Some(end + time::Duration::seconds(1)), None, true),
    );
    assert!(has(&landed, crate::i18n::EN.chat.worktree_landed));
    assert!(!exact(&landed, crate::i18n::EN.chat.worktree_land_button));

    let with_error = painted(
        MultiTab::Team,
        builder(None, Some("conflicts in a.rs"), true),
    );
    assert!(has(&with_error, "conflicts in a.rs"));

    // The latest landed card offers the trash button; clicking it asks to remove the worktree.
    let mut h = team_case_harness(
        builder(Some(end + time::Duration::seconds(1)), None, true),
        None,
    );
    h.get_by_label(crate::i18n::EN.chat.worktree_remove_label)
        .click();
    h.run_steps(2);
    let mut removed = Vec::new();
    while let Ok(cmd) = h.state_mut()._rx.try_recv() {
        if let ManagerCmd::RemoveWorktree { session_id } = cmd {
            removed.push(session_id);
        }
    }
    assert_eq!(
        removed,
        [h.state().members.values().next().unwrap().session.id]
    );

    // The unlanded latest card offers Land instead; clicking it asks to land.
    let mut h = team_case_harness(builder(None, None, true), None);
    h.get_by_label(crate::i18n::EN.chat.worktree_land_button)
        .click();
    h.run_steps(2);
    let mut landed_cmds = Vec::new();
    while let Ok(cmd) = h.state_mut()._rx.try_recv() {
        if let ManagerCmd::LandWorktree { session_id } = cmd {
            landed_cmds.push(session_id);
        }
    }
    assert_eq!(
        landed_cmds,
        [h.state().members.values().next().unwrap().session.id]
    );
}
