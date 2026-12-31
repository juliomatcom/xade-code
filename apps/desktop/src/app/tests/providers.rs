use super::*;

#[test]
fn refresh_forces_the_next_running_poll_and_a_new_list_read() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    app.running_checked = Some(Instant::now());
    let before = app.home.generation;
    app.refresh_sessions();
    assert!(app.running_checked.is_none());
    assert!(app.home.generation > before);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_not_installed_provider_is_hidden_while_another_is_shown() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let (claude, agy) = (ProviderId::Claude, ProviderId::Antigravity);
    assert_eq!(app.visible_providers(), vec![claude, agy]);
    assert_eq!(app.selectable_providers(), vec![claude, agy]);

    // Antigravity missing: Claude-only users see today's UI.
    fail(&mut app, agy, ProviderError::NotInstalled);
    assert_eq!(app.visible_providers(), vec![claude]);
    assert_eq!(app.selectable_providers(), vec![claude]);
    assert!(app.available(claude) && !app.available(agy));

    // Installed but signed out: shown, with its error, but not selectable.
    fail(&mut app, agy, ProviderError::NotLoggedIn);
    assert_eq!(app.visible_providers(), vec![claude, agy]);
    assert_eq!(app.selectable_providers(), vec![claude]);
    let text = app.unavailable_text(agy).unwrap();
    assert!(text.starts_with("Antigravity is not available: "), "{text}");

    // Claude missing, Antigravity fine: only Antigravity shows.
    app.home.preflight.remove(&agy);
    fail(&mut app, claude, ProviderError::NotInstalled);
    assert_eq!(app.visible_providers(), vec![agy]);
    assert_eq!(app.new_provider(), Some(agy));

    // Neither installed: no provider is shown (never falls back to Claude).
    fail(&mut app, agy, ProviderError::NotInstalled);
    assert!(app.visible_providers().is_empty());
    assert!(!app.any_available() && app.new_provider().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn opening_a_folder_survives_a_workspace_list_read_before_it_was_added() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    let added = Workspace {
        id: WorkspaceId::new(),
        root_path: dir.clone(),
        display_name: "w".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    };
    app.on_msg(UiMsg::Workspaces(1, Vec::new()));
    app.on_msg(UiMsg::OpenWorkspace(2, added.id, vec![added.clone()]));
    // A stale workspace read arriving *after* OpenWorkspace must not wipe home.scope.
    app.on_msg(UiMsg::Workspaces(1, Vec::new()));
    assert_eq!(app.home.scope, Some(added.id));
    assert_eq!(app.home.workspaces.len(), 1);
    // A newer read taken after the write keeps scope intact.
    app.on_msg(UiMsg::Workspaces(3, vec![added]));
    assert_eq!(app.home.scope, Some(app.home.workspaces[0].id));
    let cmd = rt
        .block_on(async { tokio::time::timeout(Duration::from_secs(5), cmds.recv()).await })
        .unwrap();
    assert!(matches!(cmd, Some(ManagerCmd::Create { .. })));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_new_session_provider_is_the_pick_then_the_last_then_the_first_available() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let (claude, agy) = (ProviderId::Claude, ProviderId::Antigravity);
    assert_eq!(app.new_provider(), Some(claude));
    app.on_msg(UiMsg::LastProvider(Some(agy)));
    assert_eq!(app.new_provider(), Some(agy));
    app.home.provider_pick = Some(claude);
    assert_eq!(app.new_provider(), Some(claude));
    // An unavailable choice is skipped.
    fail(&mut app, claude, ProviderError::NotLoggedIn);
    assert_eq!(app.new_provider(), Some(agy));
    app.home.provider_pick = Some(agy);
    fail(&mut app, agy, ProviderError::NotLoggedIn);
    assert_eq!(app.new_provider(), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn new_session_uses_the_picked_provider_and_only_its_own_last_choice() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let (claude, agy) = (ProviderId::Claude, ProviderId::Antigravity);
    let ws = WorkspaceId::new();
    app.home.workspaces = vec![Workspace {
        id: ws,
        root_path: dir.clone(),
        display_name: "w".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    }];
    app.home.scope = Some(ws);
    app.writer
        .send(WriteOp::UpsertWorkspace(app.home.workspaces[0].clone()))
        .unwrap();
    // Only Claude has a stored session, with a Claude-only model and effort.
    stored(&app, ws, claude, "opus", xade_core::Effort::High);

    app.home.provider_pick = Some(agy);
    let (p, model, effort, _) = created(&rt, &mut app);
    assert_eq!(p, agy);
    assert_eq!(
        model, "gemini-4-neon",
        "the provider default, not a Claude id"
    );
    assert_eq!(effort, xade_core::Effort::Default);

    app.home.provider_pick = Some(claude);
    let (p, model, effort, _) = created(&rt, &mut app);
    assert_eq!(
        (p, model.as_str(), effort),
        (claude, "opus", xade_core::Effort::High)
    );

    // An effort the model does not offer falls back to Default.
    stored(&app, ws, agy, "gemini-4-neon", xade_core::Effort::Max);
    app.home.provider_pick = Some(agy);
    let (p, model, effort, _) = created(&rt, &mut app);
    assert_eq!((p, model.as_str()), (agy, "gemini-4-neon"));
    assert_eq!(effort, xade_core::Effort::Default);

    // With the pick unavailable, nothing is created for it.
    fail(&mut app, agy, ProviderError::NotLoggedIn);
    fail(&mut app, claude, ProviderError::NotLoggedIn);
    let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    app.new_session();
    assert!(cmds.try_recv().is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn opening_is_blocked_only_for_the_provider_that_is_unavailable() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    let mut claude_row = new_session_row();
    claude_row.provider_id = ProviderId::Claude;
    let mut agy_row = new_session_row();
    agy_row.provider_id = ProviderId::Antigravity;
    let (claude_id, agy_id) = (claude_row.id, agy_row.id);
    app.insert_vm(claude_row, Vec::new());
    app.insert_vm(agy_row, Vec::new());
    // An errored session is not live, so `open_session` sends `Open` for it.
    for vm in app.sessions.values_mut() {
        vm.status = SessionStatus::Error("x".into());
    }
    fail(
        &mut app,
        ProviderId::Antigravity,
        ProviderError::NotLoggedIn,
    );

    app.open_session(agy_id);
    assert!(cmds.try_recv().is_err(), "Antigravity is blocked");
    let text = app.warning_text().unwrap();
    assert!(text.starts_with("Antigravity is not available"), "{text}");
    app.open_session_background(agy_id);
    assert!(cmds.try_recv().is_err());

    app.open_session(claude_id);
    assert!(
        matches!(cmds.try_recv(), Ok(ManagerCmd::Open { session_id }) if session_id == claude_id)
    );
    assert!(app.layout.contains_kind(WindowKind::Session(claude_id)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn retry_reruns_one_provider_and_a_recovery_starts_the_import() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    let agy = ProviderId::Antigravity;
    fail(&mut app, agy, ProviderError::NotLoggedIn);
    app.retry_preflight(agy);
    let msg = app.events_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let UiMsg::Preflight(id, result) = msg else {
        panic!("not a Preflight");
    };
    assert_eq!(id, agy, "only the retried provider reports");
    assert!(app.events_rx.try_recv().is_err());
    app.on_msg(UiMsg::Preflight(id, result));
    assert!(app.available(agy));
    assert!(matches!(cmds.try_recv(), Ok(ManagerCmd::ImportProvider(p)) if p == agy));
    // A provider that was already fine does not re-import.
    app.on_msg(UiMsg::Preflight(agy, Ok(())));
    assert!(cmds.try_recv().is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn refresh_sessions_rechecks_failed_providers_before_importing() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    let (claude, agy) = (ProviderId::Claude, ProviderId::Antigravity);
    fail(&mut app, agy, ProviderError::NotLoggedIn);
    app.refresh_sessions();
    assert!(app.home.pending.contains(&agy), "the failed one re-checks");
    assert!(!app.home.pending.contains(&claude), "a passing one is left");
    assert!(matches!(cmds.try_recv(), Ok(ManagerCmd::Import)));
    let deadline = Instant::now() + Duration::from_secs(30);
    let (id, result) = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(left > Duration::ZERO, "no Preflight for {agy:?} arrived");
        match app.events_rx.recv_timeout(left).unwrap() {
            UiMsg::Preflight(id, result) if id == agy => break (id, result),
            _ => {}
        }
    };
    app.on_msg(UiMsg::Preflight(id, result));
    assert!(app.available(agy), "the new login shows without a restart");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_provider_still_checking_is_neither_offered_nor_an_error_until_it_reports() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    let (claude, agy) = (ProviderId::Claude, ProviderId::Antigravity);
    app.home.pending.insert(agy);
    assert!(app.available(claude) && !app.available(agy));
    assert_eq!(app.selectable_providers(), vec![claude]);
    assert_eq!(app.visible_providers(), vec![claude]);
    assert_eq!(app.preflight_error(agy), None);
    assert_eq!(app.unavailable_text(agy), None);

    // Its report ends the wait and offers it.
    app.on_msg(UiMsg::Preflight(agy, Ok(())));
    assert!(app.home.pending.is_empty());
    assert_eq!(app.selectable_providers(), vec![claude, agy]);
    assert_eq!(app.visible_providers(), vec![claude, agy]);
    assert!(matches!(cmds.try_recv(), Ok(ManagerCmd::ImportProvider(p)) if p == agy));

    // A failure shows as today's error.
    app.home.pending.insert(agy);
    app.on_msg(UiMsg::Preflight(agy, Err(ProviderError::NotLoggedIn)));
    assert_eq!(app.selectable_providers(), vec![claude]);
    assert!(app.unavailable_text(agy).is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn opening_a_folder_waits_for_pending_providers_before_creating_a_session() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    app.providers.push(Arc::new(StubProvider::opencode()));
    let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    let (claude, agy, opencode) = (
        ProviderId::Claude,
        ProviderId::Antigravity,
        ProviderId::OpenCode,
    );
    fail(&mut app, claude, ProviderError::NotInstalled);
    fail(&mut app, agy, ProviderError::NotInstalled);
    app.home.pending.insert(opencode);
    assert!(app.visible_providers().is_empty());

    let ws = Workspace {
        id: WorkspaceId::new(),
        root_path: dir.clone(),
        display_name: "w".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    };
    app.on_msg(UiMsg::OpenWorkspace(1, ws.id, vec![ws.clone()]));
    assert_eq!(app.deferred_new_session, Some(ws.id));
    assert!(cmds.try_recv().is_err());

    // Switching scope while preflights run must not redirect the deferred session.
    app.home.scope = None;
    app.on_msg(UiMsg::Preflight(opencode, Ok(())));
    assert_eq!(app.deferred_new_session, None);
    let mut saw_create = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        match cmds.try_recv() {
            Ok(ManagerCmd::Create {
                workspace_id,
                provider,
                ..
            }) => {
                assert_eq!(workspace_id, ws.id);
                assert_eq!(provider, opencode);
                saw_create = true;
                break;
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    assert!(saw_create, "expected deferred OpenCode session creation");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn deferred_open_workspace_waits_for_last_provider_before_falling_back() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    app.last_provider_loaded = false;
    let (claude, agy) = (ProviderId::Claude, ProviderId::Antigravity);
    app.home.pending.insert(agy);
    // Claude is already available, but last_provider hasn't loaded yet.
    let ws = Workspace {
        id: WorkspaceId::new(),
        root_path: dir.clone(),
        display_name: "w".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    };
    app.on_msg(UiMsg::OpenWorkspace(1, ws.id, vec![ws.clone()]));
    assert_eq!(app.deferred_new_session, Some(ws.id));
    assert!(cmds.try_recv().is_err());

    // LastProvider reports Antigravity, which is still pending -> still wait.
    app.on_msg(UiMsg::LastProvider(Some(agy)));
    assert_eq!(app.deferred_new_session, Some(ws.id));
    assert!(cmds.try_recv().is_err());

    // Antigravity finishes preflight -> creates session on Antigravity (not Claude).
    app.on_msg(UiMsg::Preflight(agy, Ok(())));
    assert_eq!(app.deferred_new_session, None);
    let mut saw_create = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        match cmds.try_recv() {
            Ok(ManagerCmd::Create { provider, .. }) => {
                assert_eq!(provider, agy);
                assert_ne!(provider, claude);
                saw_create = true;
                break;
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    assert!(saw_create, "expected deferred Create on Antigravity");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_guide_opens_once_when_no_provider_passes_and_goes_when_a_chat_opens() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let (claude, agy) = (ProviderId::Claude, ProviderId::Antigravity);
    let missing = || Err(ProviderError::NotInstalled);
    fail(&mut app, claude, ProviderError::NotInstalled);
    app.home.pending.insert(agy);
    app.offer_guide();
    assert!(app.guide.is_none(), "waits for every check");
    app.on_msg(UiMsg::Preflight(agy, missing()));
    assert_eq!(
        app.layout.all_kinds().collect::<Vec<_>>(),
        vec![WindowKind::Guide]
    );
    assert!(app.view == View::Workspace);

    app.close_guide();
    assert!(app.view == View::Home && app.layout.is_empty());
    app.recheck_providers();
    assert_eq!(app.home.pending.len(), 2, "both show as checking");
    app.on_msg(UiMsg::Preflight(claude, missing()));
    app.on_msg(UiMsg::Preflight(agy, missing()));
    assert!(app.guide.is_none(), "a closed guide stays closed");

    app.open_guide();
    let id = SessionId::new();
    app.focus(WindowKind::Session(id));
    assert!(app.guide.is_none());
    assert_eq!(
        app.layout.all_kinds().collect::<Vec<_>>(),
        vec![WindowKind::Session(id)]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_guide_opens_after_the_first_import_when_no_session_exists() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let (tx, _cmds) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    assert!(app.any_available());
    app.offer_guide();
    assert!(app.guide.is_none(), "waits for the first import");
    assert!(import_done_reports_no_sessions(&mut app));
    assert!(app.guide.is_none(), "the count alone opens nothing");
    app.on_msg(UiMsg::NoSessions);
    assert_eq!(
        app.layout.all_kinds().collect::<Vec<_>>(),
        vec![WindowKind::Guide]
    );
    // Once per run: a later import does not look again.
    app.close_guide();
    assert!(!import_done_reports_no_sessions(&mut app));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn three_providers_filter_and_select_codex_independently() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    app.providers.push(Arc::new(StubProvider::codex()));
    let (claude, agy, codex) = (
        ProviderId::Claude,
        ProviderId::Antigravity,
        ProviderId::Codex,
    );
    assert_eq!(app.visible_providers(), vec![claude, agy, codex]);
    assert_eq!(app.selectable_providers(), vec![claude, agy, codex]);

    // Missing Antigravity still leaves Claude + Codex selectable.
    fail(&mut app, agy, ProviderError::NotInstalled);
    assert_eq!(app.visible_providers(), vec![claude, codex]);
    assert_eq!(app.selectable_providers(), vec![claude, codex]);

    // Picking Codex creates a Codex session with its own default model.
    let ws = WorkspaceId::new();
    app.home.workspaces = vec![Workspace {
        id: ws,
        root_path: dir.clone(),
        display_name: "w".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    }];
    app.home.scope = Some(ws);
    app.writer
        .send(WriteOp::UpsertWorkspace(app.home.workspaces[0].clone()))
        .unwrap();
    app.home.provider_pick = Some(codex);
    let (p, model, _, _) = created(&rt, &mut app);
    assert_eq!(p, codex);
    assert_eq!(model, "gpt-6-luna");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn four_providers_hide_and_select_opencode_independently() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    app.providers.push(Arc::new(StubProvider::codex()));
    app.providers.push(Arc::new(StubProvider::opencode()));
    let (claude, agy, codex, opencode) = (
        ProviderId::Claude,
        ProviderId::Antigravity,
        ProviderId::Codex,
        ProviderId::OpenCode,
    );
    let all = vec![claude, agy, codex, opencode];
    assert_eq!(app.visible_providers(), all);
    assert_eq!(app.selectable_providers(), all);

    fail(&mut app, opencode, ProviderError::NotInstalled);
    assert_eq!(app.visible_providers(), vec![claude, agy, codex]);
    assert_eq!(app.selectable_providers(), vec![claude, agy, codex]);
    app.home.preflight.insert(opencode, Ok(()));

    let ws = WorkspaceId::new();
    app.home.workspaces = vec![Workspace {
        id: ws,
        root_path: dir.clone(),
        display_name: "w".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    }];
    app.home.scope = Some(ws);
    app.writer
        .send(WriteOp::UpsertWorkspace(app.home.workspaces[0].clone()))
        .unwrap();
    app.home.provider_pick = Some(opencode);
    let (p, model, _, _) = created(&rt, &mut app);
    assert_eq!(p, opencode);
    assert_eq!(model, "opencode-go/glm-5.3-flash");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn six_providers_hide_and_select_independently() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    app.providers.push(Arc::new(StubProvider::codex()));
    app.providers.push(Arc::new(StubProvider::opencode()));
    app.providers.push(Arc::new(StubProvider::grok()));
    app.providers.push(Arc::new(StubProvider::copilot()));
    let (claude, agy, codex, opencode, grok, copilot) = (
        ProviderId::Claude,
        ProviderId::Antigravity,
        ProviderId::Codex,
        ProviderId::OpenCode,
        ProviderId::Grok,
        ProviderId::Copilot,
    );
    let all = vec![claude, agy, codex, opencode, grok, copilot];
    assert_eq!(app.visible_providers(), all);
    assert_eq!(app.selectable_providers(), all);

    fail(&mut app, grok, ProviderError::NotInstalled);
    let without_grok = vec![claude, agy, codex, opencode, copilot];
    assert_eq!(app.visible_providers(), without_grok);
    assert_eq!(app.selectable_providers(), without_grok);
    app.home.preflight.insert(grok, Ok(()));

    let ws = WorkspaceId::new();
    app.home.workspaces = vec![Workspace {
        id: ws,
        root_path: dir.clone(),
        display_name: "w".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    }];
    app.home.scope = Some(ws);
    app.writer
        .send(WriteOp::UpsertWorkspace(app.home.workspaces[0].clone()))
        .unwrap();
    app.home.provider_pick = Some(grok);
    let (p, model, _, _) = created(&rt, &mut app);
    assert_eq!(p, grok);
    assert_eq!(model, "grok-4.7");
    app.home.provider_pick = Some(copilot);
    let (p, model, _, _) = created(&rt, &mut app);
    assert_eq!((p, model.as_str()), (copilot, "auto"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_models_are_asked_for_less_and_less_often_but_never_given_up() {
    let (id, second) = (ProviderId::Codex, Duration::from_secs(1));
    let (mut lists, mut now) = (crate::app::providers::ModelLists::default(), Instant::now());
    for wait in [0, 5, 15, 45, 135, 300, 300] {
        let wait = wait * second;
        if let Some(early) = wait.checked_sub(second) {
            assert!(!lists.start(id, now + early), "{wait:?}");
        }
        now += wait;
        assert!(lists.start(id, now), "{wait:?}");
        assert!(!lists.start(id, now), "one ask at a time");
        lists.ended(id, now);
    }
    // What a new preflight leaves for later is asked for at once.
    lists.preflighted(id);
    assert!(lists.start(id, now));
}

#[test]
fn models_left_for_later_come_in_the_background() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (ctx, codex) = (app.bridge.ctx.clone(), ProviderId::Codex);
    let stub = StubProvider::codex().with_late_models(&[&[], &["glm-5.3"]]);
    app.providers = vec![Arc::new(stub)];
    // Draws frames until the ask they start has ended.
    let ask = |app: &mut App| {
        let (before, start) = (app.model_lists.revision, Instant::now());
        while app.model_lists.revision == before {
            assert!(start.elapsed() < Duration::from_secs(10), "no ask ended");
            quit_frame(app, &ctx, false, false);
            std::thread::sleep(Duration::from_millis(5));
        }
        app.provider_models(codex)
            .into_iter()
            .map(|m| m.id)
            .collect::<Vec<_>>()
    };

    // The gateway did not answer: a saved model of its own may still come.
    assert_eq!(ask(&mut app), ["gpt-6-luna"]);
    assert!(app.offers_model(codex, "glm-5.3"));

    app.on_msg(UiMsg::Preflight(codex, Ok(())));
    assert_eq!(ask(&mut app), ["gpt-6-luna", "glm-5.3"]);
    assert!(!app.offers_model(codex, "gone"), "every model came");
    let _ = std::fs::remove_dir_all(dir);
}
