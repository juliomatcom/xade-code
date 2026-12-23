//! The app's unit tests; helpers here, tests by area in `tests/`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

mod ai_settings;
mod files;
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
        usage: xade_core::UsageTotals::default(),
        created_at: now,
        updated_at: now,
        multi_session_id: None,
        agent_handle: None,
        schedule_status: None,
        archived: false,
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
