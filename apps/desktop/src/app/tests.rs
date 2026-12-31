//! The app's unit tests; helpers here, tests by area in `tests/`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

mod ai_settings;
mod auto_check;
mod files;
mod notices;
mod providers;
mod repos;
mod sessions;
mod settings;
mod voice;
mod windows;

fn key(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    }
}

#[derive(Debug)]
struct Dropped(PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        Ok(Vec::new())
    }
}

fn new_session_row() -> Session {
    let now = OffsetDateTime::now_utc();
    Session {
        origin: xade_core::SessionOrigin::default(),
        id: SessionId::new(),
        workspace_id: WorkspaceId::new(),
        provider_id: xade_core::ProviderId::Claude,
        provider_session_id: None,
        title: "t".into(),
        preview_snippet: String::new(),
        model_id: "opus".into(),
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

fn test_app(rt: &tokio::runtime::Runtime) -> (App, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    (app, dir)
}

/// One frame of the update, and of the overlay when the window is `drawn`, as a close
/// request arrives or not; returns the window commands it sent.
fn quit_frame(
    app: &mut App,
    ctx: &egui::Context,
    drawn: bool,
    close_requested: bool,
) -> Vec<egui::ViewportCommand> {
    let mut input = egui::RawInput::default();
    if close_requested {
        let root = input.viewports.entry(egui::ViewportId::ROOT).or_default();
        root.events.push(egui::ViewportEvent::Close);
    }
    let mut out = ctx.run_ui(input, |ui| {
        app.update(ui.ctx());
        if drawn {
            app.loading_overlay(ui.ctx());
        }
    });
    out.textures_delta.clear();
    out.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .clone()
}

/// Folds in bridge messages until one sends a `Fork` (other tasks report on the same channel).
fn pump_until_fork(app: &mut App, cmds: &mut tokio::sync::mpsc::UnboundedReceiver<ManagerCmd>) {
    for _ in 0..20 {
        if !cmds.is_empty() {
            return;
        }
        pump(app);
    }
}

/// Waits for the next bridge message and folds it in.
fn pump(app: &mut App) {
    let msg = app
        .events_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("bridge message");
    app.on_msg(msg);
}

fn two_provider_app(rt: &tokio::runtime::Runtime) -> (App, std::path::PathBuf) {
    let (mut app, dir) = test_app(rt);
    app.providers = vec![
        Arc::new(StubProvider::claude()),
        Arc::new(StubProvider::antigravity()),
    ];
    (app, dir)
}

fn fail(app: &mut App, id: ProviderId, e: ProviderError) {
    app.home.preflight.insert(id, Err(e));
}

/// Runs `new_session` and returns the `Create` it sent.
fn created(
    rt: &tokio::runtime::Runtime,
    app: &mut App,
) -> (ProviderId, String, xade_core::Effort, bool) {
    let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    app.new_session();
    let cmd = rt
        .block_on(async { tokio::time::timeout(Duration::from_secs(5), cmds.recv()).await })
        .unwrap()
        .unwrap();
    let ManagerCmd::Create {
        provider,
        model_id,
        effort,
        auto_mode,
        ..
    } = cmd
    else {
        panic!("not a Create");
    };
    (provider, model_id, effort, auto_mode)
}

#[test]
fn a_live_point_pick_drafts_once_with_the_element_and_drops_late_or_closed_replies() {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let ctx = egui::Context::default();
    let sid = SessionId::new();
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session.id = sid;
    let session = vm.session.clone();
    app.insert_vm(session, Vec::new());
    let key = crate::chat::canvas::SnapshotKey {
        source_hash: 7,
        theme_hash: 1,
        scale_q: 100,
    };
    let owner = ShaderOwner::Session(sid);
    let card = crate::chat::canvas::live::LiveCardKey::new(owner, key.source_hash);
    let crop = Arc::new(egui::ColorImage::filled([4, 4], egui::Color32::RED));
    app.media
        .canvases
        .live
        .simulate_live_for_test(&ctx, owner, key, Arc::clone(&crop));
    let rect = crate::chat::point::NormalizedRect {
        x: 0.42,
        y: 0.18,
        w: 0.0,
        h: 0.0,
    };
    let (tx, rx) = mpsc::channel();
    app.pending_points
        .push(crate::chat::point::PendingPoint::new(
            owner,
            Arc::clone(&crop),
            rect,
            true,
            key.source_hash,
            rx,
            Instant::now() + Duration::from_millis(150),
        ));
    tx.send(crate::chat::point::ElementResult {
        reply: crate::chat::point::ElementReply::Found(crate::chat::point::PageElement {
            role: "button".into(),
            name: "Save changes".into(),
        }),
        at: Instant::now(),
    })
    .unwrap();
    app.poll_pending_points(&ctx);
    {
        let vm = &app.sessions[&sid];
        assert_eq!(
            vm.input,
            "Pinned point (x=42%, y=18%) on button \"Save changes\" (text from the page): "
        );
        assert_eq!(vm.attaching, 1, "the crop is attached with the text");
        assert!(vm.focus_input);
    }
    let before = app.sessions[&sid].input.clone();
    assert!(
        tx.send(crate::chat::point::ElementResult {
            reply: crate::chat::point::ElementReply::None,
            at: Instant::now(),
        })
        .is_err(),
        "a late reply has no receiver"
    );
    app.poll_pending_points(&ctx);
    assert_eq!(app.sessions[&sid].input, before);

    // A card closed before the reply still drafts today's text with the crop.
    app.sessions.get_mut(&sid).unwrap().input.clear();
    let (tx, rx) = mpsc::channel();
    app.pending_points
        .push(crate::chat::point::PendingPoint::new(
            owner,
            Arc::clone(&crop),
            rect,
            true,
            key.source_hash,
            rx,
            Instant::now() + Duration::from_millis(150),
        ));
    app.media.canvases.live.apply_closed(card, 1, None);
    tx.send(crate::chat::point::ElementResult {
        reply: crate::chat::point::ElementReply::Found(crate::chat::point::PageElement {
            role: "button".into(),
            name: "Closed".into(),
        }),
        at: Instant::now(),
    })
    .unwrap();
    app.poll_pending_points(&ctx);
    assert_eq!(app.sessions[&sid].input, "Pinned point (x=42%, y=18%): ");
    assert_eq!(app.sessions[&sid].attaching, 2);

    // A chat closed before the reply drops it too.
    app.media
        .canvases
        .live
        .simulate_live_for_test(&ctx, owner, key, Arc::clone(&crop));
    let (tx, rx) = mpsc::channel();
    app.pending_points
        .push(crate::chat::point::PendingPoint::new(
            owner,
            crop,
            rect,
            true,
            key.source_hash,
            rx,
            Instant::now() + Duration::from_millis(150),
        ));
    app.sessions.remove(&sid);
    tx.send(crate::chat::point::ElementResult {
        reply: crate::chat::point::ElementReply::Found(crate::chat::point::PageElement {
            role: "button".into(),
            name: "Closed chat".into(),
        }),
        at: Instant::now(),
    })
    .unwrap();
    app.poll_pending_points(&ctx);
    assert!(app.pending_points.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_changed_live_frame_skips_the_element_and_unchanged_uses_it() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let ctx = egui::Context::default();
    let sid = SessionId::new();
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session.id = sid;
    let session = vm.session.clone();
    app.insert_vm(session, Vec::new());
    let key = crate::chat::canvas::SnapshotKey {
        source_hash: 11,
        theme_hash: 1,
        scale_q: 100,
    };
    let owner = ShaderOwner::Session(sid);
    let source = Arc::new(egui::ColorImage::filled(
        [80, 50],
        egui::Color32::from_rgb(20, 30, 40),
    ));
    let (crop, rect) = crate::chat::point::crop_pin(&source, 40.0, 25.0, None);
    app.media
        .canvases
        .live
        .simulate_live_for_test(&ctx, owner, key, Arc::clone(&source));
    app.media.canvases.live.simulate_element_reply_for_test(
        crate::chat::point::ElementReply::Found(crate::chat::point::PageElement {
            role: "button".into(),
            name: "Save changes".into(),
        }),
    );
    app.apply_point_action(crate::chat::point::PointAction::Draft {
        owner,
        crop: Arc::new(crop),
        rect,
        is_pin: true,
        live_source: Some(key.source_hash),
    });
    assert_eq!(
        app.pending_points.len(),
        1,
        "unchanged page waits for reply"
    );
    app.poll_pending_points(&ctx);
    assert_eq!(
        app.sessions[&sid].input,
        "Pinned point (x=50%, y=50%) on button \"Save changes\" (text from the page): "
    );
    assert_eq!(app.sessions[&sid].attaching, 1);

    // The page changed after the picture was taken: no lookup, today's text with the crop.
    app.sessions.get_mut(&sid).unwrap().input.clear();
    let changed = Arc::new(egui::ColorImage::filled(
        [80, 50],
        egui::Color32::from_rgb(220, 30, 40),
    ));
    app.media
        .canvases
        .live
        .simulate_live_for_test(&ctx, owner, key, changed);
    app.media.canvases.live.simulate_element_reply_for_test(
        crate::chat::point::ElementReply::Found(crate::chat::point::PageElement {
            role: "button".into(),
            name: "Wrong".into(),
        }),
    );
    app.apply_point_action(crate::chat::point::PointAction::Draft {
        owner,
        crop: Arc::new(crate::chat::point::crop_pin(&source, 40.0, 25.0, None).0),
        rect,
        is_pin: true,
        live_source: Some(key.source_hash),
    });
    assert!(
        app.pending_points.is_empty(),
        "changed page skips the lookup"
    );
    assert_eq!(app.sessions[&sid].input, "Pinned point (x=50%, y=50%): ");
    assert_eq!(app.sessions[&sid].attaching, 2);

    // A card that closed before the pick drafts directly as well.
    app.sessions.get_mut(&sid).unwrap().input.clear();
    app.media.canvases.live.apply_closed(
        crate::chat::canvas::live::LiveCardKey::new(owner, key.source_hash),
        1,
        None,
    );
    app.apply_point_action(crate::chat::point::PointAction::Draft {
        owner,
        crop: Arc::new(crate::chat::point::crop_pin(&source, 40.0, 25.0, None).0),
        rect,
        is_pin: true,
        live_source: Some(key.source_hash),
    });
    assert!(app.pending_points.is_empty());
    assert_eq!(app.sessions[&sid].input, "Pinned point (x=50%, y=50%): ");
    assert_eq!(app.sessions[&sid].attaching, 3);
    let _ = std::fs::remove_dir_all(dir);
}

fn stored(
    app: &App,
    ws: WorkspaceId,
    provider: ProviderId,
    model: &str,
    effort: xade_core::Effort,
) {
    let mut row = new_session_row();
    row.workspace_id = ws;
    row.provider_id = provider;
    row.model_id = model.into();
    row.effort = effort;
    row.origin = xade_core::SessionOrigin::Xade;
    app.writer.send(WriteOp::InsertSession(row)).unwrap();
    app.writer.flush().unwrap();
}

/// Delivers the first `ImportDone`, then returns whether the empty-store check reported.
fn import_done_reports_no_sessions(app: &mut App) -> bool {
    app.on_app_event(AppEvent {
        session_id: None,
        kind: AppEventKind::ImportDone {
            imported: 0,
            updated: 0,
            pending: 0,
        },
    });
    let deadline = Instant::now() + Duration::from_millis(500);
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match app.events_rx.recv_timeout(left) {
            Ok(UiMsg::NoSessions) => return true,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    false
}
