use super::*;
use crate::chat::rewind_store::StoredTurn;

#[test]
fn a_snapshot_turn_is_xades_own_until_it_is_deleted() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let throwaway = |active| AppEvent {
        session_id: None,
        kind: AppEventKind::Throwaway {
            provider_session_id: "psid-1".into(),
            active,
        },
    };
    assert!(!app.live_provider_ids().contains("psid-1"));
    app.on_app_event(throwaway(true));
    assert!(app.live_provider_ids().contains("psid-1"));
    // A poll that lists it (a child of Xade Code) is no change in what runs elsewhere.
    let entry = RunningSession {
        provider_session_id: "psid-1".into(),
        state: xade_core::RunState::Busy,
        location: "SDK".into(),
        pid: 1,
    };
    app.on_running(Vec::new(), Vec::new());
    app.on_running(vec![entry], Vec::new());
    assert!(app.running.is_empty() && !app.running_import_due);
    app.on_app_event(throwaway(false));
    assert!(!app.live_provider_ids().contains("psid-1"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn multi_events_only_scroll_to_end_on_user_prompts() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let now = OffsetDateTime::now_utc();
    let ws = WorkspaceId::new();
    let multi_id = MultiSessionId::new();
    let member_id = SessionId::new();
    let multi = xade_core::MultiSession {
        id: multi_id,
        workspace_id: ws,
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
    let mut member = crate::chat::composer::test_support::vm(String::new()).session;
    member.id = member_id;
    member.workspace_id = ws;
    member.multi_session_id = Some(multi_id);
    member.agent_handle = Some("opus-1".into());
    app.insert_multi_vm(multi, vec![(member, Vec::new())], Vec::new());

    // Broadcast on Team feed leaves `scroll_to_end` off.
    app.on_app_event(AppEvent {
        session_id: None,
        kind: AppEventKind::MultiTeamMessage {
            multi_id,
            message: xade_core::TeamMessage {
                id: uuid::Uuid::new_v4(),
                multi_session_id: multi_id,
                seq: 1,
                kind: TeamMessageKind::Broadcast {
                    sender_handle: "opus-1".into(),
                    sender_provider: ProviderId::Claude,
                    targets: vec![],
                    delivery: None,
                    requested: Vec::new(),
                },
                content_text: "status update".into(),
                created_at: now,
            },
        },
    });
    assert!(!app.multi_sessions[&multi_id].scroll_to_end);

    // User prompt (To: All or `@handle:`) arms `scroll_to_end` on Team feed.
    for target in [None, Some("opus-1".to_string())] {
        app.multi_sessions.get_mut(&multi_id).unwrap().scroll_to_end = false;
        app.on_app_event(AppEvent {
            session_id: None,
            kind: AppEventKind::MultiTeamMessage {
                multi_id,
                message: xade_core::TeamMessage {
                    id: uuid::Uuid::new_v4(),
                    multi_session_id: multi_id,
                    seq: 2,
                    kind: TeamMessageKind::User {
                        target,
                        delivery: None,
                    },
                    content_text: "hi".into(),
                    created_at: now,
                },
            },
        });
        assert!(app.multi_sessions[&multi_id].scroll_to_end);
    }

    // Model-to-model broadcast delivered to a member does not yank a scrolled-up member tab.
    let mut bcast = new_message(
        &app.sessions[&member_id],
        Role::User,
        "from peer".into(),
        None,
    );
    bcast.sender_handle = Some("sonnet-1".into());
    app.on_app_event(AppEvent {
        session_id: Some(member_id),
        kind: AppEventKind::MemberMessage(bcast),
    });
    assert!(!app.sessions[&member_id].scroll_to_end);

    // Human user prompt delivered to a member arms `scroll_to_end`.
    let user_msg = new_message(&app.sessions[&member_id], Role::User, "hi".into(), None);
    app.on_app_event(AppEvent {
        session_id: Some(member_id),
        kind: AppEventKind::MemberMessage(user_msg),
    });
    assert!(app.sessions[&member_id].scroll_to_end);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn multi_pending_and_delivery_events_update_the_team_feed() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let now = OffsetDateTime::now_utc();
    let ws = WorkspaceId::new();
    let multi_id = MultiSessionId::new();
    let member_id = SessionId::new();
    let multi = xade_core::MultiSession {
        id: multi_id,
        workspace_id: ws,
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
    let mut member = crate::chat::composer::test_support::vm(String::new()).session;
    member.id = member_id;
    member.workspace_id = ws;
    member.multi_session_id = Some(multi_id);
    member.agent_handle = Some("opus-1".into());
    app.insert_multi_vm(multi, vec![(member, Vec::new())], Vec::new());
    let message_id = uuid::Uuid::new_v4();
    app.on_app_event(AppEvent {
        session_id: None,
        kind: AppEventKind::MultiTeamMessage {
            multi_id,
            message: xade_core::TeamMessage {
                id: message_id,
                multi_session_id: multi_id,
                seq: 1,
                kind: TeamMessageKind::User {
                    target: None,
                    delivery: Some(xade_core::Delivery::Queued),
                },
                content_text: "hi".into(),
                created_at: now,
            },
        },
    });
    let before = crate::windows::multi::combined_feed(
        app.multi_sessions.get_mut(&multi_id).unwrap(),
        &app.sessions,
    );

    app.on_app_event(AppEvent {
        session_id: None,
        kind: AppEventKind::MultiPendingMessages {
            multi_id,
            ids: vec![message_id],
        },
    });
    let mvm = app.multi_sessions.get_mut(&multi_id).unwrap();
    assert!(mvm.pending_messages.contains(&message_id));
    let after_pending = crate::windows::multi::combined_feed(mvm, &app.sessions);
    assert!(!Arc::ptr_eq(&before, &after_pending));

    app.on_app_event(AppEvent {
        session_id: None,
        kind: AppEventKind::MultiTeamMessageDelivery {
            multi_id,
            message_id,
            delivery: xade_core::Delivery::Steered,
        },
    });
    let mvm = app.multi_sessions.get_mut(&multi_id).unwrap();
    let after_delivery = crate::windows::multi::combined_feed(mvm, &app.sessions);
    assert!(!Arc::ptr_eq(&after_pending, &after_delivery));
    assert!(matches!(
        after_delivery[0].kind,
        crate::windows::multi::CombinedKind::User {
            delivery: Some(xade_core::Delivery::Steered),
            ..
        }
    ));
    assert!(matches!(
        &mvm.team_messages[0].kind,
        TeamMessageKind::User {
            delivery: Some(xade_core::Delivery::Steered),
            ..
        }
    ));

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_status_shows_until_output_starts_and_never_outlives_the_turn() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let mut session = crate::chat::composer::test_support::vm(String::new()).session;
    session.id = sid;
    let vm = app.build_session_vm(session, Vec::new(), SessionStatus::Streaming);
    app.sessions.insert(sid, vm);
    let text = |app: &App| app.sessions[&sid].status_text.clone();
    let status = |app: &mut App, t: &str| {
        app.on_provider_event(sid, ProviderEvent::Status(t.into()));
    };

    status(&mut app, "Reading prompt 8.2k / 9.6k tokens\u{2026}");
    assert_eq!(
        text(&app).as_deref(),
        Some("Reading prompt 8.2k / 9.6k tokens\u{2026}")
    );
    // The newest wins; an empty one clears.
    status(&mut app, "Loading Inkling\u{2026}");
    assert_eq!(text(&app).as_deref(), Some("Loading Inkling\u{2026}"));
    status(&mut app, "");
    assert_eq!(text(&app), None);

    // The first output of any kind ends it.
    let outputs = [
        ProviderEvent::TextDelta("hi".into()),
        ProviderEvent::ThinkingProgress {
            estimated_tokens: 5,
        },
        ProviderEvent::AssistantText { text: "hi".into() },
        ProviderEvent::ToolUse {
            tool_use_id: "t".into(),
            name: "read".into(),
            input_json: "{}".into(),
        },
        ProviderEvent::PermissionRequest {
            request_id: "r".into(),
            tool_use_id: "t".into(),
            tool_name: "bash".into(),
            input_json: "{}".into(),
        },
        ProviderEvent::Error("boom".into()),
        ProviderEvent::Exited { code: None },
    ];
    for ev in outputs {
        status(&mut app, "Reading prompt 1.0k / 2.0k tokens\u{2026}");
        assert!(text(&app).is_some());
        app.on_provider_event(sid, ev.clone());
        assert_eq!(text(&app), None, "{ev:?}");
    }
    // Thinking and a status are separate: the thinking estimate stays after a status clears.
    app.on_provider_event(
        sid,
        ProviderEvent::ThinkingProgress {
            estimated_tokens: 7,
        },
    );
    assert_eq!(app.sessions[&sid].thinking_tokens, Some(7));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn shown_status_is_streaming_only_while_background_agents_run() {
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    for (status, background, shown) in [
        (SessionStatus::Idle, 0, SessionStatus::Idle),
        (SessionStatus::Idle, 2, SessionStatus::Streaming),
        (SessionStatus::Streaming, 0, SessionStatus::Streaming),
        (
            SessionStatus::NeedsApproval,
            1,
            SessionStatus::NeedsApproval,
        ),
    ] {
        vm.status = status;
        vm.background = background;
        assert_eq!(vm.shown_status(), shown, "{:?} {background}", vm.status);
    }
}

#[test]
fn background_agents_are_cleared_when_the_session_errors() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let mut session = crate::chat::composer::test_support::vm(String::new()).session;
    session.id = sid;
    let vm = app.build_session_vm(session, Vec::new(), SessionStatus::Idle);
    app.sessions.insert(sid, vm);

    app.on_provider_event(sid, ProviderEvent::BackgroundAgents { running: 1 });
    assert_eq!(app.sessions[&sid].background, 1);
    assert_eq!(app.sessions[&sid].status, SessionStatus::Idle);
    assert_eq!(app.sessions[&sid].shown_status(), SessionStatus::Streaming);

    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Status(SessionStatus::Error("boom".into())),
    });
    assert_eq!(app.sessions[&sid].background, 0);
    assert_eq!(
        app.sessions[&sid].status,
        SessionStatus::Error("boom".into())
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn steering_keeps_in_flight_assistant_text_above_the_steered_prompt() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let mut session = crate::chat::composer::test_support::vm(String::new()).session;
    session.id = sid;
    let vm = app.build_session_vm(session, Vec::new(), SessionStatus::Streaming);
    app.sessions.insert(sid, vm);

    // Assistant streams partial text.
    app.on_provider_event(sid, ProviderEvent::TextDelta("before steer".into()));
    assert_eq!(app.sessions[&sid].live_text, "before steer");

    // User steers while `live_text` is non-empty: assistant text moves above the steer.
    push_user_message(
        app.sessions.get_mut(&sid).unwrap(),
        "my steer".into(),
        Some(Delivery::Steered),
    );
    assert!(app.sessions[&sid].live_text.is_empty());
    assert_eq!(app.sessions[&sid].messages.len(), 2);
    assert_eq!(app.sessions[&sid].messages[0].role, Role::Assistant);
    assert_eq!(app.sessions[&sid].messages[0].content_text, "before steer");
    assert_eq!(app.sessions[&sid].messages[1].role, Role::User);
    assert_eq!(app.sessions[&sid].messages[1].content_text, "my steer");

    // Finalizing AssistantText (even with one trailing token) updates in place without duplicating.
    app.on_provider_event(
        sid,
        ProviderEvent::AssistantText {
            text: "before steer!".into(),
        },
    );
    assert_eq!(app.sessions[&sid].messages.len(), 2);
    assert_eq!(app.sessions[&sid].messages[0].content_text, "before steer!");

    // Subsequent reply to the steer appends below the steered user message.
    app.on_provider_event(sid, ProviderEvent::TextDelta("after steer".into()));
    app.on_provider_event(
        sid,
        ProviderEvent::AssistantText {
            text: "after steer".into(),
        },
    );
    let summary: Vec<(Role, &str)> = app.sessions[&sid]
        .messages
        .iter()
        .map(|m| (m.role, m.content_text.as_str()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (Role::Assistant, "before steer!"),
            (Role::User, "my steer"),
            (Role::Assistant, "after steer"),
        ]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_pasted_image_counts_while_in_flight_and_never_underflows() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let mut session = crate::chat::composer::test_support::vm(String::new()).session;
    session.id = sid;
    let vm = app.build_session_vm(session, Vec::new(), SessionStatus::Idle);
    app.sessions.insert(sid, vm);

    let multi_id = xade_core::MultiSessionId::new();
    let now = time::OffsetDateTime::now_utc();
    let multi = xade_core::MultiSession {
        id: multi_id,
        workspace_id: xade_core::WorkspaceId::new(),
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
    app.insert_multi_vm(multi, Vec::new(), Vec::new());

    let (one, two) = (dir.join("pasted.png"), dir.join("pasted2.png"));
    std::fs::write(&one, "").unwrap();
    std::fs::write(&two, "").unwrap();
    let image = std::sync::Arc::new(egui::ColorImage::filled([2, 2], egui::Color32::RED));
    app.attach_image_for(WindowKind::Session(sid), image.clone());
    app.attach_image_for(WindowKind::Session(sid), image.clone());
    app.attach_image_for(WindowKind::MultiSession(multi_id), image);
    assert_eq!(app.sessions[&sid].attaching, 2);
    assert_eq!(app.multi_sessions[&multi_id].attaching, 1);

    let session_msg = |result| UiMsg::ImageAttached {
        target: WindowKind::Session(sid),
        result,
    };
    app.on_msg(session_msg(Ok(one.clone())));
    assert_eq!(app.sessions[&sid].attaching, 1);
    assert!(app.sessions[&sid].input.contains("pasted.png"));
    app.on_msg(session_msg(Err("disk full".into())));
    assert_eq!(app.sessions[&sid].attaching, 0);
    assert!(app.sessions[&sid]
        .attach_note
        .as_ref()
        .is_some_and(|(m, _)| m == "disk full"));
    app.on_msg(session_msg(Err("stray".into())));
    assert_eq!(app.sessions[&sid].attaching, 0, "no underflow");

    let multi_msg = |result| UiMsg::ImageAttached {
        target: WindowKind::MultiSession(multi_id),
        result,
    };
    app.on_msg(multi_msg(Err("nope".into())));
    assert_eq!(app.multi_sessions[&multi_id].attaching, 0);
    assert!(app.multi_sessions[&multi_id].attach_note.is_some());
    app.on_msg(multi_msg(Ok(two.clone())));
    assert_eq!(app.multi_sessions[&multi_id].attaching, 0, "no underflow");
    assert!(app.multi_sessions[&multi_id].input.contains("pasted2.png"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_attached_image_focuses_the_end_of_a_pick_draft() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let mut session = crate::chat::composer::test_support::vm(String::new()).session;
    session.id = sid;
    let mut vm = app.build_session_vm(session, Vec::new(), SessionStatus::Idle);
    vm.cwd = dir.clone();
    vm.input = "Pinned point (x=42%, y=18%): ".into();
    vm.focus_input = false;
    app.sessions.insert(sid, vm);

    let path = dir.join("pasted.png");
    std::fs::write(&path, "").unwrap();
    app.on_msg(UiMsg::ImageAttached {
        target: WindowKind::Session(sid),
        result: Ok(path),
    });
    let vm = &app.sessions[&sid];
    assert!(
        vm.focus_input,
        "the cursor moves after the appended mention"
    );
    assert!(vm.input.starts_with("Pinned point (x=42%, y=18%): "));
    assert!(vm.input.ends_with("#pasted.png "), "got {:?}", vm.input);

    let multi_id = xade_core::MultiSessionId::new();
    let now = time::OffsetDateTime::now_utc();
    let multi = xade_core::MultiSession {
        id: multi_id,
        workspace_id: xade_core::WorkspaceId::new(),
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
    app.insert_multi_vm(multi, Vec::new(), Vec::new());
    let path = dir.join("pasted2.png");
    std::fs::write(&path, "").unwrap();
    {
        let vm = app.multi_sessions.get_mut(&multi_id).unwrap();
        vm.cwd = dir.clone();
        vm.input = "Pinned area (x=42%, y=18%, w=24%, h=16%): ".into();
        vm.focus_input = false;
    }
    app.on_msg(UiMsg::ImageAttached {
        target: WindowKind::MultiSession(multi_id),
        result: Ok(path),
    });
    let vm = &app.multi_sessions[&multi_id];
    assert!(vm.focus_input);
    assert!(vm
        .input
        .starts_with("Pinned area (x=42%, y=18%, w=24%, h=16%): "));
    assert!(vm.input.ends_with("#pasted2.png "), "got {:?}", vm.input);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_review_shows_while_it_runs_lands_in_the_chat_and_never_touches_the_draft() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let session = new_session_row();
    let id = session.id;
    app.insert_vm(session, Vec::new());
    let event = |kind| AppEvent {
        session_id: Some(id),
        kind,
    };
    let review = |text: &str| xade_core::Message {
        id: uuid::Uuid::new_v4(),
        session_id: id,
        seq: 0,
        role: xade_core::Role::Assistant,
        content_text: text.into(),
        thinking_text: None,
        tool_name: Some(xade_runtime::DIFF_REVIEW_TOOL.into()),
        tool_use_id: None,
        tool_payload_json: None,
        is_error: false,
        created_at: OffsetDateTime::now_utc(),
        provider_id: Some(ProviderId::Codex),
        sender_handle: None,
        starts_turn: false,
    };

    app.on_app_event(event(AppEventKind::DiffReviewStarted {
        reviewer: ProviderId::Codex,
    }));
    assert_eq!(app.sessions[&id].review_running, Some(ProviderId::Codex));

    // Ready: the review joins the chat; its suggested prompt waits there, not in the box.
    app.on_app_event(event(AppEventKind::DiffReviewReady {
        reviewer: ProviderId::Codex,
        message: review("Bug."),
        suggested_prompt: Some("Fix the bug.".into()),
    }));
    let vm = &app.sessions[&id];
    assert_eq!(vm.review_running, None);
    assert_eq!(vm.messages.last().unwrap().content_text, "Bug.");
    assert_eq!(vm.input, "");

    // A draft is never touched.
    app.sessions.get_mut(&id).unwrap().input = "my own words".into();
    app.on_app_event(event(AppEventKind::DiffReviewReady {
        reviewer: ProviderId::Codex,
        message: review("Another."),
        suggested_prompt: Some("Do other.".into()),
    }));
    assert_eq!(app.sessions[&id].input, "my own words");
    assert_eq!(app.sessions[&id].messages.len(), 2);

    // A failure ends it and says why; one the user asked for (Stop) is silent.
    app.on_app_event(event(AppEventKind::DiffReviewStarted {
        reviewer: ProviderId::Codex,
    }));
    app.on_app_event(event(AppEventKind::DiffReviewFailed {
        reviewer: ProviderId::Codex,
        message: "Could not review the changes: x.".into(),
        is_warning: false,
    }));
    assert_eq!(app.sessions[&id].review_running, None);
    assert_eq!(app.errors.pending(), 1);
    // An expected non-error (e.g. no uncommitted changes) warns quietly instead of reporting an error.
    app.on_app_event(event(AppEventKind::DiffReviewStarted {
        reviewer: ProviderId::Codex,
    }));
    app.on_app_event(event(AppEventKind::DiffReviewFailed {
        reviewer: ProviderId::Codex,
        message: "Could not review the changes: there are no uncommitted changes.".into(),
        is_warning: true,
    }));
    assert_eq!(app.sessions[&id].review_running, None);
    assert_eq!(app.errors.pending(), 1, "warning does not open an error");
    app.on_app_event(event(AppEventKind::DiffReviewStarted {
        reviewer: ProviderId::Codex,
    }));
    app.sessions.get_mut(&id).unwrap().review_cancelling = true;
    app.on_app_event(event(AppEventKind::DiffReviewFailed {
        reviewer: ProviderId::Codex,
        message: "The review was cancelled.".into(),
        is_warning: false,
    }));
    assert_eq!(app.sessions[&id].review_running, None);
    assert!(!app.sessions[&id].review_cancelling);
    assert_eq!(app.errors.pending(), 1, "no new error");
    // The session's window is gone: nobody to tell.
    app.on_app_event(AppEvent {
        session_id: Some(SessionId::new()),
        kind: AppEventKind::DiffReviewFailed {
            reviewer: ProviderId::Codex,
            message: "The session ended before the review could be added.".into(),
            is_warning: false,
        },
    });
    assert_eq!(app.errors.pending(), 1, "still no new error");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_rewound_session_keeps_its_window_and_drops_the_erased_turns() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let mut session = crate::chat::composer::test_support::vm(String::new()).session;
    let sid = session.id;
    session.origin = xade_core::SessionOrigin::Xade;
    let mut vm = app.build_session_vm(session, Vec::new(), SessionStatus::Idle);
    let first = push_user_message(&mut vm, "one".into(), None);
    let second = push_user_message(&mut vm, "two".into(), None);
    let stored = |prompt| StoredTurn {
        prompt_id: Some(prompt),
        ..Default::default()
    };
    vm.rewind.log = vec![stored(first), stored(second)];
    vm.turn_files.insert(
        second,
        crate::chat::turn_files::TurnChanges {
            prompt_id: Some(second),
            ..Default::default()
        },
    );
    let kept = vm.messages[..1].to_vec();
    app.sessions.insert(sid, vm);

    // The button of the second message plans a rewind over just its turn.
    assert!(app.sessions[&sid].rewindable().contains(&second));
    app.sessions.get_mut(&sid).unwrap().rewind.clicked = Some(second);
    app.start_clicked_rewinds();
    assert!(app.sessions[&sid].rewind.busy);

    // Closing the runtime's actor for the rewind is not the session going away.
    app.rewinding.insert(sid);
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Status(SessionStatus::Closed),
    });
    assert!(app.sessions.contains_key(&sid));

    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::SessionRewound {
            session_id: sid,
            messages: kept,
        },
    });
    let vm = &app.sessions[&sid];
    assert_eq!(vm.messages.len(), 1);
    assert_eq!(vm.rewind.log.len(), 1);
    assert_eq!(vm.rewind.log[0].prompt_id, Some(first));
    assert!(vm.turn_files.is_empty() && !vm.rewind.busy);
    assert!(app.rewinding.is_empty());
    // The erased message fades out first; the view lands on the end only after that.
    assert_eq!(vm.rewind.fading.items().len(), 1);
    assert!(!vm.scroll_to_end);
    // A new prompt ends the fade at once.
    let vm = app.sessions.get_mut(&sid).unwrap();
    push_user_message(vm, "next".into(), None);
    assert!(!vm.rewind.fading.is_active() && vm.scroll_to_end);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_provider_change_keeps_who_wrote_what_and_starts_clean() {
    use crate::app::provider_switch::{switch_blocker, switch_provider};
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
    let (mut vm, ids) = rewind_vm(&app, 1);
    let sid = vm.session.id;
    vm.status = SessionStatus::Error("no quota left".into());
    vm.error = Some("no quota left".into());
    vm.computer_on = true;
    assert_eq!(switch_blocker(&vm), None, "an error is a reason to change");
    let effort = xade_core::Effort::High;
    switch_provider(&mut vm, &tx, ProviderId::Codex, "gpt".into(), effort);
    assert!(matches!(
        cmds.try_recv(),
        Ok(ManagerCmd::SwitchProvider { session_id, provider: ProviderId::Codex, .. })
            if session_id == sid
    ));
    // Sent before the reply came: it is already Codex's.
    let next = push_user_message(&mut vm, "next".into(), None);
    let session = Session {
        provider_id: ProviderId::Codex,
        model_id: "gpt".into(),
        effort,
        ..vm.session.clone()
    };
    app.sessions.insert(sid, vm);
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::ProviderSwitched {
            session,
            from: ProviderId::Claude,
            handoff: Some(xade_runtime::HandoffNote {
                resumed: false,
                messages: 1,
                bytes: 400,
            }),
        },
    });
    let vm = &app.sessions[&sid];
    let author = |id| vm.messages.iter().find(|m| m.id == id).unwrap().provider_id;
    assert_eq!(author(ids[0]), Some(ProviderId::Claude));
    assert_eq!(author(next), None);
    assert_eq!(vm.session.provider_id, ProviderId::Codex);
    assert_eq!((vm.sent_model.as_str(), vm.sent_effort), ("gpt", effort));
    assert!(vm.switching.is_none() && vm.error.is_none() && !vm.computer_on);
    assert_eq!(vm.status, SessionStatus::Idle);
    assert!(vm.handoff.is_some());

    // Its first output means it got the history.
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Provider(
            ProviderEvent::TextDelta("hi".into()),
            OffsetDateTime::now_utc(),
        ),
    });
    assert!(app.sessions[&sid].handoff.is_none());

    // Back on Claude, its own conversation last ran with another model.
    let session = Session {
        provider_id: ProviderId::Claude,
        model_id: "opus".into(),
        sent_model_id: "haiku".into(),
        sent_effort: xade_core::Effort::Low,
        ..app.sessions[&sid].session.clone()
    };
    app.on_provider_switched(session, ProviderId::Codex, None);
    let vm = &app.sessions[&sid];
    assert_eq!(vm.sent_model, "haiku");
    assert_eq!(vm.sent_effort, xade_core::Effort::Low);
    let newest = vm.messages.last().unwrap();
    assert_eq!(newest.provider_id, Some(ProviderId::Codex));

    // A refused change gives the button back and says why.
    let vm = app.sessions.get_mut(&sid).unwrap();
    switch_provider(vm, &tx, ProviderId::Codex, "gpt".into(), effort);
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::ProviderSwitchFailed {
            session_id: sid,
            error: "That provider is not available.".into(),
        },
    });
    let vm = &app.sessions[&sid];
    assert!(vm.switching.is_none());
    assert_eq!(vm.session.provider_id, ProviderId::Claude);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn only_a_quiet_session_of_xades_own_changes_provider() {
    use crate::app::provider_switch::switch_blocker;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (app, dir) = test_app(&rt);
    let (mut vm, _) = rewind_vm(&app, 1);
    assert_eq!(switch_blocker(&vm), None);
    vm.background = 1;
    assert!(switch_blocker(&vm).is_some(), "its agents still work");
    vm.background = 0;
    vm.status = SessionStatus::Streaming;
    assert!(switch_blocker(&vm).is_some());
    vm.status = SessionStatus::Idle;
    vm.session.origin = xade_core::SessionOrigin::ClaudeCode;
    assert!(switch_blocker(&vm).is_some());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn confirming_starts_the_rewind_and_a_replanned_dialog_cancelled_leaves_the_button_usable() {
    use crate::app::rewind::PendingRewind;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (mut vm, ids) = rewind_vm(&app, 2);
    let sid = vm.session.id;
    vm.rewind.log = ids
        .iter()
        .map(|&id| StoredTurn {
            prompt_id: Some(id),
            ..Default::default()
        })
        .collect();
    app.sessions.insert(sid, vm);
    let pending = |replanned| PendingRewind {
        session: sid,
        message_id: ids[1],
        erased: 1,
        plan: Default::default(),
        replanned,
    };

    // The dialog opens with the session free; confirming (which must pass the same check) starts it.
    app.sessions.get_mut(&sid).unwrap().rewind.busy = true;
    app.on_rewind_planned(pending(false));
    assert!(!app.sessions[&sid].rewind.busy && app.pending_rewind.is_some());
    app.confirm_rewind();
    assert!(app.pending_rewind.is_none());
    assert!(
        app.sessions[&sid].rewind.busy,
        "the confirmed rewind is running"
    );

    // Confirming found something new and asks again: cancelling leaves the button usable.
    app.on_rewind_planned(pending(true));
    assert!(!app.sessions[&sid].rewind.busy);
    app.cancel_rewind();
    assert!(app.pending_rewind.is_none());
    assert!(app.sessions[&sid].rewindable().contains(&ids[1]));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_turn_the_ui_did_not_send_blocks_rewinding_what_came_before_only_if_it_changed_files() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (vm, ids) = rewind_vm(&app, 1);
    let sid = vm.session.id;
    app.sessions.insert(sid, vm);
    app.sessions.get_mut(&sid).unwrap().rewind.log = vec![StoredTurn {
        prompt_id: Some(ids[0]),
        ..Default::default()
    }];
    let send = |app: &mut App, files: Vec<crate::chat::turn_files::TurnFile>| {
        app.on_msg(crate::app::msg::UiMsg::TurnFiles {
            session: sid,
            anchor: ids[0],
            changes: crate::chat::turn_files::TurnChanges {
                files: files.clone(),
                ..Default::default()
            },
            // What the finish_turn task would have sent for a turn with no prompt.
            stored: (!files.is_empty()).then(|| StoredTurn::gap(None, 9)),
            next_base: None,
            turn_clean: None,
            turn_check_state: None,
        })
    };
    // No prompt and no edits (a duplicate end-of-turn): nothing to record.
    send(&mut app, Vec::new());
    assert_eq!(app.sessions[&sid].rewind.log.len(), 1);
    assert!(app.sessions[&sid].rewindable().contains(&ids[0]));
    // No prompt but edits: a gap, so nothing before it can be rewound.
    send(
        &mut app,
        vec![crate::chat::turn_files::TurnFile {
            path: "a.txt".into(),
            added: 1,
            removed: 0,
            old: String::new(),
            new: "x\n".into(),
            old_state: crate::chat::turn_files::FileState::Missing,
            new_state: crate::chat::turn_files::FileState::Text("x\n".into()),
            committed: false,
            owner: Default::default(),
        }],
    );
    assert!(app.sessions[&sid]
        .rewind
        .log
        .last()
        .is_some_and(|t| t.untracked));
    assert!(app.sessions[&sid].rewindable().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_turn_card_keeps_owned_and_shared_files_and_drops_other_sessions() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (vm, ids) = rewind_vm(&app, 1);
    let sid = vm.session.id;
    let cwd = vm.cwd.clone();
    let anchor = ids[0];
    app.sessions.insert(sid, vm);
    let file =
        |name: &str, owner: xade_runtime::write_ledger::Owner| crate::chat::turn_files::TurnFile {
            path: cwd.join(name),
            added: 1,
            new: "x\n".into(),
            owner,
            ..Default::default()
        };
    app.on_msg(crate::app::msg::UiMsg::TurnFiles {
        session: sid,
        anchor,
        changes: crate::chat::turn_files::TurnChanges {
            prompt_id: Some(ids[0]),
            // The other file changed under another session in the same folder.
            files: vec![
                file("mine.rs", xade_runtime::write_ledger::Owner::Own),
                file("shared.rs", xade_runtime::write_ledger::Owner::Shared),
                file("other_session.rs", xade_runtime::write_ledger::Owner::Other),
            ],
            ..Default::default()
        },
        stored: None,
        next_base: None,
        turn_clean: None,
        turn_check_state: None,
    });
    let kept: Vec<_> = app.sessions[&sid].turn_files[&anchor]
        .files
        .iter()
        .map(|f| f.path.clone())
        .collect();
    assert_eq!(kept, vec![cwd.join("mine.rs"), cwd.join("shared.rs")]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_reopened_session_gets_its_saved_turns_and_a_deleted_or_orphaned_one_loses_its_folder() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (vm, ids) = rewind_vm(&app, 2);
    let sid = vm.session.id;
    app.sessions.insert(sid, vm);
    // What an earlier run of the app left on disk.
    let store = app.rewind_store.clone();
    store.record_turn(sid, Some(ids[0]), 1, &[]);
    store.record_turn(sid, Some(ids[1]), 2, &[]);

    app.load_rewind_log(sid);
    for _ in 0..200 {
        if app.sessions[&sid].rewind.log.len() == 2 {
            break;
        }
        pump(&mut app);
    }
    assert_eq!(
        app.sessions[&sid].rewindable(),
        HashSet::from([ids[0], ids[1]]),
        "both messages can be rewound after a restart"
    );

    // Deleting the session removes its folder.
    let gone = |store: &crate::chat::rewind_store::RewindStore, id| !store.ids().contains(&id);
    assert!(!gone(&store, sid));
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::SessionDeleted { session_id: sid },
    });
    let until = Instant::now() + Duration::from_secs(5);
    while !gone(&store, sid) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(gone(&store, sid));
    // A folder whose session is not in the store goes at the next start.
    let orphan = SessionId(uuid::Uuid::new_v4());
    store.record_turn(orphan, None, 1, &[]);
    app.sweep_rewind_orphans();
    let until = Instant::now() + Duration::from_secs(5);
    while !gone(&store, orphan) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(gone(&store, orphan));

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_reopened_single_chat_reloads_its_bash_edit_card_files() {
    use crate::chat::turn_files::{FileState, TurnFile};
    use xade_runtime::write_ledger::Owner;

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (vm, ids) = rewind_vm(&app, 1);
    let sid = vm.session.id;
    app.sessions.insert(sid, vm);
    let path = dir.join("script.sh");
    let store = app.rewind_store.clone();
    store.record_turn(
        sid,
        Some(ids[0]),
        1,
        &[TurnFile {
            path: path.clone(),
            old: "a\n".into(),
            new: "b\n".into(),
            old_state: FileState::Text("a\n".into()),
            new_state: FileState::Text("b\n".into()),
            owner: Owner::Shared,
            committed: false,
            ..Default::default()
        }],
    );

    app.load_rewind_log(sid);
    for _ in 0..200 {
        if app.sessions[&sid].turn_files.contains_key(&ids[0]) {
            break;
        }
        pump(&mut app);
    }
    let changes = &app.sessions[&sid].turn_files[&ids[0]];
    assert_eq!(changes.prompt_id, Some(ids[0]));
    assert_eq!(changes.files.len(), 1);
    let file = &changes.files[0];
    assert_eq!(file.path, path);
    assert_eq!((file.added, file.removed), (1, 1));
    assert_eq!(file.owner, Owner::Shared);
    assert!(!file.committed);
    assert_eq!((file.old.as_str(), file.new.as_str()), ("a\n", "b\n"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_live_turn_card_is_not_replaced_by_the_loaded_log() {
    use crate::chat::turn_files::{FileState, TurnChanges, TurnFile};
    use xade_runtime::write_ledger::Owner;

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (mut vm, ids) = rewind_vm(&app, 2);
    let sid = vm.session.id;
    let cwd = vm.cwd.clone();
    let live_key = ids[1];
    let live = TurnChanges {
        prompt_id: Some(ids[0]),
        files: vec![TurnFile {
            path: cwd.join("live.rs"),
            old_state: FileState::Missing,
            new_state: FileState::Text("live\n".into()),
            owner: Owner::Own,
            ..Default::default()
        }],
        ..Default::default()
    };
    vm.turn_files.insert(live_key, live);
    app.sessions.insert(sid, vm);
    let store = app.rewind_store.clone();
    store.record_turn(
        sid,
        Some(ids[0]),
        1,
        &[TurnFile {
            path: cwd.join("stored.rs"),
            old_state: FileState::Missing,
            new_state: FileState::Text("stored\n".into()),
            owner: Owner::Own,
            ..Default::default()
        }],
    );

    app.load_rewind_log(sid);
    for _ in 0..200 {
        if app.sessions[&sid]
            .rewind
            .log
            .iter()
            .any(|t| t.prompt_id == Some(ids[0]))
        {
            break;
        }
        pump(&mut app);
    }
    let vm = &app.sessions[&sid];
    assert_eq!(vm.turn_files.len(), 1);
    assert_eq!(vm.turn_files[&live_key].files[0].path, cwd.join("live.rs"));
    assert!(!vm.turn_files.contains_key(&ids[0]));
    let _ = std::fs::remove_dir_all(dir);
}

fn team_fixture(app: &mut App, handles: &[&str]) -> (MultiSessionId, Vec<SessionId>) {
    let ws = WorkspaceId::new();
    let mid = MultiSessionId::new();
    let now = OffsetDateTime::now_utc();
    let multi = xade_core::MultiSession {
        id: mid,
        workspace_id: ws,
        title: "team".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
        roles: Vec::new(),
        style: None,

        inline_instructions: None,
    };
    let members: Vec<_> = handles
        .iter()
        .map(|handle| {
            let mut session = crate::chat::composer::test_support::vm(String::new()).session;
            session.id = SessionId::new();
            session.workspace_id = ws;
            session.multi_session_id = Some(mid);
            session.agent_handle = Some((*handle).into());
            (session, Vec::new())
        })
        .collect();
    let ids = members.iter().map(|(s, _)| s.id).collect();
    app.insert_multi_vm(multi, members, Vec::new());
    (mid, ids)
}

#[test]
fn toggle_checks_flips_the_focused_chat_or_every_member_of_the_focused_team() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = cmd_tx;
    let mut sent = move || {
        let mut sent = Vec::new();
        while let Ok(cmd) = cmd_rx.try_recv() {
            if let ManagerCmd::SetChecksEnabled { session_id, on } = cmd {
                sent.push((session_id, on));
            }
        }
        sent
    };
    assert!(app.checks_targets().is_empty());
    app.toggle_checks();
    assert!(sent().is_empty(), "nothing focused");

    let session = new_session_row();
    let single = session.id;
    app.insert_vm(session, Vec::new());
    app.focus(WindowKind::Session(single));
    let before = app.sessions[&single].session.checks_enabled;
    app.toggle_checks();
    assert_eq!(app.sessions[&single].session.checks_enabled, !before);
    assert_eq!(sent(), [(single, !before)]);

    let (mid, ids) = team_fixture(&mut app, &["neon", "opus"]);
    app.focus(WindowKind::MultiSession(mid));
    app.sessions
        .get_mut(&ids[0])
        .unwrap()
        .session
        .checks_enabled = true;
    app.sessions
        .get_mut(&ids[1])
        .unwrap()
        .session
        .checks_enabled = false;
    app.toggle_checks();
    assert_eq!(
        sent(),
        [(ids[0], true), (ids[1], true)],
        "a mixed team turns on"
    );
    app.toggle_checks();
    assert_eq!(sent(), [(ids[0], false), (ids[1], false)]);
    assert_eq!(app.sessions[&single].session.checks_enabled, !before);
    let _ = std::fs::remove_dir_all(dir);
}

fn wait_for_store(app: &App, ids: &[SessionId]) {
    let until = Instant::now() + Duration::from_secs(5);
    while !ids.iter().all(|id| app.rewind_store.ids().contains(id)) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(ids.iter().all(|id| app.rewind_store.ids().contains(id)));
}

#[test]
fn a_team_members_script_edit_returns_after_reopening_the_team_on_the_right_turn() {
    use crate::chat::turn_files::{FileState, TurnFile};
    use xade_runtime::write_ledger::Owner;

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (mid, ids) = team_fixture(&mut app, &["neon"]);
    let member = ids[0];
    let prompt = {
        let vm = app.sessions.get_mut(&member).unwrap();
        let prompt = push_user_message(vm, "edit script".into(), None);
        let reply = crate::app::new_message(vm, Role::Assistant, "done".into(), None);
        vm.messages.push(reply);
        prompt
    };
    let path = dir.join("script.sh");
    app.on_app_event(AppEvent {
        session_id: Some(member),
        kind: AppEventKind::TurnFiles(crate::chat::turn_files::TurnChanges {
            prompt_id: None,
            untracked: false,
            files: vec![TurnFile {
                path: path.clone(),
                old: "a\n".into(),
                new: "b\n".into(),
                old_state: FileState::Text("a\n".into()),
                new_state: FileState::Text("b\n".into()),
                owner: Owner::Shared,
                ..Default::default()
            }],
        }),
    });
    wait_for_store(&app, &[member]);
    let anchor = app.sessions[&member].messages.last().unwrap().id;
    assert!(app.sessions[&member].turn_files.contains_key(&anchor));

    // A second turn exists when the team is reopened; the first turn's card stays on it.
    let second = {
        let vm = app.sessions.get_mut(&member).unwrap();
        let prompt = push_user_message(vm, "second turn".into(), None);
        let reply = crate::app::new_message(vm, Role::Assistant, "done too".into(), None);
        vm.messages.push(reply);
        prompt
    };
    let multi = app.multi_sessions[&mid].multi.clone();
    let session = app.sessions[&member].session.clone();
    let messages = app.sessions[&member].messages.clone();
    app.on_app_event(AppEvent {
        session_id: None,
        kind: AppEventKind::MultiOpened {
            multi,
            members: vec![(session, messages)],
            team_messages: Vec::new(),
        },
    });
    for _ in 0..200 {
        if app.sessions[&member].turn_files.contains_key(&prompt) {
            break;
        }
        pump(&mut app);
    }
    let vm = &app.sessions[&member];
    assert_eq!(vm.turn_files.len(), 1);
    let changes = &vm.turn_files[&prompt];
    assert_eq!(changes.prompt_id, Some(prompt));
    assert_eq!(changes.files[0].path, path);
    assert_eq!((changes.files[0].added, changes.files[0].removed), (1, 1));
    assert_eq!(changes.files[0].owner, Owner::Shared);
    assert!(!vm.turn_files.contains_key(&second));
    assert!(!vm.rewind.log.is_empty());
    assert!(
        vm.rewindable().is_empty(),
        "rewind stays off for team members even with a loaded log"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_team_members_broadcast_turn_records_changes_on_its_prompt() {
    use crate::chat::turn_files::{FileState, TurnFile};

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (mid, ids) = team_fixture(&mut app, &["neon"]);
    let member = ids[0];
    let msg = {
        let vm = &app.sessions[&member];
        let mut msg = crate::app::new_message(vm, Role::User, "broadcast edit".into(), None);
        msg.sender_handle = Some("opus".into());
        msg
    };
    let prompt = msg.id;
    app.on_app_event(AppEvent {
        session_id: Some(member),
        kind: AppEventKind::MemberMessage(msg),
    });
    {
        let vm = app.sessions.get_mut(&member).unwrap();
        let reply = crate::app::new_message(vm, Role::Assistant, "done".into(), None);
        vm.messages.push(reply);
    }
    let path = dir.join("broadcast.sh");
    app.on_app_event(AppEvent {
        session_id: Some(member),
        kind: AppEventKind::TurnFiles(crate::chat::turn_files::TurnChanges {
            files: vec![TurnFile {
                path: path.clone(),
                old_state: FileState::Missing,
                new_state: FileState::Text("x\n".into()),
                ..Default::default()
            }],
            ..Default::default()
        }),
    });
    wait_for_store(&app, &[member]);
    let multi = app.multi_sessions[&mid].multi.clone();
    let session = app.sessions[&member].session.clone();
    let messages = app.sessions[&member].messages.clone();
    app.on_app_event(AppEvent {
        session_id: None,
        kind: AppEventKind::MultiOpened {
            multi,
            members: vec![(session, messages)],
            team_messages: Vec::new(),
        },
    });
    for _ in 0..200 {
        if app.sessions[&member].turn_files.contains_key(&prompt) {
            break;
        }
        pump(&mut app);
    }
    assert_eq!(
        app.sessions[&member].turn_files[&prompt].files[0].path,
        path
    );
    assert!(app.sessions[&member].rewindable().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_steered_message_does_not_move_a_team_members_card() {
    use crate::chat::turn_files::FileState;

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (mid, ids) = team_fixture(&mut app, &["neon"]);
    let member = ids[0];
    let (prompt, steered) = {
        let vm = app.sessions.get_mut(&member).unwrap();
        let prompt = push_user_message(vm, "first".into(), None);
        let reply = crate::app::new_message(vm, Role::Assistant, "one".into(), None);
        vm.messages.push(reply);
        let steered = push_user_message(vm, "steer".into(), Some(Delivery::Steered));
        let reply = crate::app::new_message(vm, Role::Assistant, "two".into(), None);
        vm.messages.push(reply);
        (prompt, steered)
    };
    let path = dir.join("steered.sh");
    app.on_app_event(AppEvent {
        session_id: Some(member),
        kind: AppEventKind::TurnFiles(crate::chat::turn_files::TurnChanges {
            files: vec![crate::chat::turn_files::TurnFile {
                path: path.clone(),
                old_state: FileState::Missing,
                new_state: FileState::Text("x\n".into()),
                ..Default::default()
            }],
            ..Default::default()
        }),
    });
    wait_for_store(&app, &[member]);
    let multi = app.multi_sessions[&mid].multi.clone();
    let session = app.sessions[&member].session.clone();
    let messages = app.sessions[&member].messages.clone();
    app.on_app_event(AppEvent {
        session_id: None,
        kind: AppEventKind::MultiOpened {
            multi,
            members: vec![(session, messages)],
            team_messages: Vec::new(),
        },
    });
    for _ in 0..200 {
        if app.sessions[&member].turn_files.contains_key(&prompt) {
            break;
        }
        pump(&mut app);
    }
    let turn_files = &app.sessions[&member].turn_files;
    assert_eq!(turn_files.len(), 1);
    assert_eq!(turn_files[&prompt].files[0].path, path);
    assert!(!turn_files.contains_key(&steered));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn two_team_members_keep_separate_reloaded_files() {
    use crate::chat::turn_files::FileState;

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (mid, ids) = team_fixture(&mut app, &["a", "b"]);
    let mut prompts = Vec::new();
    let mut paths = Vec::new();
    for (index, &member) in ids.iter().enumerate() {
        let prompt = {
            let vm = app.sessions.get_mut(&member).unwrap();
            let prompt = push_user_message(vm, format!("edit {index}"), None);
            let reply = crate::app::new_message(vm, Role::Assistant, "done".into(), None);
            vm.messages.push(reply);
            prompt
        };
        let path = dir.join(format!("member-{index}.sh"));
        prompts.push(prompt);
        paths.push(path.clone());
        app.on_app_event(AppEvent {
            session_id: Some(member),
            kind: AppEventKind::TurnFiles(crate::chat::turn_files::TurnChanges {
                files: vec![crate::chat::turn_files::TurnFile {
                    path,
                    old_state: FileState::Missing,
                    new_state: FileState::Text("x\n".into()),
                    ..Default::default()
                }],
                ..Default::default()
            }),
        });
    }
    wait_for_store(&app, &ids);
    let multi = app.multi_sessions[&mid].multi.clone();
    let members: Vec<_> = ids
        .iter()
        .map(|id| {
            let vm = &app.sessions[id];
            (vm.session.clone(), vm.messages.clone())
        })
        .collect();
    app.on_app_event(AppEvent {
        session_id: None,
        kind: AppEventKind::MultiOpened {
            multi,
            members,
            team_messages: Vec::new(),
        },
    });
    for _ in 0..200 {
        if ids
            .iter()
            .zip(&prompts)
            .all(|(id, prompt)| app.sessions[id].turn_files.contains_key(prompt))
        {
            break;
        }
        pump(&mut app);
    }
    for (index, &member) in ids.iter().enumerate() {
        let turn_files = &app.sessions[&member].turn_files;
        assert_eq!(turn_files.len(), 1);
        assert_eq!(turn_files[&prompts[index]].files.len(), 1);
        assert_eq!(turn_files[&prompts[index]].files[0].path, paths[index]);
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_newest_turn_record_for_one_prompt_wins_on_load() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (vm, ids) = rewind_vm(&app, 1);
    let sid = vm.session.id;
    app.sessions.insert(sid, vm);
    let store = app.rewind_store.clone();
    for name in ["first.sh", "newest.sh"] {
        let path = dir.join(name);
        store.record_turn(
            sid,
            Some(ids[0]),
            1,
            &[crate::chat::turn_files::TurnFile {
                path,
                old_state: crate::chat::turn_files::FileState::Missing,
                new_state: crate::chat::turn_files::FileState::Text("x\n".into()),
                ..Default::default()
            }],
        );
    }
    app.load_rewind_log(sid);
    for _ in 0..200 {
        if app.sessions[&sid].turn_files.contains_key(&ids[0]) {
            break;
        }
        pump(&mut app);
    }
    let turn_files = &app.sessions[&sid].turn_files;
    assert_eq!(turn_files.len(), 1);
    assert_eq!(turn_files[&ids[0]].files[0].path, dir.join("newest.sh"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn deleting_a_team_removes_every_members_turn_log() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (mid, ids) = team_fixture(&mut app, &["a", "b"]);
    for &member in &ids {
        app.rewind_store
            .record_turn(member, Some(uuid::Uuid::new_v4()), 1, &[]);
    }
    assert!(ids.iter().all(|id| app.rewind_store.ids().contains(id)));
    app.on_app_event(AppEvent {
        session_id: None,
        kind: AppEventKind::MultiDeleted {
            multi_id: mid,
            members: ids.clone(),
        },
    });
    let until = Instant::now() + Duration::from_secs(5);
    while ids.iter().any(|id| app.rewind_store.ids().contains(id)) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(ids.iter().all(|id| !app.rewind_store.ids().contains(id)));
    let _ = std::fs::remove_dir_all(dir);
}

fn rewind_vm(app: &App, messages: usize) -> (SessionVm, Vec<uuid::Uuid>) {
    let mut session = crate::chat::composer::test_support::vm(String::new()).session;
    session.origin = xade_core::SessionOrigin::Xade;
    let mut vm = app.build_session_vm(session, Vec::new(), SessionStatus::Idle);
    let ids = (0..messages)
        .map(|i| push_user_message(&mut vm, format!("m{i}"), None))
        .collect();
    (vm, ids)
}

fn git_in(dir: &std::path::Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn committed_repo(dir: &std::path::Path, name: &str, file: &str, text: &str) -> std::path::PathBuf {
    let repo = dir.join(name);
    std::fs::create_dir_all(&repo).unwrap();
    let repo = repo.canonicalize().unwrap();
    git_in(&repo, &["init", "-q"]);
    std::fs::write(repo.join(file), text).unwrap();
    git_in(&repo, &["add", "."]);
    git_in(&repo, &["commit", "-qm", "init"]);
    repo
}

fn turn_log_lines(app: &App, dir: &std::path::Path, session: SessionId) -> usize {
    let _ = app;
    std::fs::read_to_string(
        dir.join("rewind")
            .join(session.0.to_string())
            .join("log.jsonl"),
    )
    .map_or(0, |text| text.lines().count())
}

#[test]
fn quitting_mid_turn_records_single_and_member_turns_for_reload() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let single_repo = committed_repo(&dir, "single-repo", "a.txt", "base\n");
    let single_base = rt
        .block_on(crate::chat::turn_files::snapshot(&single_repo))
        .unwrap();
    std::fs::write(single_repo.join("a.txt"), "edited\n").unwrap();
    let member_repo = committed_repo(&dir, "member-repo", "b.txt", "base\n");
    let member_base = rt
        .block_on(crate::chat::turn_files::snapshot(&member_repo))
        .unwrap();
    std::fs::write(member_repo.join("b.txt"), "member\n").unwrap();

    let (mut vm, ids) = rewind_vm(&app, 1);
    let single = vm.session.id;
    vm.cwd = single_repo.clone();
    vm.status = SessionStatus::Streaming;
    vm.rewind.turn_prompt = Some(ids[0]);
    vm.turn_base = Some(std::sync::Arc::new(single_base));
    app.sessions.insert(single, vm);

    let (_mid, member_ids) = team_fixture(&mut app, &["neon"]);
    let member = member_ids[0];
    let member_prompt = {
        let vm = app.sessions.get_mut(&member).unwrap();
        vm.cwd = member_repo.clone();
        vm.status = SessionStatus::Streaming;
        push_user_message(vm, "member edit".into(), None)
    };
    app.on_app_event(AppEvent {
        session_id: Some(member),
        kind: AppEventKind::TurnBase(std::sync::Arc::new(member_base)),
    });
    assert!(app.sessions[&member].turn_base.is_some());

    let turns = app.take_quit_turns();
    assert_eq!(turns.len(), 2);
    assert!(app.sessions[&single].turn_base.is_none());
    assert_eq!(app.sessions[&single].rewind.turn_prompt, None);
    assert!(app.sessions[&member].turn_base.is_none());
    let store = app.rewind_store.clone();
    rt.block_on(crate::app::rewind::save_quit_turns(turns, store));
    assert_eq!(turn_log_lines(&app, &dir, single), 1);
    assert_eq!(turn_log_lines(&app, &dir, member), 1);

    // Late ends of the same turns write no second line.
    app.on_provider_event(
        single,
        ProviderEvent::TurnComplete {
            usage: Default::default(),
            is_error: false,
            interrupted: false,
        },
    );
    app.on_app_event(AppEvent {
        session_id: Some(single),
        kind: AppEventKind::Status(SessionStatus::Idle),
    });
    app.on_app_event(AppEvent {
        session_id: Some(member),
        kind: AppEventKind::Status(SessionStatus::Idle),
    });
    app.on_app_event(AppEvent {
        session_id: Some(member),
        kind: AppEventKind::Status(SessionStatus::Closed),
    });
    assert_eq!(turn_log_lines(&app, &dir, single), 1);
    assert_eq!(turn_log_lines(&app, &dir, member), 1);

    app.sessions.get_mut(&single).unwrap().turn_files.clear();
    app.sessions.get_mut(&member).unwrap().turn_files.clear();
    app.load_rewind_log(single);
    app.load_rewind_log(member);
    for _ in 0..200 {
        if app.sessions[&single].turn_files.contains_key(&ids[0])
            && app.sessions[&member]
                .turn_files
                .contains_key(&member_prompt)
        {
            break;
        }
        pump(&mut app);
    }
    let sf = &app.sessions[&single].turn_files[&ids[0]];
    assert_eq!(sf.files[0].path, single_repo.join("a.txt"));
    assert_eq!((sf.files[0].added, sf.files[0].removed), (1, 1));
    let mf = &app.sessions[&member].turn_files[&member_prompt];
    assert_eq!(mf.files[0].path, member_repo.join("b.txt"));
    assert_eq!((mf.files[0].added, mf.files[0].removed), (1, 1));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_single_chat_quitting_mid_turn_with_no_changes_stays_rewindable_after_reload() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let repo = committed_repo(&dir, "repo", "a.txt", "base\n");
    let base = rt
        .block_on(crate::chat::turn_files::snapshot(&repo))
        .unwrap();
    let (mut vm, ids) = rewind_vm(&app, 2);
    let single = vm.session.id;
    vm.cwd = repo;
    vm.status = SessionStatus::Streaming;
    vm.rewind.turn_prompt = Some(ids[1]);
    vm.turn_base = Some(std::sync::Arc::new(base));
    app.sessions.insert(single, vm);
    let store = app.rewind_store.clone();
    store.record_turn(single, Some(ids[0]), 1, &[]);

    let turns = app.take_quit_turns();
    assert_eq!(turns.len(), 1);
    rt.block_on(crate::app::rewind::save_quit_turns(turns, store));
    assert_eq!(turn_log_lines(&app, &dir, single), 2);

    let vm = app.sessions.get_mut(&single).unwrap();
    vm.status = SessionStatus::Idle;
    vm.rewind.log.clear();
    vm.turn_files.clear();
    app.load_rewind_log(single);
    for _ in 0..200 {
        if app.sessions[&single].rewind.log.len() == 2 {
            break;
        }
        pump(&mut app);
    }
    let vm = &app.sessions[&single];
    assert_eq!(vm.rewind.log.len(), 2, "no gap for the empty turn");
    assert_eq!(vm.rewind.log[1].prompt_id, Some(ids[1]));
    assert!(!vm.rewind.log[1].untracked);
    assert!(vm.rewind.log[1].files.is_empty());
    assert!(vm.rewindable().contains(&ids[0]));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_timed_out_quit_comparison_writes_a_gap_for_a_single_chat_only() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (app, dir) = test_app(&rt);
    let repo = committed_repo(&dir, "repo", "a.txt", "base\n");
    let base = rt
        .block_on(crate::chat::turn_files::snapshot(&repo))
        .unwrap();
    let single = SessionId::new();
    let single_prompt = uuid::Uuid::new_v4();
    let member = SessionId::new();
    let member_prompt = uuid::Uuid::new_v4();
    let turns = vec![
        crate::app::rewind::QuitTurn {
            session: single,
            cwd: repo.clone(),
            prompt_id: single_prompt,
            end_seq: 2,
            base: std::sync::Arc::new(base.clone()),
            single: true,
        },
        crate::app::rewind::QuitTurn {
            session: member,
            cwd: repo,
            prompt_id: member_prompt,
            end_seq: 2,
            base: std::sync::Arc::new(base),
            single: false,
        },
    ];
    let store = app.rewind_store.clone();
    let started = Instant::now();
    rt.block_on(crate::app::rewind::save_quit_turns_within(
        turns,
        store.clone(),
        Duration::from_millis(0),
    ));
    assert!(started.elapsed() < Duration::from_secs(1));
    let log = store.open_session(
        single,
        &[crate::chat::rewind_store::MessageRef {
            id: single_prompt,
            seq: 1,
            is_user: true,
        }],
    );
    assert_eq!(log.len(), 1);
    assert!(log[0].untracked);
    assert_eq!(log[0].prompt_id, Some(single_prompt));
    assert!(!store.ids().contains(&member));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn quitting_with_no_running_turns_adds_no_wait() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    assert!(app.take_quit_turns().is_empty());
    let store = app.rewind_store.clone();
    let started = Instant::now();
    rt.block_on(crate::app::rewind::save_quit_turns(Vec::new(), store));
    assert!(started.elapsed() < Duration::from_millis(100));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_turn_that_ends_outside_git_notifies_the_relay() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let plain = dir.join("not-a-repo");
    std::fs::create_dir_all(&plain).unwrap();
    let plain = plain.canonicalize().unwrap();
    let mut rx = app.remote.capture_turn_notifications();
    let (mut vm, ids) = rewind_vm(&app, 1);
    let sid = vm.session.id;
    vm.cwd = plain.clone();
    vm.status = SessionStatus::Streaming;
    vm.rewind.turn_prompt = Some(ids[0]);
    vm.turn_base = None;
    let mut call = crate::app::new_message(&vm, Role::ToolCall, String::new(), Some("c1".into()));
    call.tool_name = Some("Edit".into());
    call.tool_payload_json = Some(format!(
        r#"{{"file_path":"{}","old_string":"a","new_string":"b"}}"#,
        plain.join("a.rs").display()
    ));
    vm.messages.push(call);
    let mut result = crate::app::new_message(&vm, Role::ToolResult, "ok".into(), Some("c1".into()));
    result.tool_name = Some("Edit".into());
    result.tool_payload_json = Some("{}".into());
    vm.messages.push(result);
    app.sessions.insert(sid, vm);
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Status(SessionStatus::Idle),
    });
    let got = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap()
    });
    let crate::remote::Ctl::TurnRecorded { session, prompt_id } = got else {
        panic!("unexpected control message");
    };
    assert_eq!(session, sid);
    assert_eq!(prompt_id, Some(ids[0]));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_member_turn_without_a_record_still_notifies_the_relay() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let plain = dir.join("not-a-repo");
    std::fs::create_dir_all(&plain).unwrap();
    let (mid, ids) = team_fixture(&mut app, &["neon"]);
    let member = ids[0];
    let prompt = {
        let vm = app.sessions.get_mut(&member).unwrap();
        vm.cwd = plain;
        vm.session.multi_session_id = Some(mid);
        push_user_message(vm, "edit".into(), None)
    };
    let mut rx = app.remote.capture_turn_notifications();
    app.on_app_event(AppEvent {
        session_id: Some(member),
        kind: AppEventKind::TurnFiles(crate::chat::turn_files::TurnChanges {
            untracked: true,
            ..Default::default()
        }),
    });
    let got = rx.try_recv().expect("member turn notification");
    let crate::remote::Ctl::TurnRecorded { session, prompt_id } = got else {
        panic!("unexpected control message");
    };
    assert_eq!(session, member);
    assert_eq!(prompt_id, Some(prompt));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_turn_with_no_record_of_its_edits_blocks_rewinding_what_came_before() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (mut vm, ids) = rewind_vm(&app, 3);
    let turn = |prompt, untracked| StoredTurn {
        prompt_id: Some(prompt),
        untracked,
        ..Default::default()
    };
    vm.rewind.log = vec![turn(ids[0], false), turn(ids[1], true), turn(ids[2], false)];
    // Rewinding to the first message would erase the second turn and keep its edits.
    assert_eq!(vm.rewindable(), HashSet::from([ids[2]]));

    // A turn that fails before its snapshot arrived is logged as such, not skipped.
    let sid = vm.session.id;
    vm.rewind.log = vec![turn(ids[0], false)];
    vm.status = SessionStatus::Streaming;
    vm.rewind.turn_prompt = Some(ids[1]);
    app.sessions.insert(sid, vm);
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Status(SessionStatus::Error("boom".into())),
    });
    let vm = &app.sessions[&sid];
    assert_eq!(vm.rewind.log.len(), 2);
    assert!(vm.rewind.log[1].untracked);
    assert!(vm.rewindable().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_failed_turn_still_records_the_files_it_changed() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = repo.canonicalize().unwrap();
    git_in(&repo, &["init", "-q"]);
    std::fs::write(repo.join("a.txt"), "base\n").unwrap();
    git_in(&repo, &["add", "."]);
    git_in(&repo, &["commit", "-qm", "init"]);

    let (mut vm, ids) = rewind_vm(&app, 1);
    vm.cwd = repo.clone();
    vm.status = SessionStatus::Streaming;
    vm.rewind.turn_prompt = Some(ids[0]);
    vm.turn_base = rt
        .block_on(crate::chat::turn_files::snapshot(&repo))
        .map(std::sync::Arc::new);
    assert!(vm.turn_base.is_some());
    let sid = vm.session.id;
    app.sessions.insert(sid, vm);

    // The turn edits a file and then the provider dies.
    std::fs::write(repo.join("a.txt"), "edited\n").unwrap();
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Status(SessionStatus::Error("boom".into())),
    });
    while app.sessions[&sid].rewind.log.is_empty() {
        pump(&mut app);
    }
    let log = &app.sessions[&sid].rewind.log;
    assert_eq!(log.len(), 1);
    assert!(!log[0].untracked);
    assert_eq!(log[0].files.len(), 1);
    assert_eq!(
        log[0].files[0].new,
        crate::chat::rewind_store::StoredFileState::Blob(crate::chat::rewind_store::hash_text(
            "edited\n"
        ))
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_queued_message_waits_for_the_ended_turns_comparison_and_starts_from_its_snapshot() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = repo.canonicalize().unwrap();
    git_in(&repo, &["init", "-q"]);
    std::fs::write(repo.join("a.txt"), "base\n").unwrap();
    git_in(&repo, &["add", "."]);
    git_in(&repo, &["commit", "-qm", "init"]);
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = cmd_tx;

    let (mut vm, ids) = rewind_vm(&app, 1);
    vm.cwd = repo.clone();
    vm.status = SessionStatus::Streaming;
    vm.rewind.turn_prompt = Some(ids[0]);
    vm.turn_snapshotting = true;
    vm.turn_base = rt
        .block_on(crate::chat::turn_files::snapshot(&repo))
        .map(std::sync::Arc::new);
    vm.queued.push_back("next".into());
    let sid = vm.session.id;
    app.sessions.insert(sid, vm);

    std::fs::write(repo.join("a.txt"), "turn one\n").unwrap();
    app.on_provider_event(
        sid,
        ProviderEvent::TurnComplete {
            usage: Default::default(),
            is_error: false,
            interrupted: false,
        },
    );
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Status(SessionStatus::Idle),
    });
    // Idle alone does not release the queue: the comparison is still running.
    assert!(cmd_rx.try_recv().is_err());
    assert_eq!(app.sessions[&sid].queued.len(), 1);

    while app.sessions[&sid].rewind.log.is_empty() {
        pump(&mut app);
    }
    let sent = cmd_rx.try_recv().expect("the queued message goes out");
    assert!(matches!(
        sent,
        ManagerCmd::Send { text, delivery: Some(Delivery::Queued), message_id: Some(_), .. }
            if text == "next"
    ));
    let vm = &app.sessions[&sid];
    // The comparison's own snapshot is the next turn's start, so no second one is awaited.
    assert!(vm.turn_base.is_some() && vm.turn_snapshotting);
    assert_eq!(vm.rewind.log.len(), 1);
    assert_eq!(vm.rewind.turn_prompt, vm.messages.last().map(|m| m.id));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_remote_prompt_shows_once_and_a_resolved_permission_clears_the_banner() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let mut session = crate::chat::composer::test_support::vm(String::new()).session;
    session.id = sid;
    let vm = app.build_session_vm(session, Vec::new(), SessionStatus::Idle);
    app.sessions.insert(sid, vm);

    let msg = new_message(&app.sessions[&sid], Role::User, "from phone".into(), None);
    let echo = |m: Message| AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::UserMessage { message: m },
    };
    app.on_app_event(echo(msg.clone()));
    assert_eq!(app.sessions[&sid].messages.len(), 1);
    assert!(app.sessions[&sid].scroll_to_end);
    // The same id again (a desktop send echoing back) adds nothing.
    app.on_app_event(echo(msg));
    assert_eq!(app.sessions[&sid].messages.len(), 1);

    app.on_provider_event(
        sid,
        ProviderEvent::PermissionRequest {
            request_id: "r1".into(),
            tool_use_id: "t1".into(),
            tool_name: "bash".into(),
            input_json: "{}".into(),
        },
    );
    assert!(app.sessions[&sid].pending_permission.is_some());
    let resolved = |id: &str| AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::PermissionResolved {
            request_id: id.into(),
            auto_enabled: false,
        },
    };
    app.on_app_event(resolved("other"));
    assert!(app.sessions[&sid].pending_permission.is_some());
    app.on_app_event(resolved("r1"));
    assert!(app.sessions[&sid].pending_permission.is_none());
    assert!(!app.sessions[&sid].session.auto_mode);
    // An approval that also turned Auto on shows it on the window.
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::PermissionResolved {
            request_id: "r2".into(),
            auto_enabled: true,
        },
    });
    assert!(app.sessions[&sid].session.auto_mode);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn live_assistant_reply_sorts_before_its_broadcast_despite_ui_delay() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let t1 = OffsetDateTime::now_utc() - time::Duration::seconds(5);
    let t2 = t1 + time::Duration::milliseconds(1);
    let ws = WorkspaceId::new();
    let multi_id = MultiSessionId::new();
    let member_id = SessionId::new();
    let multi = xade_core::MultiSession {
        id: multi_id,
        workspace_id: ws,
        title: "t".into(),
        preview_snippet: String::new(),
        created_at: t1,
        updated_at: t1,
        team_id: None,
        archived: false,
        roles: Vec::new(),
        style: None,

        inline_instructions: None,
    };
    let mut member = crate::chat::composer::test_support::vm(String::new()).session;
    member.id = member_id;
    member.workspace_id = ws;
    member.multi_session_id = Some(multi_id);
    member.agent_handle = Some("neon-1".into());
    app.insert_multi_vm(multi, vec![(member, Vec::new())], Vec::new());

    // Simulate runtime emitting the broadcast before the UI processes AssistantText on a later frame.
    app.on_app_event(AppEvent {
        session_id: None,
        kind: AppEventKind::MultiTeamMessage {
            multi_id,
            message: xade_core::TeamMessage {
                id: uuid::Uuid::new_v4(),
                multi_session_id: multi_id,
                seq: 1,
                kind: TeamMessageKind::Broadcast {
                    sender_handle: "neon-1".into(),
                    sender_provider: ProviderId::Antigravity,
                    targets: vec!["sonnet-1".into()],
                    delivery: None,
                    requested: Vec::new(),
                },
                content_text: "handing off phase 4".into(),
                created_at: t2,
            },
        },
    });
    app.on_app_event(AppEvent {
        session_id: Some(member_id),
        kind: AppEventKind::Provider(
            ProviderEvent::AssistantText {
                text: "Phase 3 complete.\n\n<broadcast to=\"@sonnet-1\">handing off phase 4</broadcast>"
                    .into(),
            },
            t1,
        ),
    });

    let mvm = app.multi_sessions.get_mut(&multi_id).unwrap();
    let feed = crate::windows::multi::combined_feed(mvm, &app.sessions);
    assert_eq!(feed.len(), 2);
    assert!(matches!(
        feed[0].kind,
        crate::windows::multi::CombinedKind::MemberReply { .. }
    ));
    assert!(matches!(
        feed[1].kind,
        crate::windows::multi::CombinedKind::Broadcast { .. }
    ));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_scheduled_run_starts_without_a_window_until_the_user_opens_it() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let mut session = crate::chat::composer::test_support::vm(String::new()).session;
    session.schedule_status = Some(xade_core::ScheduleStatus::Running);
    let id = session.id;
    let windows: Vec<WindowKind> = app.layout.all_kinds().collect();

    app.on_app_event(AppEvent {
        session_id: Some(id),
        kind: AppEventKind::SessionCreated(session.clone()),
    });
    assert!(!app.sessions.contains_key(&id));
    assert_eq!(app.layout.all_kinds().collect::<Vec<_>>(), windows);

    // The run's own events, and its closing, find no window and change nothing.
    for status in [SessionStatus::Streaming, SessionStatus::Closed] {
        app.on_app_event(AppEvent {
            session_id: Some(id),
            kind: AppEventKind::Status(status),
        });
    }
    assert!(!app.sessions.contains_key(&id));
    assert_eq!(app.layout.all_kinds().collect::<Vec<_>>(), windows);

    // The manager answers an Open of a run still going with its history.
    app.on_app_event(AppEvent {
        session_id: Some(id),
        kind: AppEventKind::SessionOpened {
            session,
            messages: Vec::new(),
        },
    });
    assert!(app.sessions.contains_key(&id));
    assert!(app.layout.contains_kind(WindowKind::Session(id)));

    app.on_app_event(AppEvent {
        session_id: None,
        kind: AppEventKind::SchedulesUpdated(Vec::new()),
    });
    assert!(app.schedules.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn archiving_a_session_hides_it_from_sidebar_and_home_but_keeps_it_searchable() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let root = dir.join("proj");
    std::fs::create_dir_all(&root).unwrap();
    let ws = WorkspaceId::new();
    let workspace = Workspace {
        id: ws,
        root_path: root,
        display_name: "proj".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    };
    app.writer
        .send(WriteOp::UpsertWorkspace(workspace.clone()))
        .unwrap();
    let mut session = new_session_row();
    let id = session.id;
    session.workspace_id = ws;
    session.title = "Archivable".into();
    session.origin = xade_core::SessionOrigin::Xade;
    app.writer.send(WriteOp::InsertSession(session)).unwrap();
    app.writer.flush().unwrap();
    app.home.workspaces = vec![workspace];
    app.home.scope = Some(ws);
    app.home.sidebar_expanded.insert(ws);
    app.refresh_cards();

    let wait = |app: &mut App, cond: &dyn Fn(&App) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !cond(app) {
            assert!(std::time::Instant::now() < deadline, "timed out");
            if let Ok(msg) = app
                .events_rx
                .recv_timeout(std::time::Duration::from_millis(100))
            {
                app.on_msg(msg);
            }
        }
    };
    wait(&mut app, &|a| {
        a.home.cards.iter().any(|c| c.session_id() == Some(id))
            && a.home
                .sidebar_sessions
                .get(&ws)
                .is_some_and(|cards| cards.iter().any(|c| c.session_id() == Some(id)))
    });

    app.set_archived(xade_store::CardTarget::Session(id), true);
    wait(&mut app, &|a| {
        a.home.cards.iter().all(|c| c.session_id() != Some(id))
            && a.home
                .sidebar_sessions
                .values()
                .flatten()
                .all(|c| c.session_id() != Some(id))
    });
    app.writer.flush().unwrap();
    let page = rt
        .block_on(app.reader.search(None, None, "Archivable".into(), 0, 24))
        .unwrap();
    let card = page
        .items
        .iter()
        .find(|c| c.session_id() == Some(id))
        .expect("archived session stays searchable");
    assert!(card.archived);

    app.set_archived(xade_store::CardTarget::Session(id), false);
    wait(&mut app, &|a| {
        a.home.cards.iter().any(|c| c.session_id() == Some(id))
            && a.home
                .sidebar_sessions
                .get(&ws)
                .is_some_and(|cards| cards.iter().any(|c| c.session_id() == Some(id)))
    });
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn token_rate_reading_is_live_for_two_seconds_then_held() {
    use std::time::{Duration, Instant};
    let now = Instant::now();
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.token_rate = Some((123.0, Some(now)));

    let live = vm
        .token_rate_state(now + Duration::from_millis(500))
        .unwrap();
    assert_eq!(
        live,
        TokenRateReading {
            rate: 123.0,
            live: true,
            remaining: Duration::from_millis(1500),
        }
    );
    assert_eq!(
        vm.live_rate(now + Duration::from_millis(500)),
        Some((123.0, Duration::from_millis(1500)))
    );

    let at_edge = vm.token_rate_state(now + Duration::from_secs(2)).unwrap();
    assert!(!at_edge.live);
    assert_eq!(at_edge.remaining, Duration::ZERO);
    assert_eq!(vm.live_rate(now + Duration::from_secs(2)), None);

    // A held rate is immediately dimmed and never live.
    vm.token_rate = Some((123.0, None));
    assert_eq!(
        vm.token_rate_state(now).unwrap(),
        TokenRateReading {
            rate: 123.0,
            live: false,
            remaining: Duration::ZERO,
        }
    );
    assert_eq!(vm.live_rate(now), None);
}

#[test]
fn turn_end_holds_done_ttft_and_dimmed_token_rate() {
    use std::time::{Duration, Instant};
    use xade_runtime::TtftEvent;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let mut session = crate::chat::composer::test_support::vm(String::new()).session;
    session.id = sid;
    let vm = app.build_session_vm(session, Vec::new(), SessionStatus::Streaming);
    app.sessions.insert(sid, vm);

    let status_event = |status: SessionStatus| AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Status(status),
    };
    let ttft_event = |ev: TtftEvent| AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Ttft(ev),
    };
    let rate_event = |rate: f32| AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::TokenRate(rate),
    };

    app.on_app_event(rate_event(120.0));
    app.on_app_event(ttft_event(TtftEvent::Done(1.2)));
    assert!(app.sessions[&sid].live_rate(Instant::now()).is_some());

    // TurnComplete holds the Done TTFT and dims the rate.
    app.on_provider_event(
        sid,
        ProviderEvent::TurnComplete {
            usage: xade_core::UsageTotals::default(),
            is_error: false,
            interrupted: false,
        },
    );
    assert_eq!(app.sessions[&sid].ttft, Some(TtftState::Done(1.2)));
    assert!(matches!(app.sessions[&sid].token_rate, Some((120.0, None))));
    let now = Instant::now();
    assert_eq!(app.sessions[&sid].live_rate(now), None);
    let held = app.sessions[&sid].token_rate_state(now).unwrap();
    assert!(!held.live);
    assert_eq!(held.remaining, Duration::ZERO);

    // Status Idle does the same.
    app.on_app_event(rate_event(90.0));
    app.on_app_event(ttft_event(TtftEvent::Done(0.8)));
    assert!(app.sessions[&sid].live_rate(Instant::now()).is_some());
    app.on_app_event(status_event(SessionStatus::Idle));
    assert_eq!(app.sessions[&sid].ttft, Some(TtftState::Done(0.8)));
    assert!(matches!(app.sessions[&sid].token_rate, Some((90.0, None))));
    assert_eq!(app.sessions[&sid].live_rate(Instant::now()), None);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn waiting_ttft_is_cleared_on_turn_end_and_errors() {
    use xade_runtime::TtftEvent;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let mut session = crate::chat::composer::test_support::vm(String::new()).session;
    session.id = sid;
    let vm = app.build_session_vm(session, Vec::new(), SessionStatus::Streaming);
    app.sessions.insert(sid, vm);

    let status_event = |status: SessionStatus| AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Status(status),
    };
    let started = AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Ttft(TtftEvent::Started),
    };

    for which in 0..5u8 {
        app.on_app_event(started.clone());
        assert!(
            matches!(app.sessions[&sid].ttft, Some(TtftState::Waiting(_))),
            "case {which}"
        );
        match which {
            0 => {
                app.on_provider_event(
                    sid,
                    ProviderEvent::TurnComplete {
                        usage: xade_core::UsageTotals::default(),
                        is_error: false,
                        interrupted: false,
                    },
                );
            }
            1 => app.on_app_event(status_event(SessionStatus::Idle)),
            2 => app.on_app_event(status_event(SessionStatus::Error("boom".into()))),
            3 => app.on_provider_event(sid, ProviderEvent::Error("bad".into())),
            _ => app.on_provider_event(sid, ProviderEvent::Exited { code: Some(1) }),
        }
        assert!(app.sessions[&sid].ttft.is_none(), "case {which}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn started_clears_old_rate_and_cli_started_turn_clears_metrics() {
    use xade_runtime::TtftEvent;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let mut session = crate::chat::composer::test_support::vm(String::new()).session;
    session.id = sid;
    let vm = app.build_session_vm(session, Vec::new(), SessionStatus::Idle);
    app.sessions.insert(sid, vm);

    let status_event = |status: SessionStatus| AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Status(status),
    };
    let ttft_event = |ev: TtftEvent| AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Ttft(ev),
    };

    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::TokenRate(80.0),
    });
    app.on_app_event(ttft_event(TtftEvent::Done(1.0)));
    assert!(app.sessions[&sid].token_rate.is_some());

    // Started clears the previous rate and begins a fresh wait.
    app.on_app_event(ttft_event(TtftEvent::Started));
    assert!(app.sessions[&sid].token_rate.is_none());
    assert!(matches!(
        app.sessions[&sid].ttft,
        Some(TtftState::Waiting(_))
    ));
    app.on_app_event(status_event(SessionStatus::Streaming));
    assert!(matches!(
        app.sessions[&sid].ttft,
        Some(TtftState::Waiting(_))
    ));

    // Finish the turn: Done TTFT and dimmed rate stay held.
    app.on_app_event(ttft_event(TtftEvent::Done(0.5)));
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::TokenRate(70.0),
    });
    app.on_app_event(status_event(SessionStatus::Idle));
    assert_eq!(app.sessions[&sid].ttft, Some(TtftState::Done(0.5)));
    assert!(matches!(app.sessions[&sid].token_rate, Some((70.0, None))));

    // A CLI-started turn (Idle -> Streaming with no Waiting) clears both.
    app.on_app_event(status_event(SessionStatus::Streaming));
    assert!(app.sessions[&sid].ttft.is_none());
    assert!(app.sessions[&sid].token_rate.is_none());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_edit_in_one_session_makes_a_check_in_another_session_stale() {
    use xade_proof::CheckStatus;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    app.app_started_at = OffsetDateTime::UNIX_EPOCH;
    let ws = WorkspaceId::new();
    let base = OffsetDateTime::now_utc() - time::Duration::seconds(10);
    let open = |sid: SessionId| {
        let mut vm = crate::chat::composer::test_support::vm(String::new());
        vm.session.id = sid;
        vm.session.workspace_id = ws;
        vm.cwd = dir.clone();
        vm.status = SessionStatus::Idle;
        vm
    };
    let check_sid = SessionId::new();
    let edit_sid = SessionId::new();
    app.sessions.insert(check_sid, open(check_sid));
    app.sessions.insert(edit_sid, open(edit_sid));

    app.on_provider_event_at(
        check_sid,
        ProviderEvent::ToolUse {
            tool_use_id: "check-1".into(),
            name: "Bash".into(),
            input_json: r#"{"command":"cargo test"}"#.into(),
        },
        base,
    );
    app.on_provider_event_at(
        check_sid,
        ProviderEvent::ToolResult {
            tool_use_id: "check-1".into(),
            output: "test result: ok. 5 passed; 0 failed".into(),
            is_error: false,
            structured_json: None,
        },
        base + time::Duration::seconds(1),
    );
    let read_check = |app: &mut App| {
        let vm = app.sessions.get_mut(&check_sid).unwrap();
        let messages = vm.messages.clone();
        vm.result_cards
            .get_cached(
                &messages,
                &dir,
                ProviderId::Claude,
                &Default::default(),
                None,
            )
            .checks
            .clone()
    };
    let checks = read_check(&mut app);
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].status, CheckStatus::Passed);
    assert_eq!(
        checks[0].shown_status(app.workspace_last_edit_for(ws, &dir), app.app_started_at),
        CheckStatus::Passed
    );

    // Another session in the same workspace saves an edit after the check started.
    let edit_at = base + time::Duration::seconds(3);
    app.on_provider_event_at(
        edit_sid,
        ProviderEvent::ToolUse {
            tool_use_id: "edit-1".into(),
            name: "Edit".into(),
            input_json: r#"{"file_path":"a.rs"}"#.into(),
        },
        edit_at - time::Duration::seconds(1),
    );
    app.on_provider_event_at(
        edit_sid,
        ProviderEvent::ToolResult {
            tool_use_id: "edit-1".into(),
            output: "ok".into(),
            is_error: false,
            structured_json: None,
        },
        edit_at,
    );
    let last_edit = app.workspace_last_edit_for(ws, &dir);
    assert_eq!(last_edit.and_then(|edit| edit.newest()), Some(edit_at));
    assert_eq!(
        checks[0].shown_status(last_edit, app.app_started_at),
        CheckStatus::OutOfDate,
        "the other session's edit staled this session's passing check"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn turn_files_events_update_workspace_last_edit() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let ws = WorkspaceId::new();
    let sid = SessionId::new();
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session.id = sid;
    vm.session.workspace_id = ws;
    vm.cwd = dir.clone();
    vm.status = SessionStatus::Idle;
    app.sessions.insert(sid, vm);

    let file = dir.join("changed.rs");
    std::fs::write(&file, "one\n").unwrap();
    let mtime = OffsetDateTime::from(std::fs::metadata(&file).unwrap().modified().unwrap());
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::TurnFiles(crate::chat::turn_files::TurnChanges {
            files: vec![crate::chat::turn_files::TurnFile {
                path: file,
                added: 1,
                removed: 0,
                old: String::new(),
                new: "one\n".into(),
                old_state: crate::chat::turn_files::FileState::Missing,
                new_state: crate::chat::turn_files::FileState::Text("one\n".into()),
                committed: false,
                owner: Default::default(),
            }],
            ..Default::default()
        }),
    });
    for _ in 0..100 {
        if app.workspace_last_edit_for(ws, &dir).is_some() {
            break;
        }
        pump(&mut app);
    }
    assert_eq!(
        app.workspace_last_edit_for(ws, &dir)
            .and_then(|edit| edit.files),
        Some(mtime)
    );

    // An untracked turn has unknown changes; its arrival notes an edit even with no files.
    let earlier = app
        .workspace_last_edit_for(ws, &dir)
        .and_then(|edit| edit.files)
        .unwrap();
    app.on_msg(crate::app::msg::UiMsg::TurnFiles {
        session: sid,
        anchor: uuid::Uuid::new_v4(),
        changes: crate::chat::turn_files::TurnChanges {
            untracked: true,
            ..Default::default()
        },
        stored: None,
        next_base: None,
        turn_clean: None,
        turn_check_state: None,
    });
    for _ in 0..100 {
        if app
            .workspace_last_edit_for(ws, &dir)
            .and_then(|edit| edit.files)
            .is_some_and(|at| at > earlier)
        {
            break;
        }
        pump(&mut app);
    }
    assert!(
        app.workspace_last_edit_for(ws, &dir)
            .and_then(|edit| edit.files)
            .is_some_and(|at| at > earlier),
        "an untracked TurnFiles event must not leave the workspace unedited"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn builder_checks_live_in_its_worktree_and_landing_marks_the_main_root_stale() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let ws = WorkspaceId::new();
    let root = dir.join("repo");
    let worktree = dir.join("worktrees").join("chat").join("builder-1");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&worktree).unwrap();
    app.home.workspaces = vec![Workspace {
        id: ws,
        root_path: root.clone(),
        display_name: "repo".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    }];
    // A Builder's SessionVm works in its worktree and remembers the main folder.
    let mut session = new_session_row();
    session.id = SessionId::new();
    session.workspace_id = ws;
    session.agent_handle = Some("builder-1".into());
    session.worktree_path = Some(worktree.clone());
    let vm = app.build_session_vm(session.clone(), Vec::new(), SessionStatus::Idle);
    assert_eq!(vm.cwd, worktree);
    assert_eq!(vm.main_cwd, root);
    assert_eq!(app.check_root(&vm), worktree);
    let sid = session.id;
    app.sessions.insert(sid, vm);

    // A Builder's edit marks its worktree check root, never the main workspace root.
    let file = worktree.join("a.rs");
    std::fs::write(&file, "fn main() {}\n").unwrap();
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::TurnFiles(crate::chat::turn_files::TurnChanges {
            files: vec![crate::chat::turn_files::TurnFile {
                path: file,
                added: 1,
                removed: 0,
                old: String::new(),
                new: "fn main() {}\n".into(),
                old_state: crate::chat::turn_files::FileState::Missing,
                new_state: crate::chat::turn_files::FileState::Text("fn main() {}\n".into()),
                committed: false,
                owner: Default::default(),
            }],
            ..Default::default()
        }),
    });
    for _ in 0..100 {
        if app.check_last_edit_for(&app.sessions[&sid]).is_some() {
            break;
        }
        pump(&mut app);
    }
    assert!(app.check_last_edit_for(&app.sessions[&sid]).is_some());
    assert!(
        app.workspace_last_edit_for(ws, &root).is_none(),
        "a Builder's edit must leave the main folder's checks fresh"
    );

    // Nothing was left to land: the card says landed, and the main folder did not change.
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::WorktreeLanded {
            session_id: sid,
            at: OffsetDateTime::now_utc(),
            files: Vec::new(),
        },
    });
    assert!(app.sessions[&sid].session.worktree_landed_at.is_some());
    assert!(app.workspace_last_edit_for(ws, &root).is_none());

    // Landing records the edit on the main root, so checks there become out of date.
    let at = OffsetDateTime::now_utc() + time::Duration::seconds(5);
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::WorktreeLanded {
            session_id: sid,
            at,
            files: vec![xade_runtime::worktree::LandedFile {
                status: 'A',
                path: "a.rs".into(),
            }],
        },
    });
    assert_eq!(app.sessions[&sid].session.worktree_landed_at, Some(at));
    assert_eq!(
        app.workspace_last_edit_for(ws, &root)
            .and_then(|edit| edit.files),
        Some(at)
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn worktree_events_update_the_card_state_and_results() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let path = dir.join("worktrees/chat/builder-1");
    std::fs::create_dir_all(&path).unwrap();
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session.id = sid;
    vm.session.agent_handle = Some("builder-1".into());
    vm.session.worktree_path = Some(path.clone());
    vm.worktree_exists = true;
    vm.worktree_landing = true;
    vm.worktree_error = Some("old".into());
    app.sessions.insert(sid, vm);

    // A kept removal keeps the folder and shows its reason; a removal clears both.
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::WorktreeRemoved {
            session_id: sid,
            path: path.clone(),
            kept: Some("work not landed".into()),
        },
    });
    let vm = &app.sessions[&sid];
    assert!(
        vm.worktree_exists
            && vm.worktree_error.as_deref() == Some("Worktree not removed: work not landed")
    );
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::WorktreeRemoved {
            session_id: sid,
            path: path.clone(),
            kept: None,
        },
    });
    let vm = &app.sessions[&sid];
    assert!(!vm.worktree_exists && vm.worktree_error.is_none());

    // Landing answers a pending button and records the main root edit.
    let at = OffsetDateTime::now_utc();
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::WorktreeLanded {
            session_id: sid,
            at,
            files: vec![xade_runtime::worktree::LandedFile {
                status: 'A',
                path: "a.rs".into(),
            }],
        },
    });
    let vm = &app.sessions[&sid];
    assert!(!vm.worktree_landing && vm.worktree_exists);
    assert_eq!(vm.session.worktree_landed_at, Some(at));
    assert_eq!(
        app.workspace_last_edit_for(vm.session.workspace_id, &vm.main_cwd)
            .and_then(|edit| edit.files),
        Some(at)
    );

    // A failed user action clears the pending state and keeps the error text under the card.
    app.sessions.get_mut(&sid).unwrap().worktree_landing = true;
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Error(
            "@builder-1's work conflicts with the main folder in a.rs".into(),
        ),
    });
    let vm = &app.sessions[&sid];
    assert!(!vm.worktree_landing);
    assert!(vm
        .worktree_error
        .as_deref()
        .is_some_and(|e| e.contains("conflicts with the main folder in a.rs")));

    // A cleanup result clears the running flag and is recorded for Settings.
    app.worktrees_cleaning = true;
    app.on_app_event(AppEvent {
        session_id: None,
        kind: AppEventKind::WorktreesCleaned {
            removed: 0,
            kept: vec![(path, "work not landed".into())],
        },
    });
    assert!(!app.worktrees_cleaning);
    assert_eq!(
        app.worktrees_cleaned,
        Some((
            0,
            vec![(
                dir.join("worktrees/chat/builder-1"),
                "work not landed".into()
            )]
        ))
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_lockfile_rewritten_during_a_check_does_not_stale_its_passes() {
    use xade_proof::CheckStatus;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    app.app_started_at = OffsetDateTime::UNIX_EPOCH;
    let ws = WorkspaceId::new();
    let sid = SessionId::new();
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session.id = sid;
    vm.session.workspace_id = ws;
    vm.cwd = dir.clone();
    vm.status = SessionStatus::Idle;
    app.sessions.insert(sid, vm);

    let base = OffsetDateTime::now_utc() - time::Duration::seconds(100);
    let manifest = dir.join("Cargo.toml");
    let lock = dir.join("Cargo.lock");
    std::fs::write(&manifest, "[package]\nname = \"x\"\n").unwrap();
    std::fs::write(&lock, "lock\n").unwrap();
    let set_mtime = |path: &std::path::Path, at: OffsetDateTime| {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(std::time::SystemTime::from(at))
            .unwrap();
    };
    let edit_at = base - time::Duration::seconds(2);
    set_mtime(&manifest, edit_at);
    set_mtime(&lock, base + time::Duration::seconds(1));

    app.on_provider_event_at(
        sid,
        ProviderEvent::ToolUse {
            tool_use_id: "edit-1".into(),
            name: "Edit".into(),
            input_json: r#"{"file_path":"Cargo.toml","old_string":"a","new_string":"b"}"#.into(),
        },
        edit_at - time::Duration::seconds(1),
    );
    app.on_provider_event_at(
        sid,
        ProviderEvent::ToolResult {
            tool_use_id: "edit-1".into(),
            output: "ok".into(),
            is_error: false,
            structured_json: None,
        },
        edit_at,
    );
    app.on_provider_event_at(
        sid,
        ProviderEvent::ToolUse {
            tool_use_id: "check-1".into(),
            name: "Bash".into(),
            input_json: r#"{"command":"cargo metadata && cargo fmt --check && cargo test"}"#.into(),
        },
        base,
    );
    app.on_provider_event_at(
        sid,
        ProviderEvent::ToolResult {
            tool_use_id: "check-1".into(),
            output: "test result: ok. 5 passed; 0 failed".into(),
            is_error: false,
            structured_json: None,
        },
        base + time::Duration::seconds(2),
    );
    app.on_provider_event_at(
        sid,
        ProviderEvent::AssistantText {
            text: "done\n\n```checks\npass | format | Checked | cargo fmt --check\npass | tests | Tested | cargo test\n```".into(),
        },
        base + time::Duration::seconds(3),
    );

    let anchor = app.sessions[&sid].messages.last().unwrap().id;
    let turn_file = |path: std::path::PathBuf, new: &str| crate::chat::turn_files::TurnFile {
        path,
        added: 1,
        removed: 0,
        old: String::new(),
        new: new.into(),
        old_state: crate::chat::turn_files::FileState::Missing,
        new_state: crate::chat::turn_files::FileState::Text(new.into()),
        committed: false,
        owner: Default::default(),
    };
    app.on_msg(crate::app::msg::UiMsg::TurnFiles {
        session: sid,
        anchor,
        changes: crate::chat::turn_files::TurnChanges {
            files: vec![turn_file(manifest, "b"), turn_file(lock, "lock")],
            ..Default::default()
        },
        stored: None,
        next_base: None,
        turn_clean: None,
        turn_check_state: None,
    });
    for _ in 0..100 {
        if app
            .workspace_last_edit_for(ws, &dir)
            .is_some_and(|edit| edit.locks.is_some())
        {
            break;
        }
        pump(&mut app);
    }
    let read_check = |app: &mut App| {
        let vm = app.sessions.get_mut(&sid).unwrap();
        let messages = vm.messages.clone();
        vm.result_cards
            .get_cached(
                &messages,
                &dir,
                ProviderId::Claude,
                &Default::default(),
                None,
            )
            .checks
            .clone()
    };
    let checks = read_check(&mut app);
    assert_eq!(checks.len(), 2, "{checks:?}");
    for check in &checks {
        assert_eq!(check.status, CheckStatus::Passed, "{check:?}");
        assert_eq!(
            check.shown_status(app.workspace_last_edit_for(ws, &dir), app.app_started_at),
            CheckStatus::Passed,
            "{check:?}"
        );
    }

    // An editor save of the lockfile is a deliberate file edit and stales the passes.
    app.note_workspace_edit(&dir, base + time::Duration::seconds(1));
    assert_eq!(
        checks[0].shown_status(app.workspace_last_edit_for(ws, &dir), app.app_started_at),
        CheckStatus::OutOfDate,
        "a lockfile saved in the editor during the run"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_steered_prompt_during_an_autonomous_turn_keeps_the_marker() {
    use crate::chat::conversation::finished_turns;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let ws = WorkspaceId::new();
    let sid = SessionId::new();
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session.id = sid;
    vm.session.workspace_id = ws;
    vm.cwd = dir.clone();
    vm.status = SessionStatus::Idle;
    let first = crate::app::new_message(&vm, Role::User, "first".into(), None);
    let reply = crate::app::new_message(&vm, Role::Assistant, "done".into(), None);
    vm.messages.extend([first, reply]);
    app.sessions.insert(sid, vm);

    let now = OffsetDateTime::now_utc();
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::AutonomousTurn,
    });
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Status(SessionStatus::Streaming),
    });
    app.on_provider_event_at(sid, ProviderEvent::TextDelta("streaming".into()), now);
    let mut steered =
        crate::app::new_message(&app.sessions[&sid], Role::User, "steer".into(), None);
    steered.tool_name = Some(Delivery::Steered.tag().to_string());
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::UserMessage { message: steered },
    });
    app.on_provider_event_at(
        sid,
        ProviderEvent::AssistantText {
            text: "final".into(),
        },
        now + time::Duration::seconds(1),
    );

    let vm = &app.sessions[&sid];
    assert_eq!(vm.messages.len(), 4);
    assert_eq!(vm.messages[2].role, Role::Assistant);
    assert_eq!(vm.messages[2].content_text, "final");
    assert!(
        vm.messages[2].starts_turn,
        "the flushed assistant message starts the autonomous turn"
    );
    assert_eq!(vm.messages[3].role, Role::User);
    assert!(
        !vm.messages[3].starts_turn,
        "the steered user message does not start a turn"
    );
    assert!(
        finished_turns(&vm.messages, true).contains(&(0, 1)),
        "Turn 1 stays finished while the autonomous turn is running"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn deleting_a_file_before_a_background_check_does_not_stale_it() {
    use xade_proof::CheckStatus;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    app.app_started_at = OffsetDateTime::UNIX_EPOCH;
    let ws = WorkspaceId::new();
    let sid = SessionId::new();
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session.id = sid;
    vm.session.workspace_id = ws;
    vm.cwd = dir.clone();
    vm.status = SessionStatus::Idle;
    app.sessions.insert(sid, vm);

    // The turn deleted `old.rs` before starting a background check at `check_at`.
    let old_parent = dir.join("src");
    std::fs::create_dir_all(&old_parent).unwrap();
    let old_path = old_parent.join("old.rs");
    std::fs::write(&old_path, "fn old() {}\n").unwrap();
    std::fs::remove_file(&old_path).unwrap();
    let parent_mtime =
        OffsetDateTime::from(std::fs::metadata(&old_parent).unwrap().modified().unwrap());
    std::thread::sleep(std::time::Duration::from_millis(20));
    let check_at = OffsetDateTime::now_utc();
    assert!(check_at > parent_mtime);
    app.on_provider_event_at(
        sid,
        ProviderEvent::ToolUse {
            tool_use_id: "bg-1".into(),
            name: "Bash".into(),
            input_json: r#"{"command":"cargo test"}"#.into(),
        },
        check_at,
    );
    app.on_provider_event_at(
        sid,
        ProviderEvent::ToolResult {
            tool_use_id: "bg-1".into(),
            output: "running in background".into(),
            is_error: false,
            structured_json: Some(r#"{"backgroundTaskId":"bg-1"}"#.into()),
        },
        check_at + time::Duration::seconds(1),
    );

    // Turn ends and its TurnFiles scan reports the deleted file; the scan arrives after the
    // check started.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let anchor = app.sessions[&sid].messages.last().unwrap().id;
    app.on_msg(crate::app::msg::UiMsg::TurnFiles {
        session: sid,
        anchor,
        changes: crate::chat::turn_files::TurnChanges {
            files: vec![crate::chat::turn_files::TurnFile {
                path: old_path,
                added: 0,
                removed: 1,
                old: "fn old() {}\n".into(),
                new: String::new(),
                old_state: crate::chat::turn_files::FileState::Text("fn old() {}\n".into()),
                new_state: crate::chat::turn_files::FileState::Missing,
                committed: false,
                owner: Default::default(),
            }],
            ..Default::default()
        },
        stored: None,
        next_base: None,
        turn_clean: None,
        turn_check_state: None,
    });
    for _ in 0..100 {
        if app.workspace_last_edit_for(ws, &dir).is_some() {
            break;
        }
        pump(&mut app);
    }
    let recorded = app
        .workspace_last_edit_for(ws, &dir)
        .and_then(|edit| edit.files)
        .expect("the deleted file's scan landed");

    // Background check completes successfully; no edit happened after `check_at`.
    app.on_provider_event_at(
        sid,
        ProviderEvent::TaskEnded {
            tool_use_id: "bg-1".into(),
            end: xade_core::TaskEnd::Completed,
        },
        OffsetDateTime::now_utc(),
    );
    let read_check = |app: &mut App| {
        let vm = app.sessions.get_mut(&sid).unwrap();
        let messages = vm.messages.clone();
        let running = vm.background_checks.clone();
        vm.result_cards
            .get_cached(&messages, &dir, ProviderId::Claude, &running, None)
            .checks
            .clone()
    };
    let checks = read_check(&mut app);
    assert_eq!(checks.len(), 1);
    assert_eq!(
        checks[0].shown_status(app.workspace_last_edit_for(ws, &dir), app.app_started_at),
        CheckStatus::Passed,
        "a deletion earlier in the same turn must not stale a check started after it"
    );

    // Control: a real edit after `check_at` and the recorded edit still stales the check.
    let edit_at = OffsetDateTime::now_utc() + time::Duration::seconds(1);
    assert!(edit_at > check_at && edit_at > recorded);
    app.on_provider_event_at(
        sid,
        ProviderEvent::ToolUse {
            tool_use_id: "edit-later".into(),
            name: "Edit".into(),
            input_json: r#"{"file_path":"a.rs"}"#.into(),
        },
        edit_at,
    );
    app.on_provider_event_at(
        sid,
        ProviderEvent::ToolResult {
            tool_use_id: "edit-later".into(),
            output: "ok".into(),
            is_error: false,
            structured_json: None,
        },
        edit_at,
    );
    assert_eq!(
        checks[0].shown_status(app.workspace_last_edit_for(ws, &dir), app.app_started_at),
        CheckStatus::OutOfDate,
        "a real edit after the check started must still mark it out of date"
    );
    let _ = std::fs::remove_dir_all(dir);
}

fn proof_git(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn init_proof_repo(dir: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    proof_git(dir, &["init", "-q"]);
    proof_git(dir, &["config", "user.email", "test@example.com"]);
    proof_git(dir, &["config", "user.name", "Test"]);
}

fn proof_write(dir: &std::path::Path, rel: &str, text: &str) {
    let path = dir.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, text).unwrap();
}

fn proof_session(app: &mut App, ws: WorkspaceId, sid: SessionId, cwd: &std::path::Path) {
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session.id = sid;
    vm.session.workspace_id = ws;
    vm.cwd = cwd.to_path_buf();
    vm.status = SessionStatus::Idle;
    app.sessions.insert(sid, vm);
}

fn local_run_fixture(
    session_id: SessionId,
    id: &str,
    command: &str,
    exit_code: Option<i32>,
    at: OffsetDateTime,
) -> xade_core::LocalCheckRun {
    xade_core::LocalCheckRun {
        id: id.into(),
        session_id,
        command: command.into(),
        exit_code,
        output: "out".into(),
        started_at: at,
        ended_at: at + time::Duration::seconds(1),
        tree_print: None,
        output_cut: false,
        branch: None,
    }
}

fn local_done(session_id: SessionId, id: &str, run: xade_core::LocalCheckRun) -> UiMsg {
    UiMsg::LocalCheckDone {
        session: session_id,
        id: id.into(),
        report: crate::app::local_check::LocalCheckReport {
            take_prints: true,
            started_at: Some(run.started_at),
            before: Err(xade_proof::PrintError::Unsupported),
            after: Err(xade_proof::PrintError::Unsupported),
            after_at: run.ended_at,
            outcome: Ok(run),
        },
    }
}

fn running_local(
    id: &str,
    name: &str,
    command: &str,
) -> crate::app::local_check::RunningLocalCheck {
    crate::app::local_check::RunningLocalCheck {
        id: id.into(),
        name: name.into(),
        command: command.into(),
        cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        pid: std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0)),
        was_failed: true,
    }
}

#[test]
fn run_all_starts_each_queued_check_after_the_one_before_it() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let queued = |command: &str| crate::app::local_check::LocalCheckRequest {
        name: command.into(),
        command: command.into(),
        was_failed: false,
    };
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session.id = sid;
    vm.cwd = dir.clone();
    vm.local_check = Some(running_local("run-1", "tests", "cargo test"));
    vm.run_all = Some([queued("exit 0")].into());
    app.sessions.insert(sid, vm);
    let now = OffsetDateTime::now_utc();

    let run = local_run_fixture(sid, "run-1", "cargo test", Some(1), now);
    app.on_msg(local_done(sid, "run-1", run));
    let next = app.sessions[&sid].local_check.clone().expect("next starts");
    assert_eq!(next.command, "exit 0", "a failure does not stop the rest");
    assert!(app.sessions[&sid].run_all.is_some(), "the last is running");

    let run = local_run_fixture(sid, &next.id, "exit 0", Some(0), now);
    app.on_msg(local_done(sid, &next.id, run));
    assert!(app.sessions[&sid].local_check.is_none());
    assert!(app.sessions[&sid].run_all.is_none());

    // Cancelling drops the queue, and so does a turn that started meanwhile.
    let vm = app.sessions.get_mut(&sid).unwrap();
    vm.local_check = Some(running_local("run-2", "tests", "cargo test"));
    vm.run_all = Some([queued("exit 0")].into());
    vm.cancel_local_check();
    assert!(vm.run_all.is_none());
    vm.local_check = Some(running_local("run-3", "tests", "cargo test"));
    vm.run_all = Some([queued("exit 0")].into());
    vm.status = SessionStatus::Streaming;
    let run = local_run_fixture(sid, "run-3", "cargo test", Some(0), now);
    app.on_msg(local_done(sid, "run-3", run));
    assert!(app.sessions[&sid].local_check.is_none());
    assert!(app.sessions[&sid].run_all.is_none());
}

#[test]
fn a_local_run_in_a_subfolder_leaves_the_roots_tree_print_unchanged() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let root = dir.join("root");
    let sub = root.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let ws = WorkspaceId::new();
    let ws_row = Workspace {
        id: ws,
        root_path: root.clone(),
        display_name: "root".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    };
    let sid = SessionId::new();
    let mut session = crate::chat::composer::test_support::vm(String::new()).session;
    session.id = sid;
    session.workspace_id = ws;
    app.home.workspaces = vec![ws_row.clone()];
    app.writer.send(WriteOp::UpsertWorkspace(ws_row)).unwrap();
    app.writer
        .send(WriteOp::InsertSession(session.clone()))
        .unwrap();
    let now = OffsetDateTime::now_utc();
    let initial_time = now - time::Duration::seconds(20);
    let old_print = xade_proof::TreePrint {
        files: [1; 16],
        locks: [2; 16],
    };
    let new_print = xade_proof::TreePrint {
        files: [3; 16],
        locks: [4; 16],
    };
    app.workspace_last_edit.insert(
        root.clone(),
        LastEdit {
            tree: Some((old_print, initial_time)),
            ..Default::default()
        },
    );
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session = session;
    vm.cwd = sub;
    vm.local_check = Some(running_local("run-1", "tests", "cargo test"));
    app.sessions.insert(sid, vm);

    let run = local_run_fixture(sid, "run-1", "cargo test", Some(0), now);
    app.on_msg(UiMsg::LocalCheckDone {
        session: sid,
        id: "run-1".into(),
        report: crate::app::local_check::LocalCheckReport {
            take_prints: false,
            started_at: Some(now),
            before: Ok(old_print),
            after: Ok(new_print),
            after_at: now + time::Duration::seconds(1),
            outcome: Ok(run),
        },
    });
    app.writer.flush().unwrap();
    assert_eq!(
        app.workspace_last_edit
            .get(&root)
            .and_then(|edit| edit.tree),
        Some((old_print, initial_time)),
        "a subfolder run must not merge its print under the root key"
    );
    let saved = &app.sessions[&sid].local_check_runs[0];
    assert!(saved.tree_print.is_none());
    assert!(!app.sessions[&sid].has_tree_print);
    let stored = rt.block_on(app.reader.check_runs(sid)).unwrap();
    assert_eq!(stored.len(), 1);
    assert!(stored[0].tree_print.is_none());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_local_check_done_after_cancel_or_rewind_stores_nothing() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let now = OffsetDateTime::now_utc();
    let old = local_run_fixture(
        sid,
        "old",
        "cargo test",
        Some(1),
        now - time::Duration::seconds(10),
    );
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session.id = sid;
    vm.cwd = dir.clone();
    vm.local_check_runs = vec![old.clone()];
    vm.local_check = Some(running_local("run-1", "tests", "cargo test"));
    app.sessions.insert(sid, vm);

    // Cancelled: the late completion must not overwrite the old result or reach the store.
    let cancel = app.sessions[&sid]
        .local_check
        .as_ref()
        .unwrap()
        .cancel
        .clone();
    app.sessions.get_mut(&sid).unwrap().cancel_local_check();
    assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
    let newer = local_run_fixture(sid, "run-1", "cargo test", Some(0), now);
    app.on_msg(local_done(sid, "run-1", newer));
    app.writer.flush().unwrap();
    assert_eq!(app.sessions[&sid].local_check_runs, vec![old.clone()]);
    assert!(rt.block_on(app.reader.check_runs(sid)).unwrap().is_empty());

    // Rewound: a late completion with the old id is dropped and the runs stay cleared.
    app.sessions.get_mut(&sid).unwrap().local_check =
        Some(running_local("run-2", "tests", "cargo test"));
    app.sessions.get_mut(&sid).unwrap().local_check_error =
        Some(crate::app::local_check::LocalCheckError {
            name: "tests".into(),
            message: "Could not run check (exit code 127)".into(),
            prompt: Some("Run this check".into()),
        });
    app.on_session_rewound(sid, Vec::new());
    assert!(app.sessions[&sid].local_check_runs.is_empty());
    assert!(app.sessions[&sid].local_check_error.is_none());
    let late = local_run_fixture(sid, "run-2", "cargo test", Some(0), now);
    app.on_msg(local_done(sid, "run-2", late));
    app.writer.flush().unwrap();
    assert!(app.sessions[&sid].local_check_runs.is_empty());
    assert!(
        rt.block_on(app.reader.check_runs(sid)).unwrap().is_empty(),
        "no stale completion was persisted"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn last_updated_after_reloading_check_runs_keeps_the_stored_date() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let ws = WorkspaceId::new();
    let sid = SessionId::new();
    let workspace = Workspace {
        id: ws,
        root_path: dir.clone(),
        display_name: "workspace".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    };
    let mut session = crate::chat::composer::test_support::vm(String::new()).session;
    session.id = sid;
    session.workspace_id = ws;
    app.home.workspaces = vec![workspace.clone()];
    app.writer
        .send(WriteOp::UpsertWorkspace(workspace))
        .unwrap();
    app.writer
        .send(WriteOp::InsertSession(session.clone()))
        .unwrap();
    let base = OffsetDateTime::now_utc() - time::Duration::seconds(60);
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session = session;
    vm.cwd = dir.clone();
    vm.status = SessionStatus::Idle;
    let user = crate::app::session_vm::new_message_at(&vm, Role::User, "go".into(), None, base);
    let mut call = crate::app::session_vm::new_message_at(
        &vm,
        Role::ToolCall,
        String::new(),
        Some("c1".into()),
        base + time::Duration::seconds(1),
    );
    call.tool_name = Some("Bash".into());
    call.tool_payload_json = Some(r#"{"command":"cargo test"}"#.into());
    let mut result = crate::app::session_vm::new_message_at(
        &vm,
        Role::ToolResult,
        "test result: FAILED. 1 failed".into(),
        Some("c1".into()),
        base + time::Duration::seconds(2),
    );
    result.is_error = true;
    let reply = crate::app::session_vm::new_message_at(
        &vm,
        Role::Assistant,
        "done\n\n```checks\nfail | tests | Tests | cargo test\n```".into(),
        None,
        base + time::Duration::seconds(3),
    );
    vm.messages = vec![user, call, result, reply];
    let messages = vm.messages.clone();
    let started = base + time::Duration::seconds(10);
    let run = local_run_fixture(sid, "run-1", "cargo test", Some(0), started);
    vm.local_check = Some(running_local("run-1", "tests", "cargo test"));
    app.sessions.insert(sid, vm);
    app.on_msg(local_done(sid, "run-1", run.clone()));
    app.writer.flush().unwrap();
    let stored = rt.block_on(app.reader.check_runs(sid)).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(
        stored[0].ended_at.unix_timestamp(),
        run.ended_at.unix_timestamp()
    );
    app.on_msg(UiMsg::LocalCheckRuns {
        session: sid,
        runs: stored.clone(),
    });
    assert_eq!(app.sessions[&sid].local_check_runs, stored);
    let vm = app.sessions.get_mut(&sid).unwrap();
    let merged = vm
        .result_cards
        .get_with_later(
            &messages,
            &[],
            &stored,
            &dir,
            ProviderId::Claude,
            &std::collections::HashSet::new(),
            None,
        )
        .clone();
    assert_eq!(merged.last_updated(), Some(stored[0].ended_at));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_local_check_exit_127_sets_the_card_error_and_keeps_the_old_run_and_vm_error() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let now = OffsetDateTime::now_utc();
    let old = local_run_fixture(
        sid,
        "old",
        "cargo test",
        Some(1),
        now - time::Duration::seconds(10),
    );
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session.id = sid;
    vm.cwd = dir.clone();
    vm.error = Some("earlier error".into());
    vm.local_check_runs = vec![old.clone()];
    vm.local_check = Some(running_local("run-1", "tests", "cargo test"));
    app.sessions.insert(sid, vm);
    app.on_msg(UiMsg::LocalCheckDone {
        session: sid,
        id: "run-1".into(),
        report: crate::app::local_check::LocalCheckReport {
            take_prints: false,
            started_at: Some(now),
            before: Err(xade_proof::PrintError::Unsupported),
            after: Err(xade_proof::PrintError::Unsupported),
            after_at: now,
            outcome: Err(crate::app::local_check::LocalCheckFailure::ExitCode {
                code: 127,
                detail: Some("sh: 1: missing: not found".into()),
            }),
        },
    });
    app.writer.flush().unwrap();
    let vm = &app.sessions[&sid];
    assert!(vm.local_check.is_none());
    assert_eq!(
        vm.error.as_deref(),
        Some("earlier error"),
        "the provider error is left alone"
    );
    let error = vm.local_check_error.as_ref().expect("card error");
    assert_eq!(error.name, "tests");
    assert_eq!(
        error.message,
        "Could not run tests: sh: 1: missing: not found"
    );
    let prompt = error.prompt.as_ref().expect("ask prompt");
    assert_eq!(
        prompt,
        "Run this check:\n- tests: `cargo test`\n\nRun only this check, do not change any files, and report the result."
    );
    assert!(
        !prompt.contains("not found"),
        "the error text stays out of the prompt"
    );
    assert_eq!(vm.local_check_runs, vec![old], "the old row stays");
    assert!(
        rt.block_on(app.reader.check_runs(sid)).unwrap().is_empty(),
        "a failed run stores nothing"
    );

    app.sessions.get_mut(&sid).unwrap().local_check =
        Some(running_local("run-start", "tests", "cargo test"));
    app.on_msg(UiMsg::LocalCheckDone {
        session: sid,
        id: "run-start".into(),
        report: crate::app::local_check::LocalCheckReport {
            take_prints: false,
            started_at: Some(now),
            before: Err(xade_proof::PrintError::Unsupported),
            after: Err(xade_proof::PrintError::Unsupported),
            after_at: now,
            outcome: Err(crate::app::local_check::LocalCheckFailure::Spawn(
                "no shell".into(),
            )),
        },
    });
    let error = app.sessions[&sid]
        .local_check_error
        .as_ref()
        .expect("start failure error");
    assert_eq!(error.message, "Could not start tests: no shell");
    assert!(error.prompt.is_some());

    app.sessions.get_mut(&sid).unwrap().local_check =
        Some(running_local("run-2", "tests", "cargo test"));
    let missing = dir.join("gone");
    app.on_msg(UiMsg::LocalCheckDone {
        session: sid,
        id: "run-2".into(),
        report: crate::app::local_check::LocalCheckReport {
            take_prints: false,
            started_at: Some(now),
            before: Err(xade_proof::PrintError::Unsupported),
            after: Err(xade_proof::PrintError::Unsupported),
            after_at: now,
            outcome: Err(crate::app::local_check::LocalCheckFailure::BadCwd(
                missing.clone(),
            )),
        },
    });
    let vm = &app.sessions[&sid];
    let error = vm.local_check_error.as_ref().expect("card error");
    assert!(error.message.starts_with("Working folder not found:"));
    assert_eq!(error.prompt, None, "a bad folder has no ask button");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_streaming_start_clears_the_old_local_check_error_except_from_needs_approval() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let error = || crate::app::local_check::LocalCheckError {
        name: "tests".into(),
        message: "Could not run tests: nope".into(),
        prompt: Some("Run this check".into()),
    };
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session.id = sid;
    vm.cwd = dir.clone();
    vm.status = SessionStatus::Idle;
    vm.local_check_error = Some(error());
    app.sessions.insert(sid, vm);
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::AutonomousTurn,
    });
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Status(SessionStatus::Streaming),
    });
    assert!(
        app.sessions[&sid].local_check_error.is_none(),
        "an autonomous turn's Streaming start clears the old card error"
    );

    let vm = app.sessions.get_mut(&sid).unwrap();
    vm.status = SessionStatus::NeedsApproval;
    vm.local_check_error = Some(error());
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Status(SessionStatus::Streaming),
    });
    assert!(
        app.sessions[&sid].local_check_error.is_some(),
        "NeedsApproval -> Streaming is not a new turn"
    );
    let _ = std::fs::remove_dir_all(dir);
}

fn send_check_tool_use(app: &mut App, sid: SessionId, id: &str, input: &str) {
    app.on_provider_event_at(
        sid,
        ProviderEvent::ToolUse {
            tool_use_id: id.into(),
            name: "Bash".into(),
            input_json: input.into(),
        },
        OffsetDateTime::now_utc(),
    );
}

fn send_check_tool_result(app: &mut App, sid: SessionId, id: &str, structured_json: Option<&str>) {
    app.on_provider_event_at(
        sid,
        ProviderEvent::ToolResult {
            tool_use_id: id.into(),
            output: "test result: ok. 1 passed; 0 failed".into(),
            is_error: false,
            structured_json: structured_json.map(str::to_string),
        },
        OffsetDateTime::now_utc(),
    );
}

fn wait_print_finished(app: &App, sid: SessionId, id: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let finished = app
            .sessions
            .get(&sid)
            .and_then(|vm| vm.prints.get(id))
            .is_some_and(|handle| handle.is_finished());
        if finished {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "tree print for {id} did not finish"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn pump_until_tree(app: &mut App, ws: WorkspaceId, root: &std::path::Path) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while app
        .workspace_last_edit_for(ws, root)
        .and_then(|edit| edit.tree)
        .is_none()
    {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(!left.is_zero(), "CheckPrint did not arrive");
        let msg = app
            .events_rx
            .recv_timeout(left)
            .expect("CheckPrint bridge message");
        app.on_msg(msg);
    }
}

fn check_payload(app: &App, sid: SessionId, id: &str) -> Option<String> {
    app.sessions.get(&sid)?.messages.iter().rev().find_map(|m| {
        (m.role == Role::ToolResult && m.tool_use_id.as_deref() == Some(id))
            .then(|| m.tool_payload_json.clone())
            .flatten()
    })
}

fn stored_check_print(app: &App, sid: SessionId, id: &str) -> Option<String> {
    xade_core::tree_print(check_payload(app, sid, id).as_deref())
}

#[test]
fn a_check_whose_source_changed_during_the_run_stores_no_print() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let repo = dir.join("repo");
    init_proof_repo(&repo);
    proof_write(&repo, "src/a.rs", "fn a() {}\n");
    proof_git(&repo, &["add", "."]);
    proof_git(&repo, &["commit", "-qm", "init"]);
    let ws = WorkspaceId::new();
    let sid = SessionId::new();
    proof_session(&mut app, ws, sid, &repo);

    send_check_tool_use(&mut app, sid, "check-1", r#"{"command":"cargo test"}"#);
    wait_print_finished(&app, sid, "check-1");
    proof_write(&repo, "src/a.rs", "fn a() { edited(); }\n");
    send_check_tool_result(&mut app, sid, "check-1", None);
    pump_until_tree(&mut app, ws, &repo);

    assert_eq!(stored_check_print(&app, sid, "check-1"), None);
    assert!(!app.sessions[&sid].has_tree_print);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_check_that_only_changed_its_lockfile_stores_the_print() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let repo = dir.join("repo");
    init_proof_repo(&repo);
    proof_write(&repo, "src/a.rs", "fn a() {}\n");
    proof_write(&repo, "Cargo.lock", "version = 1\n");
    proof_git(&repo, &["add", "."]);
    proof_git(&repo, &["commit", "-qm", "init"]);
    let ws = WorkspaceId::new();
    let sid = SessionId::new();
    proof_session(&mut app, ws, sid, &repo);

    send_check_tool_use(&mut app, sid, "check-1", r#"{"command":"cargo test"}"#);
    wait_print_finished(&app, sid, "check-1");
    proof_write(&repo, "Cargo.lock", "version = 2\n");
    send_check_tool_result(&mut app, sid, "check-1", None);
    pump_until_tree(&mut app, ws, &repo);

    let stored = stored_check_print(&app, sid, "check-1").expect("print is stored");
    let parsed = xade_proof::TreePrint::parse(&stored).unwrap();
    let now = rt.block_on(xade_proof::tree_print(&repo)).unwrap();
    assert_eq!(parsed, now);
    assert!(app.sessions[&sid].has_tree_print);
    assert_eq!(
        app.workspace_last_edit_for(ws, &repo)
            .and_then(|edit| edit.tree)
            .map(|(print, _)| print),
        Some(parsed)
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_check_result_spawns_a_branch_lookup_for_its_target() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let repo = dir.join("repo");
    init_proof_repo(&repo);
    proof_write(&repo, "src/a.rs", "fn a() {}\n");
    proof_git(&repo, &["add", "."]);
    proof_git(&repo, &["commit", "-qm", "init"]);
    proof_git(&repo, &["checkout", "-qb", "feature/x"]);
    let ws = WorkspaceId::new();
    let sid = SessionId::new();
    proof_session(&mut app, ws, sid, &repo);

    send_check_tool_use(&mut app, sid, "check-1", r#"{"command":"cargo test"}"#);
    send_check_tool_result(&mut app, sid, "check-1", None);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(!left.is_zero(), "CheckBranch did not arrive");
        let msg = app.events_rx.recv_timeout(left).expect("bridge message");
        match msg {
            UiMsg::CheckBranch {
                session,
                tool_use_id,
                branch,
            } if session == sid && tool_use_id == "check-1" => {
                assert_eq!(branch.as_deref(), Some("feature/x"));
                break;
            }
            other => app.on_msg(other),
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_foreign_check_does_not_spawn_a_tree_print() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let repo = dir.join("repo");
    init_proof_repo(&repo);
    proof_write(&repo, "src/a.rs", "fn a() {}\n");
    proof_git(&repo, &["add", "."]);
    proof_git(&repo, &["commit", "-qm", "init"]);
    let other = dir.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let (ws, sid) = (WorkspaceId::new(), SessionId::new());
    proof_session(&mut app, ws, sid, &repo);

    send_check_tool_use(
        &mut app,
        sid,
        "check-1",
        &serde_json::json!({"command": format!("cd \"{}\" && cargo test", other.display())})
            .to_string(),
    );
    assert!(
        !app.sessions[&sid].prints.contains_key("check-1"),
        "a foreign check skips the tree print"
    );
    send_check_tool_result(&mut app, sid, "check-1", None);
    while let Ok(msg) = app.events_rx.try_recv() {
        app.on_msg(msg);
    }
    assert_eq!(stored_check_print(&app, sid, "check-1"), None);
    assert!(!app.sessions[&sid].has_tree_print);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_xade_check_mcp_call_stores_its_working_tree_print() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let repo = dir.join("repo");
    init_proof_repo(&repo);
    proof_write(&repo, "clean.md", "# Clean\n");
    proof_git(&repo, &["add", "."]);
    proof_git(&repo, &["commit", "-qm", "init"]);
    let ws = WorkspaceId::new();
    let sid = SessionId::new();
    proof_session(&mut app, ws, sid, &repo);

    // Only the exact provider tool name starts a print for an MCP check call.
    app.on_provider_event_at(
        sid,
        ProviderEvent::ToolUse {
            tool_use_id: "wrong-server".into(),
            name: "mcp__other__xade_check".into(),
            input_json: r#"{"paths":["clean.md"]}"#.into(),
        },
        OffsetDateTime::now_utc(),
    );
    assert!(app.sessions[&sid].prints.is_empty());

    app.on_provider_event_at(
        sid,
        ProviderEvent::ToolUse {
            tool_use_id: "mcp-check".into(),
            name: "mcp__xade_tools__xade_check".into(),
            input_json: r#"{"paths":["clean.md"]}"#.into(),
        },
        OffsetDateTime::now_utc(),
    );
    wait_print_finished(&app, sid, "mcp-check");
    app.on_provider_event_at(
        sid,
        ProviderEvent::ToolResult {
            tool_use_id: "mcp-check".into(),
            output: "Report as: xade check clean.md\nxade-check: ok files=1\n".into(),
            is_error: false,
            structured_json: None,
        },
        OffsetDateTime::now_utc(),
    );
    pump_until_tree(&mut app, ws, &repo);

    let stored = stored_check_print(&app, sid, "mcp-check").expect("print is stored");
    let parsed = xade_proof::TreePrint::parse(&stored).unwrap();
    let now = rt.block_on(xade_proof::tree_print(&repo)).unwrap();
    assert_eq!(parsed, now);
    assert!(app.sessions[&sid].has_tree_print);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_background_check_or_background_result_stores_no_print() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let repo = dir.join("repo");
    init_proof_repo(&repo);
    proof_write(&repo, "a.txt", "one\n");
    proof_git(&repo, &["add", "."]);
    proof_git(&repo, &["commit", "-qm", "init"]);
    let ws = WorkspaceId::new();
    let sid = SessionId::new();
    proof_session(&mut app, ws, sid, &repo);

    send_check_tool_use(
        &mut app,
        sid,
        "bg-1",
        r#"{"command":"cargo test","run_in_background":true}"#,
    );
    assert!(app.sessions[&sid].prints.is_empty());
    send_check_tool_result(&mut app, sid, "bg-1", Some(r#"{"backgroundTaskId":"b1"}"#));
    assert_eq!(stored_check_print(&app, sid, "bg-1"), None);
    assert!(!app.sessions[&sid].has_tree_print);

    send_check_tool_use(&mut app, sid, "bg-2", r#"{"command":"cargo test"}"#);
    wait_print_finished(&app, sid, "bg-2");
    send_check_tool_result(&mut app, sid, "bg-2", Some(r#"{"backgroundTaskId":"b2"}"#));
    assert_eq!(stored_check_print(&app, sid, "bg-2"), None);
    assert!(!app.sessions[&sid].has_tree_print);
    assert!(app.sessions[&sid].prints.is_empty());
    std::thread::sleep(Duration::from_millis(50));
    while let Ok(msg) = app.events_rx.try_recv() {
        app.on_msg(msg);
    }
    assert!(app.workspace_last_edit_for(ws, &repo).is_none());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_check_outside_the_workspace_root_stores_no_print() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let repo = dir.join("repo");
    init_proof_repo(&repo);
    proof_write(&repo, "a.txt", "one\n");
    proof_git(&repo, &["add", "."]);
    proof_git(&repo, &["commit", "-qm", "init"]);
    let sub = repo.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let ws = WorkspaceId::new();
    app.home.workspaces.push(xade_core::Workspace {
        id: ws,
        root_path: repo.clone(),
        display_name: "repo".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    });
    let sid = SessionId::new();
    proof_session(&mut app, ws, sid, &sub);

    send_check_tool_use(&mut app, sid, "check-1", r#"{"command":"cargo test"}"#);
    assert!(app.sessions[&sid].prints.is_empty());
    send_check_tool_result(&mut app, sid, "check-1", None);
    assert_eq!(stored_check_print(&app, sid, "check-1"), None);
    assert!(!app.sessions[&sid].has_tree_print);
    std::thread::sleep(Duration::from_millis(50));
    while let Ok(msg) = app.events_rx.try_recv() {
        app.on_msg(msg);
    }
    assert!(app.workspace_last_edit_for(ws, &repo).is_none());
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn an_instant_check_stores_its_print() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let repo = dir.join("repo");
    init_proof_repo(&repo);
    proof_write(&repo, ".gitattributes", "slow.txt filter=slow\n");
    proof_write(&repo, "slow.txt", "one\n");
    proof_git(&repo, &["add", "."]);
    proof_git(&repo, &["commit", "-qm", "init"]);
    proof_git(&repo, &["config", "filter.slow.clean", "sleep 0.1; cat"]);
    proof_git(&repo, &["config", "filter.slow.required", "true"]);
    proof_write(&repo, "slow.txt", "two\n");
    let ws = WorkspaceId::new();
    let sid = SessionId::new();
    proof_session(&mut app, ws, sid, &repo);

    send_check_tool_use(&mut app, sid, "check-1", r#"{"command":"cargo test"}"#);
    send_check_tool_result(&mut app, sid, "check-1", None);
    assert!(
        app.sessions[&sid].prints.is_empty(),
        "the handle is awaited off the print map"
    );
    pump_until_tree(&mut app, ws, &repo);

    let stored = stored_check_print(&app, sid, "check-1").expect("instant check stores its print");
    let parsed = xade_proof::TreePrint::parse(&stored).unwrap();
    let now = rt.block_on(xade_proof::tree_print(&repo)).unwrap();
    assert_eq!(parsed, now);
    assert!(app.sessions[&sid].has_tree_print);
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn an_instant_check_with_an_edit_after_its_start_stores_no_print() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let repo = dir.join("repo");
    init_proof_repo(&repo);
    proof_write(&repo, ".gitattributes", "slow.txt filter=slow\n");
    proof_write(&repo, "slow.txt", "one\n");
    proof_git(&repo, &["add", "."]);
    proof_git(&repo, &["commit", "-qm", "init"]);
    proof_git(&repo, &["config", "filter.slow.clean", "sleep 0.1; cat"]);
    proof_git(&repo, &["config", "filter.slow.required", "true"]);
    proof_write(&repo, "slow.txt", "two\n");
    let ws = WorkspaceId::new();
    let sid = SessionId::new();
    proof_session(&mut app, ws, sid, &repo);

    let start = OffsetDateTime::now_utc();
    app.on_provider_event_at(
        sid,
        ProviderEvent::ToolUse {
            tool_use_id: "check-1".into(),
            name: "Bash".into(),
            input_json: r#"{"command":"cargo test"}"#.into(),
        },
        start,
    );
    app.on_provider_event_at(
        sid,
        ProviderEvent::ToolResult {
            tool_use_id: "check-1".into(),
            output: "test result: ok. 1 passed; 0 failed".into(),
            is_error: false,
            structured_json: None,
        },
        start + Duration::from_millis(1),
    );
    // Another edit recorded while the late "before" print is still running.
    app.note_workspace_edit(&repo, start + Duration::from_millis(2));
    pump_until_tree(&mut app, ws, &repo);

    assert_eq!(stored_check_print(&app, sid, "check-1"), None);
    assert!(!app.sessions[&sid].has_tree_print);
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn a_tree_print_timeout_is_not_retried_within_the_run() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let repo = dir.join("repo");
    init_proof_repo(&repo);
    proof_write(&repo, ".gitattributes", "slow.txt filter=slow\n");
    proof_write(&repo, "slow.txt", "one\n");
    proof_git(&repo, &["add", "."]);
    proof_git(&repo, &["commit", "-qm", "init"]);
    let fifo = dir.join("blocked");
    let mkfifo = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(mkfifo.success());
    let calls = dir.join("calls");
    let filter = format!(
        "echo called >> '{}'; read line < '{}'; cat",
        calls.display(),
        fifo.display()
    );
    proof_git(&repo, &["config", "filter.slow.clean", &filter]);
    proof_git(&repo, &["config", "filter.slow.required", "true"]);
    proof_write(&repo, "slow.txt", "two\n");

    app.refresh_tree_print(repo.clone(), false);
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while !app.tree_print_timed_out(&repo) {
        assert!(
            std::time::Instant::now() < deadline,
            "tree print did not time out"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        std::fs::read_to_string(&calls)
            .unwrap()
            .matches("called")
            .count(),
        1
    );
    {
        use std::io::Write;
        let mut writer = std::fs::OpenOptions::new().write(true).open(&fifo).unwrap();
        let _ = writer.write_all(b"\n");
    }
    let _ = std::fs::remove_file(&calls);
    while let Ok(msg) = app.events_rx.try_recv() {
        app.on_msg(msg);
    }
    app.refresh_tree_print(repo.clone(), false);
    std::thread::sleep(Duration::from_millis(200));
    while let Ok(msg) = app.events_rx.try_recv() {
        app.on_msg(msg);
    }
    assert!(
        !calls.exists(),
        "a root that timed out is not printed again until restart"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn loading_messages_sets_the_stored_print_flag() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (app, dir) = test_app(&rt);
    let ws = WorkspaceId::new();
    let template = crate::chat::composer::test_support::vm(String::new());
    let mut session = template.session.clone();
    session.id = SessionId::new();
    session.workspace_id = ws;
    let mut result =
        crate::app::new_message(&template, Role::ToolResult, "ok".into(), Some("t1".into()));
    result.session_id = session.id;
    let mut payload = None;
    let print = xade_proof::TreePrint {
        files: [1; 16],
        locks: [2; 16],
    };
    xade_core::set_tree_print(&mut payload, &print.to_text());
    result.tool_payload_json = payload;
    let vm = app.build_session_vm(session, vec![result], SessionStatus::Idle);
    assert!(vm.has_tree_print);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_matching_tree_print_refresh_recovers_a_pass_after_an_mtime_only_edit() {
    use xade_proof::CheckStatus;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let repo = dir.join("repo");
    init_proof_repo(&repo);
    proof_write(&repo, "a.txt", "one\n");
    proof_git(&repo, &["add", "."]);
    proof_git(&repo, &["commit", "-qm", "init"]);
    let print = rt.block_on(xade_proof::tree_print(&repo)).unwrap();
    let ws = WorkspaceId::new();
    let sid = SessionId::new();
    proof_session(&mut app, ws, sid, &repo);
    app.sessions.get_mut(&sid).unwrap().has_tree_print = true;
    app.focus(WindowKind::Session(sid));
    assert_eq!(app.shown_tree_print_root().as_deref(), Some(repo.as_path()));

    let base = OffsetDateTime::now_utc() - Duration::from_secs(100);
    let edit_at = base + Duration::from_secs(50);
    app.app_started_at = base + Duration::from_secs(60);
    let row = xade_proof::CheckRow {
        status: CheckStatus::Passed,
        name: "tests".into(),
        description: String::new(),
        detail: "cargo test".into(),
        detail_is_command: true,
        started_at: Some(base),
        ended_at: Some(base + Duration::from_secs(1)),
        no_tests: false,
        was_failing: false,
        output_call: None,
        tree: Some(print),
        dir: None,
        foreign: false,
        foreign_edited_after: false,
        wrong_checkout: None,
        branch: None,
    };

    // Checkout away and back: same content, new mtimes.
    proof_write(&repo, "a.txt", "away\n");
    proof_write(&repo, "a.txt", "one\n");
    let now = std::time::SystemTime::now();
    std::fs::File::options()
        .write(true)
        .open(repo.join("a.txt"))
        .unwrap()
        .set_modified(now)
        .unwrap();

    app.on_msg(crate::app::msg::UiMsg::WorkspaceEditTime {
        root: repo.clone(),
        at: LastEdit {
            files: Some(edit_at),
            locks: None,
            tree: None,
        },
    });
    let wait = |app: &mut App, done: &dyn Fn(&LastEdit) -> bool| {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(edit) = app.workspace_last_edit_for(ws, &repo) {
                if done(&edit) {
                    return edit;
                }
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!left.is_zero(), "the tree print refresh did not arrive");
            if let Ok(msg) = app
                .events_rx
                .recv_timeout(left.min(Duration::from_millis(100)))
            {
                app.on_msg(msg);
            }
        }
    };
    let refreshed = wait(&mut app, &|edit: &LastEdit| {
        edit.tree
            .is_some_and(|(got, at)| got == print && at >= edit_at)
    });
    assert_eq!(
        row.shown_status(Some(refreshed), app.app_started_at),
        CheckStatus::Passed,
        "a matching print taken after the mtime-only edit proves the pass"
    );

    // A real content change keeps the pass out of date even after the refresh.
    proof_write(&repo, "a.txt", "changed\n");
    let content_edit = OffsetDateTime::now_utc();
    app.on_msg(crate::app::msg::UiMsg::WorkspaceEditTime {
        root: repo.clone(),
        at: LastEdit {
            files: Some(content_edit),
            locks: None,
            tree: None,
        },
    });
    let changed = wait(&mut app, &|edit: &LastEdit| {
        edit.tree
            .is_some_and(|(got, at)| got != print && at >= content_edit)
    });
    assert_eq!(
        row.shown_status(Some(changed), app.app_started_at),
        CheckStatus::OutOfDate,
        "a different print stays out of date"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_tree_only_workspace_edit_time_starts_no_refresh() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let repo = dir.join("repo");
    init_proof_repo(&repo);
    proof_write(&repo, "a.txt", "one\n");
    proof_git(&repo, &["add", "."]);
    proof_git(&repo, &["commit", "-qm", "init"]);
    let ws = WorkspaceId::new();
    let sid = SessionId::new();
    proof_session(&mut app, ws, sid, &repo);
    app.sessions.get_mut(&sid).unwrap().has_tree_print = true;
    app.focus(WindowKind::Session(sid));
    let print = rt.block_on(xade_proof::tree_print(&repo)).unwrap();
    let at = OffsetDateTime::now_utc();

    app.on_msg(crate::app::msg::UiMsg::WorkspaceEditTime {
        root: repo.clone(),
        at: LastEdit {
            files: None,
            locks: None,
            tree: Some((print, at)),
        },
    });
    assert!(
        !app.tree_print_inflight.lock().unwrap().contains(&repo),
        "a tree-only update must not start a refresh"
    );
    assert_eq!(
        app.workspace_last_edit_for(ws, &repo)
            .and_then(|edit| edit.tree)
            .map(|(got, _)| got),
        Some(print)
    );
    std::thread::sleep(Duration::from_millis(200));
    while let Ok(msg) = app.events_rx.try_recv() {
        assert!(
            !matches!(
                &msg,
                crate::app::msg::UiMsg::WorkspaceEditTime { root, .. } if *root == repo
            ),
            "a tree-only update started a refresh"
        );
        app.on_msg(msg);
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn triggered_check_names_clear_on_turn_end_errors_and_team_close() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let mut session = crate::chat::composer::test_support::vm(String::new()).session;
    session.id = sid;
    let vm = app.build_session_vm(session, Vec::new(), SessionStatus::Starting);
    app.sessions.insert(sid, vm);
    let set = |app: &mut App, names: &[&str]| {
        app.sessions.get_mut(&sid).unwrap().running_checks =
            names.iter().map(|s| s.to_string()).collect();
    };
    let status = |status| AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Status(status),
    };

    // A cold session's Starting -> Idle is not the end of a turn: the names stay.
    set(&mut app, &["tests"]);
    app.on_app_event(status(SessionStatus::Idle));
    assert_eq!(app.sessions[&sid].running_checks, vec!["tests".to_string()]);

    // Idle -> Streaming keeps them; Streaming -> Idle clears them.
    app.on_app_event(status(SessionStatus::Streaming));
    assert_eq!(app.sessions[&sid].running_checks, vec!["tests".to_string()]);
    app.on_app_event(status(SessionStatus::Idle));
    assert!(app.sessions[&sid].running_checks.is_empty());

    // An Error status clears them.
    set(&mut app, &["tests"]);
    app.on_app_event(status(SessionStatus::Streaming));
    app.on_app_event(status(SessionStatus::Error("boom".into())));
    assert!(app.sessions[&sid].running_checks.is_empty());

    // A failed send error with the session id clears that session.
    set(&mut app, &["tests"]);
    app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Error("send failed".into()),
    });
    assert!(app.sessions[&sid].running_checks.is_empty());

    // A failed team send reports with no session id and clears every session.
    let other = SessionId::new();
    let mut other_session = crate::chat::composer::test_support::vm(String::new()).session;
    other_session.id = other;
    let other_vm = app.build_session_vm(other_session, Vec::new(), SessionStatus::Idle);
    app.sessions.insert(other, other_vm);
    set(&mut app, &["tests"]);
    app.sessions.get_mut(&other).unwrap().running_checks = vec!["build".into()];
    app.on_app_event(AppEvent {
        session_id: None,
        kind: AppEventKind::Error("send failed".into()),
    });
    assert!(app.sessions[&sid].running_checks.is_empty());
    assert!(app.sessions[&other].running_checks.is_empty());

    // A team member closing clears its names and keeps its window.
    app.sessions.get_mut(&sid).unwrap().session.multi_session_id = Some(MultiSessionId::new());
    set(&mut app, &["tests"]);
    app.on_app_event(status(SessionStatus::Closed));
    assert!(app.sessions.contains_key(&sid));
    assert!(app.sessions[&sid].running_checks.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

fn wait_for_first_tree_print(app: &mut App, root: &std::path::Path) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !app.tree_print_tried.contains(root) {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(
            !left.is_zero(),
            "first tree print did not finish for {}",
            root.display()
        );
        if let Ok(msg) = app
            .events_rx
            .recv_timeout(left.min(Duration::from_millis(100)))
        {
            app.on_msg(msg);
        }
    }
}

#[test]
fn the_first_tree_print_starts_without_waiting_for_the_git_tick() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let repo = dir.join("repo");
    init_proof_repo(&repo);
    proof_write(&repo, "a.txt", "one\n");
    proof_git(&repo, &["add", "."]);
    proof_git(&repo, &["commit", "-qm", "init"]);
    let ws = WorkspaceId::new();
    let sid = SessionId::new();
    proof_session(&mut app, ws, sid, &repo);
    app.sessions.get_mut(&sid).unwrap().has_tree_print = true;

    assert!(
        app.checks_loading_for(ws, &repo),
        "a restored printed pass loads from the first frame"
    );
    app.update(&egui::Context::default());
    assert!(
        app.tree_print_inflight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&repo),
        "the first print starts without waiting for the 5 s git tick"
    );
    wait_for_first_tree_print(&mut app, &repo);
    assert!(!app.checks_loading_for(ws, &repo));
    assert!(app
        .workspace_last_edit_for(ws, &repo)
        .is_some_and(|edit| edit.tree.is_some()));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_unsupported_first_tree_print_ends_loading_without_retrying() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let plain = dir.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let ws = WorkspaceId::new();
    let sid = SessionId::new();
    proof_session(&mut app, ws, sid, &plain);
    app.sessions.get_mut(&sid).unwrap().has_tree_print = true;

    assert!(app.checks_loading_for(ws, &plain));
    app.update(&egui::Context::default());
    wait_for_first_tree_print(&mut app, &plain);
    assert!(!app.checks_loading_for(ws, &plain));
    assert!(app.workspace_last_edit_for(ws, &plain).is_none());
    assert!(app.tree_print_tried.contains(&plain));
    assert!(!app.tree_print_timed_out(&plain));
    app.update(&egui::Context::default());
    assert!(
        app.tree_print_inflight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty(),
        "an unsupported root is not retried"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn two_roots_print_one_after_the_other() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let one = dir.join("one");
    let two = dir.join("two");
    for repo in [&one, &two] {
        init_proof_repo(repo);
        proof_write(repo, "a.txt", "one\n");
        proof_git(repo, &["add", "."]);
        proof_git(repo, &["commit", "-qm", "init"]);
    }
    let ws = WorkspaceId::new();
    for repo in [&one, &two] {
        let sid = SessionId::new();
        proof_session(&mut app, ws, sid, repo);
        app.sessions.get_mut(&sid).unwrap().has_tree_print = true;
    }
    app.update(&egui::Context::default());
    let first = {
        let inflight = app.tree_print_inflight.lock().unwrap();
        assert_eq!(inflight.len(), 1, "only one root prints at a time");
        inflight.iter().next().cloned().unwrap()
    };
    let second = if first == one {
        two.clone()
    } else {
        one.clone()
    };
    wait_for_first_tree_print(&mut app, &first);
    assert!(app.checks_loading_for(ws, &second));
    assert!(app.tree_print_inflight.lock().unwrap().is_empty());
    app.update(&egui::Context::default());
    assert!(
        app.tree_print_inflight.lock().unwrap().contains(&second),
        "the second root starts once the first finishes"
    );
    wait_for_first_tree_print(&mut app, &second);
    assert!(!app.checks_loading_for(ws, &one));
    assert!(!app.checks_loading_for(ws, &two));
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn a_first_tree_print_timeout_ends_loading_but_is_not_recorded() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let repo = dir.join("repo");
    init_proof_repo(&repo);
    proof_write(&repo, ".gitattributes", "slow.txt filter=slow\n");
    proof_write(&repo, "slow.txt", "one\n");
    proof_git(&repo, &["add", "."]);
    proof_git(&repo, &["commit", "-qm", "init"]);
    let fifo = dir.join("blocked");
    let mkfifo = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(mkfifo.success());
    let filter = format!("read line < '{}'; cat", fifo.display());
    proof_git(&repo, &["config", "filter.slow.clean", &filter]);
    proof_git(&repo, &["config", "filter.slow.required", "true"]);
    proof_write(&repo, "slow.txt", "two\n");
    let ws = WorkspaceId::new();
    let sid = SessionId::new();
    proof_session(&mut app, ws, sid, &repo);
    app.sessions.get_mut(&sid).unwrap().has_tree_print = true;

    app.refresh_tree_print(repo.clone(), true);
    wait_for_first_tree_print(&mut app, &repo);
    assert!(
        !app.tree_print_timed_out(&repo),
        "a first startup timeout does not disable prints"
    );
    assert!(!app.checks_loading_for(ws, &repo));
    {
        use std::io::Write;
        let mut writer = std::fs::OpenOptions::new().write(true).open(&fifo).unwrap();
        let _ = writer.write_all(b"\n");
    }

    app.refresh_tree_print(repo.clone(), false);
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while !app.tree_print_timed_out(&repo) {
        assert!(
            std::time::Instant::now() < deadline,
            "the second print did not time out"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(app.tree_print_timed_out(&repo));
    {
        use std::io::Write;
        if let Ok(mut writer) = std::fs::OpenOptions::new().write(true).open(&fifo) {
            let _ = writer.write_all(b"\n");
        }
    }
    let _ = std::fs::remove_file(&fifo);
    while let Ok(msg) = app.events_rx.try_recv() {
        app.on_msg(msg);
    }
    let _ = std::fs::remove_dir_all(dir);
}

fn test_turn_messages(vm: &crate::app::SessionVm, times: &[OffsetDateTime]) -> Vec<Message> {
    let mut out = Vec::new();
    for (i, &at) in times.iter().enumerate() {
        let mut user = crate::app::new_message(vm, Role::User, format!("turn {i}"), None);
        user.created_at = at - time::Duration::seconds(2);
        let mut assistant = crate::app::new_message(vm, Role::Assistant, "done".into(), None);
        assistant.created_at = at;
        out.extend([user, assistant]);
    }
    out
}

fn test_turn_model(provider: ProviderId, model: &str, at: OffsetDateTime) -> xade_core::TurnModel {
    xade_core::TurnModel {
        provider_id: provider,
        model_id: model.into(),
        created_at: at,
    }
}

#[test]
fn live_turn_complete_records_the_sent_model_for_each_turn() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session.id = sid;
    vm.cwd = dir.clone();
    vm.status = SessionStatus::Streaming;
    let base = OffsetDateTime::now_utc();
    let (t1, t2) = (
        base - time::Duration::seconds(20),
        base - time::Duration::seconds(10),
    );
    vm.messages = test_turn_messages(&vm, &[t1, t2]);
    vm.sent_model = "claude-opus-4".into();
    app.sessions.insert(sid, vm);
    app.on_provider_event_at(
        sid,
        ProviderEvent::TurnComplete {
            usage: xade_core::UsageTotals::default(),
            is_error: false,
            interrupted: false,
        },
        t1,
    );
    app.sessions.get_mut(&sid).unwrap().sent_model = "claude-sonnet-4".into();
    app.on_provider_event_at(
        sid,
        ProviderEvent::TurnComplete {
            usage: xade_core::UsageTotals::default(),
            is_error: false,
            interrupted: false,
        },
        t2,
    );
    let models = &app.sessions[&sid].turn_models;
    assert_eq!(
        models,
        &vec![
            test_turn_model(ProviderId::Claude, "claude-opus-4", t1),
            test_turn_model(ProviderId::Claude, "claude-sonnet-4", t2),
        ]
    );
    assert_eq!(
        crate::chat::conversation::turn_model_for(models, t1, Some(t2))
            .unwrap()
            .model_id,
        "claude-opus-4"
    );
    assert_eq!(
        crate::chat::conversation::turn_model_for(models, t2, None)
            .unwrap()
            .model_id,
        "claude-sonnet-4"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn reopened_session_loads_turn_models_for_each_completed_turn() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let ws = WorkspaceId::new();
    let workspace = Workspace {
        id: ws,
        root_path: dir.clone(),
        display_name: "models".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    };
    app.writer
        .send(WriteOp::UpsertWorkspace(workspace))
        .unwrap();
    let sid = SessionId::new();
    let mut session = crate::chat::composer::test_support::vm(String::new()).session;
    session.id = sid;
    session.workspace_id = ws;
    session.title = "models".into();
    session.origin = xade_core::SessionOrigin::Xade;
    session.model_id = "claude-sonnet-4".into();
    app.writer
        .send(WriteOp::InsertSession(session.clone()))
        .unwrap();
    for model in ["claude-opus-4", "claude-sonnet-4"] {
        app.writer
            .send(WriteOp::MarkSent {
                id: sid,
                model_id: model.into(),
                effort: xade_core::Effort::Default,
            })
            .unwrap();
        app.writer
            .send(WriteOp::ApplyTurnUsage {
                session_id: sid,
                turn: xade_core::UsageTotals {
                    context_tokens_used: 1,
                    context_window_max: 100,
                    input_tokens: 1,
                    output_tokens: 1,
                    cache_read_tokens: 0,
                    cost_usd: 0.0,
                },
            })
            .unwrap();
        app.writer.flush().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let models = rt.block_on(app.reader.turn_models(sid)).unwrap();
    assert_eq!(
        models
            .iter()
            .map(|m| m.model_id.as_str())
            .collect::<Vec<_>>(),
        ["claude-opus-4", "claude-sonnet-4"]
    );
    let mut vm = app.build_session_vm(session, Vec::new(), SessionStatus::Idle);
    vm.cwd = dir.clone();
    app.sessions.insert(sid, vm);
    app.load_turn_models(sid);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.sessions[&sid].turn_models.len() < 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "turn models timed out"
        );
        if let Ok(msg) = app
            .events_rx
            .recv_timeout(std::time::Duration::from_millis(100))
        {
            app.on_msg(msg);
        }
    }
    let loaded = &app.sessions[&sid].turn_models;
    assert_eq!(loaded, &models);
    assert_eq!(
        crate::chat::conversation::turn_model_for(
            loaded,
            models[0].created_at,
            Some(models[1].created_at)
        )
        .unwrap()
        .model_id,
        "claude-opus-4"
    );
    assert_eq!(
        crate::chat::conversation::turn_model_for(loaded, models[1].created_at, None)
            .unwrap()
            .model_id,
        "claude-sonnet-4"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn rewind_prunes_turn_models_for_removed_turns() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let base = OffsetDateTime::now_utc();
    let (t1, t2, t3) = (
        base - time::Duration::seconds(30),
        base - time::Duration::seconds(20),
        base - time::Duration::seconds(10),
    );
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session.id = sid;
    vm.cwd = dir.clone();
    vm.status = SessionStatus::Idle;
    vm.messages = test_turn_messages(&vm, &[t1, t2]);
    let m1 = test_turn_model(
        ProviderId::Claude,
        "claude-opus-4",
        t1 + time::Duration::seconds(1),
    );
    let m2 = test_turn_model(
        ProviderId::Claude,
        "claude-sonnet-4",
        t2 + time::Duration::seconds(1),
    );
    vm.turn_models = vec![m1.clone(), m2];
    app.sessions.insert(sid, vm);
    let kept = app.sessions[&sid].messages[..2].to_vec();
    app.on_session_rewound(sid, kept);
    assert_eq!(app.sessions[&sid].turn_models, vec![m1.clone()]);

    let vm = app.sessions.get_mut(&sid).unwrap();
    vm.sent_model = "claude-opus-5".into();
    let mut user = crate::app::new_message(vm, Role::User, "new turn".into(), None);
    user.created_at = t3 - time::Duration::seconds(2);
    let mut assistant = crate::app::new_message(vm, Role::Assistant, "done".into(), None);
    assistant.created_at = t3;
    vm.messages.extend([user, assistant]);
    app.on_provider_event_at(
        sid,
        ProviderEvent::TurnComplete {
            usage: xade_core::UsageTotals::default(),
            is_error: false,
            interrupted: false,
        },
        t3,
    );
    let models = &app.sessions[&sid].turn_models;
    assert_eq!(models.len(), 2);
    assert_eq!(models[0], m1);
    assert_eq!(models[1].model_id, "claude-opus-5");
    assert_eq!(
        crate::chat::conversation::turn_model_for(models, t1, Some(t3))
            .unwrap()
            .model_id,
        "claude-opus-4"
    );
    assert_eq!(
        crate::chat::conversation::turn_model_for(models, t3, None)
            .unwrap()
            .model_id,
        "claude-opus-5"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn rewind_past_enter_worktree_resets_live_check_state_and_cards() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let base = OffsetDateTime::now_utc() - time::Duration::seconds(60);
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session.id = sid;
    vm.cwd = dir.clone();
    vm.status = SessionStatus::Idle;
    let user0 = crate::app::session_vm::new_message_at(&vm, Role::User, "hi".into(), None, base);
    let assistant0 = crate::app::session_vm::new_message_at(
        &vm,
        Role::Assistant,
        "hello".into(),
        None,
        base + time::Duration::seconds(1),
    );
    let user1 = crate::app::session_vm::new_message_at(
        &vm,
        Role::User,
        "use a worktree".into(),
        None,
        base + time::Duration::seconds(2),
    );
    let mut enter_call = crate::app::session_vm::new_message_at(
        &vm,
        Role::ToolCall,
        String::new(),
        Some("w1".into()),
        base + time::Duration::seconds(3),
    );
    enter_call.tool_name = Some("EnterWorktree".into());
    enter_call.tool_payload_json = Some(r#"{"name":"wt"}"#.into());
    let mut enter_res = crate::app::session_vm::new_message_at(
        &vm,
        Role::ToolResult,
        "Created worktree".into(),
        Some("w1".into()),
        base + time::Duration::seconds(4),
    );
    enter_res.tool_payload_json = Some(r#"{"worktreePath":"/other/wt"}"#.into());
    let assistant1 = crate::app::session_vm::new_message_at(
        &vm,
        Role::Assistant,
        "entered".into(),
        None,
        base + time::Duration::seconds(5),
    );
    let user2 = crate::app::session_vm::new_message_at(
        &vm,
        Role::User,
        "run tests".into(),
        None,
        base + time::Duration::seconds(6),
    );
    let mut call = crate::app::session_vm::new_message_at(
        &vm,
        Role::ToolCall,
        String::new(),
        Some("c1".into()),
        base + time::Duration::seconds(7),
    );
    call.tool_name = Some("Bash".into());
    call.tool_payload_json = Some(r#"{"command":"cargo test"}"#.into());
    let result = crate::app::session_vm::new_message_at(
        &vm,
        Role::ToolResult,
        "test result: ok. 1 passed; 0 failed".into(),
        Some("c1".into()),
        base + time::Duration::seconds(8),
    );
    let reply = crate::app::session_vm::new_message_at(
        &vm,
        Role::Assistant,
        "done\n\n```checks\npass | tests | Tests | cargo test\n```".into(),
        None,
        base + time::Duration::seconds(9),
    );
    vm.messages = vec![
        user0.clone(),
        assistant0.clone(),
        user1,
        enter_call,
        enter_res,
        assistant1,
        user2,
        call,
        result,
        reply,
    ];
    vm.check_state = xade_proof::CheckState::replay(&vm.messages, ProviderId::Claude, &dir);
    let payload = r#"{"command":"cargo test"}"#;
    assert_eq!(
        xade_proof::tool_check_dir(
            ProviderId::Claude,
            "Bash",
            payload,
            "cargo test",
            &dir,
            &vm.check_state
        ),
        xade_proof::CheckDir::Known(PathBuf::from("/other/wt")),
        "before rewind Claude's carried folder is the worktree"
    );
    app.sessions.insert(sid, vm);

    let kept = vec![user0, assistant0];
    app.on_session_rewound(sid, kept);
    {
        let vm = app.sessions.get_mut(&sid).unwrap();
        assert_eq!(
            xade_proof::tool_check_dir(
                ProviderId::Claude,
                "Bash",
                payload,
                "cargo test",
                &dir,
                &vm.check_state
            ),
            xade_proof::CheckDir::Known(dir.clone()),
            "live events state resets to the session folder after rewind"
        );
    }

    let at = base + time::Duration::seconds(20);
    app.on_provider_event_at(
        sid,
        ProviderEvent::ToolUse {
            tool_use_id: "c2".into(),
            name: "Bash".into(),
            input_json: payload.into(),
        },
        at,
    );
    app.on_provider_event_at(
        sid,
        ProviderEvent::ToolResult {
            tool_use_id: "c2".into(),
            output: "test result: ok. 1 passed; 0 failed".into(),
            is_error: false,
            structured_json: None,
        },
        at + time::Duration::seconds(1),
    );
    app.on_provider_event_at(
        sid,
        ProviderEvent::AssistantText {
            text: "done\n\n```checks\npass | tests | Tests | cargo test\n```".into(),
        },
        at + time::Duration::seconds(2),
    );
    let vm = app.sessions.get_mut(&sid).unwrap();
    let turn = vm.messages[2..].to_vec();
    let mut state = xade_proof::CheckState::default();
    let data = vm
        .result_cards
        .get(
            &turn,
            &mut state,
            &vm.cwd,
            ProviderId::Claude,
            &std::collections::HashSet::new(),
            None,
        )
        .clone();
    let row = data
        .checks
        .iter()
        .find(|row| row.name == "tests")
        .expect("tests row");
    assert_eq!(row.dir, Some(xade_proof::CheckDir::Known(dir.clone())));
    assert!(!row.foreign);
    assert_eq!(
        xade_proof::tool_check_dir(
            ProviderId::Claude,
            "Bash",
            payload,
            "cargo test",
            &dir,
            &vm.check_state
        ),
        xade_proof::CheckDir::Known(dir.clone())
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn check_branch_and_tree_print_keep_both_keys_in_either_order() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let base = OffsetDateTime::now_utc() - time::Duration::seconds(60);
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session.id = sid;
    vm.cwd = dir.clone();
    vm.status = SessionStatus::Idle;
    for (i, id) in ["c1", "c2"].into_iter().enumerate() {
        let mut result = crate::app::session_vm::new_message_at(
            &vm,
            Role::ToolResult,
            "ok".into(),
            Some(id.into()),
            base + time::Duration::seconds(i as i64 * 10),
        );
        result.tool_name = Some("Bash".into());
        result.tool_payload_json = Some(r#"{"exit_code":0,"keep":1}"#.into());
        vm.messages.push(result);
    }
    app.sessions.insert(sid, vm);
    let print = xade_proof::TreePrint {
        files: [1; 16],
        locks: [2; 16],
    };
    let print_event = |id: &str| UiMsg::CheckPrint {
        session: sid,
        tool_use_id: id.into(),
        root: dir.clone(),
        taken_at: base + time::Duration::seconds(30),
        call_started_at: base,
        late: false,
        before: Ok(print),
        after: Ok(print),
    };
    let branch_event = |id: &str| UiMsg::CheckBranch {
        session: sid,
        tool_use_id: id.into(),
        branch: Some("feature/x".into()),
    };
    app.on_msg(branch_event("c1"));
    app.on_msg(print_event("c1"));
    app.on_msg(print_event("c2"));
    app.on_msg(branch_event("c2"));
    let vm = app.sessions.get(&sid).unwrap();
    for (i, id) in ["c1", "c2"].into_iter().enumerate() {
        let result = vm
            .messages
            .iter()
            .find(|m| m.role == Role::ToolResult && m.tool_use_id.as_deref() == Some(id))
            .unwrap();
        assert_eq!(
            xade_core::tree_print(result.tool_payload_json.as_deref()),
            Some(print.to_text()),
            "{i} {id}: tree print kept"
        );
        assert_eq!(
            xade_core::check_branch(result.tool_payload_json.as_deref()).as_deref(),
            Some("feature/x"),
            "{i} {id}: branch kept"
        );
        let value: serde_json::Value =
            serde_json::from_str(result.tool_payload_json.as_deref().unwrap()).unwrap();
        assert_eq!(value["keep"], 1);
    }
}

#[test]
fn a_branch_arriving_after_the_card_was_drawn_appears() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let sid = SessionId::new();
    let base = OffsetDateTime::now_utc() - time::Duration::seconds(60);
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session.id = sid;
    vm.cwd = dir.clone();
    vm.status = SessionStatus::Idle;
    let user = crate::app::session_vm::new_message_at(&vm, Role::User, "run".into(), None, base);
    let mut call = crate::app::session_vm::new_message_at(
        &vm,
        Role::ToolCall,
        String::new(),
        Some("c1".into()),
        base + time::Duration::seconds(1),
    );
    call.tool_name = Some("Bash".into());
    call.tool_payload_json = Some(r#"{"command":"cargo test"}"#.into());
    let mut result = crate::app::session_vm::new_message_at(
        &vm,
        Role::ToolResult,
        "test result: ok. 1 passed; 0 failed".into(),
        Some("c1".into()),
        base + time::Duration::seconds(2),
    );
    result.tool_name = Some("Bash".into());
    result.tool_payload_json = Some(r#"{"exit_code":0}"#.into());
    let reply = crate::app::session_vm::new_message_at(
        &vm,
        Role::Assistant,
        "done\n\n```checks\npass | tests | Tests | cargo test\n```".into(),
        None,
        base + time::Duration::seconds(3),
    );
    vm.messages = vec![user, call, result, reply];
    app.sessions.insert(sid, vm);

    let branch_of = |vm: &mut SessionVm| {
        let turn = vm.messages.clone();
        let mut state = xade_proof::CheckState::default();
        let data = vm
            .result_cards
            .get(
                &turn,
                &mut state,
                &vm.cwd,
                ProviderId::Claude,
                &HashSet::new(),
                None,
            )
            .clone();
        data.checks
            .iter()
            .find(|row| row.name == "tests")
            .unwrap()
            .branch
            .clone()
    };
    assert_eq!(
        branch_of(app.sessions.get_mut(&sid).unwrap()),
        None,
        "the drawn card has no branch yet"
    );
    app.on_msg(UiMsg::CheckBranch {
        session: sid,
        tool_use_id: "c1".into(),
        branch: Some("feature/x".into()),
    });
    assert_eq!(
        branch_of(app.sessions.get_mut(&sid).unwrap()).as_deref(),
        Some("feature/x"),
        "the late branch invalidates the card cache and appears"
    );
    assert_eq!(
        xade_core::check_branch(app.sessions[&sid].messages[2].tool_payload_json.as_deref())
            .as_deref(),
        Some("feature/x")
    );
}
