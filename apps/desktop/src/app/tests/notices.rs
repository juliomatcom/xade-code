//! The sounds and the marks of a chat that finished unseen or waits for the user.

use super::*;
use crate::app::notices::Notice;
use crate::sound::Sound;

/// The app with one open session per provider event stream, and what it played.
fn app_with_sound(
    rt: &tokio::runtime::Runtime,
    sessions: usize,
) -> (App, Vec<SessionId>, Arc<std::sync::Mutex<Vec<Sound>>>) {
    let (mut app, _) = test_app(rt);
    let played = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = played.clone();
    app.sound = Some(Arc::new(move |sound| log.lock().unwrap().push(sound)));
    app.view = View::Workspace;
    let ids = (0..sessions).map(|_| open(&mut app, None)).collect();
    (app, ids, played)
}

fn open(app: &mut App, multi: Option<MultiSessionId>) -> SessionId {
    let mut session = new_session_row();
    session.multi_session_id = multi;
    let id = session.id;
    let vm = app.build_session_vm(session, Vec::new(), SessionStatus::Idle);
    app.sessions.insert(id, vm);
    if multi.is_none() {
        app.layout.add_tab(WindowKind::Session(id));
    }
    id
}

fn status(app: &mut App, id: SessionId, status: SessionStatus) {
    app.on_app_event(AppEvent {
        session_id: Some(id),
        kind: AppEventKind::Status(status),
    });
}

fn turn_complete(app: &mut App, id: SessionId, interrupted: bool) {
    app.on_provider_event(
        id,
        ProviderEvent::TurnComplete {
            usage: Default::default(),
            is_error: false,
            interrupted,
        },
    );
    if let Some(vm) = app.sessions.get_mut(&id) {
        // The comparison of the turn's files runs in the background; here it has reported.
        vm.rewind.settling = false;
    }
}

/// Two looks at the chats, further apart than the wait, with the app in front or not.
fn poll(app: &mut App, in_front: bool) {
    let ctx = egui::Context::default();
    let input = egui::RawInput {
        focused: in_front,
        ..Default::default()
    };
    let start = Instant::now();
    ctx.run_ui(input, |ui| {
        app.poll_notices(ui.ctx(), start);
        app.poll_notices(ui.ctx(), start + Duration::from_secs(5));
    })
    .drop_without_applying_deltas();
}

#[test]
fn a_session_that_finishes_behind_another_rings_once_and_is_marked_until_opened() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ids, played) = app_with_sound(&rt, 2);
    let (behind, front) = (WindowKind::Session(ids[0]), WindowKind::Session(ids[1]));
    assert_eq!(app.focused(), Some(front));
    status(&mut app, ids[0], SessionStatus::Streaming);
    poll(&mut app, true);
    assert!(played.lock().unwrap().is_empty(), "it still works");
    turn_complete(&mut app, ids[0], false);
    status(&mut app, ids[0], SessionStatus::Idle);
    poll(&mut app, true);
    poll(&mut app, true);
    assert_eq!(*played.lock().unwrap(), [Sound::Bell]);
    assert_eq!(app.notice(behind), Some(Notice::Finished));
    app.layout.add_tab(behind);
    poll(&mut app, true);
    assert_eq!(app.notice(behind), None);
}

#[test]
fn the_session_on_screen_rings_only_with_the_app_in_the_background() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ids, played) = app_with_sound(&rt, 1);
    let kind = WindowKind::Session(ids[0]);
    for in_front in [true, false] {
        status(&mut app, ids[0], SessionStatus::Streaming);
        turn_complete(&mut app, ids[0], false);
        status(&mut app, ids[0], SessionStatus::Idle);
        poll(&mut app, in_front);
        assert_eq!(app.notice(kind).is_some(), !in_front);
        assert_eq!(played.lock().unwrap().len(), usize::from(!in_front));
    }
    // Back in the app, it is seen.
    poll(&mut app, true);
    assert_eq!(app.notice(kind), None);
}

#[test]
fn nothing_rings_for_a_stopped_turn_an_opened_session_or_a_closed_one() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ids, played) = app_with_sound(&rt, 3);
    status(&mut app, ids[0], SessionStatus::Streaming);
    turn_complete(&mut app, ids[0], true);
    status(&mut app, ids[0], SessionStatus::Idle);
    status(&mut app, ids[1], SessionStatus::Starting);
    status(&mut app, ids[1], SessionStatus::Idle);
    status(&mut app, ids[2], SessionStatus::Streaming);
    status(&mut app, ids[2], SessionStatus::Closed);
    poll(&mut app, false);
    assert!(played.lock().unwrap().is_empty());
}

/// The provider asks for permission to run a command.
fn ask(app: &mut App, id: SessionId, request: &str) {
    app.on_provider_event(
        id,
        ProviderEvent::PermissionRequest {
            request_id: request.into(),
            tool_use_id: request.into(),
            tool_name: "Bash".into(),
            input_json: "{}".into(),
        },
    );
    status(app, id, SessionStatus::NeedsApproval);
}

/// The user answered it: the turn goes on.
fn answer(app: &mut App, id: SessionId) {
    if let Some(vm) = app.sessions.get_mut(&id) {
        vm.pending_permission = None;
    }
    poll(app, false);
    status(app, id, SessionStatus::Streaming);
}

#[test]
fn a_session_that_needs_the_user_rings_its_own_sound_once_per_request() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ids, played) = app_with_sound(&rt, 2);
    let behind = WindowKind::Session(ids[0]);
    status(&mut app, ids[0], SessionStatus::Streaming);
    for rings in 1..=2 {
        ask(&mut app, ids[0], &format!("request {rings}"));
        poll(&mut app, true);
        poll(&mut app, true);
        assert_eq!(*played.lock().unwrap(), vec![Sound::Doorbell; rings]);
        assert_eq!(app.notice(behind), Some(Notice::NeedsYou));
        answer(&mut app, ids[0]);
        poll(&mut app, true);
        assert_eq!(app.notice(behind), None, "answered");
        assert_eq!(played.lock().unwrap().len(), rings);
    }
    turn_complete(&mut app, ids[0], false);
    status(&mut app, ids[0], SessionStatus::Idle);
    poll(&mut app, true);
    assert_eq!(played.lock().unwrap().last(), Some(&Sound::Bell));
    assert_eq!(app.notice(behind), Some(Notice::Finished));
}

#[test]
fn a_request_on_screen_is_silent_but_stays_marked_until_answered() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ids, played) = app_with_sound(&rt, 2);
    let front = WindowKind::Session(ids[1]);
    status(&mut app, ids[1], SessionStatus::Streaming);
    ask(&mut app, ids[1], "seen");
    poll(&mut app, true);
    app.layout.add_tab(WindowKind::Session(ids[0]));
    poll(&mut app, true);
    assert!(played.lock().unwrap().is_empty(), "the user saw it");
    assert_eq!(app.notice(front), Some(Notice::NeedsYou));
}

#[test]
fn needing_the_user_goes_before_finishing() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ids, played) = app_with_sound(&rt, 2);
    let project = app.sessions[&ids[0]].session.workspace_id;
    for id in &ids {
        app.sessions.get_mut(id).unwrap().session.workspace_id = project;
        status(&mut app, *id, SessionStatus::Streaming);
    }
    assert_eq!(app.workspace_notice(project), None);
    turn_complete(&mut app, ids[0], false);
    status(&mut app, ids[0], SessionStatus::Idle);
    let ctx = egui::Context::default();
    let start = Instant::now();
    ctx.run_ui(egui::RawInput::default(), |ui| {
        app.view = View::Home;
        app.poll_notices(ui.ctx(), start);
        ask(&mut app, ids[1], "now");
        // Both are news in this one look.
        app.poll_notices(ui.ctx(), start + Duration::from_secs(5));
    })
    .drop_without_applying_deltas();
    assert_eq!(*played.lock().unwrap(), [Sound::Doorbell]);
    assert_eq!(
        app.notice(WindowKind::Session(ids[0])),
        Some(Notice::Finished)
    );
    assert_eq!(app.workspace_notice(project), Some(Notice::NeedsYou));
}

#[test]
fn a_team_needs_the_user_when_one_member_does_and_another_works() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, _, _) = app_with_sound(&rt, 0);
    let team = MultiSessionId::new();
    let members = [open(&mut app, Some(team)), open(&mut app, Some(team))];
    for id in members {
        status(&mut app, id, SessionStatus::Streaming);
    }
    assert_eq!(app.notice(WindowKind::MultiSession(team)), None);
    ask(&mut app, members[0], "member");
    let notice = app.notice(WindowKind::MultiSession(team));
    assert_eq!(notice, Some(Notice::NeedsYou));
}

#[test]
fn a_failed_turn_rings_as_finished() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ids, played) = app_with_sound(&rt, 1);
    status(&mut app, ids[0], SessionStatus::Streaming);
    status(&mut app, ids[0], SessionStatus::Error("boom".into()));
    if let Some(vm) = app.sessions.get_mut(&ids[0]) {
        vm.rewind.settling = false;
    }
    poll(&mut app, false);
    assert_eq!(*played.lock().unwrap(), [Sound::Bell]);
}

#[test]
fn sessions_that_finish_together_share_one_sound_and_off_only_marks() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ids, played) = app_with_sound(&rt, 2);
    for sound in [Sound::Chime, Sound::Off] {
        app.config.finish_sound = sound;
        for id in &ids {
            status(&mut app, *id, SessionStatus::Streaming);
            turn_complete(&mut app, *id, false);
            status(&mut app, *id, SessionStatus::Idle);
        }
        poll(&mut app, false);
        assert_eq!(*played.lock().unwrap(), [Sound::Chime]);
        assert!(ids
            .iter()
            .all(|id| app.notice(WindowKind::Session(*id)) == Some(Notice::Finished)));
    }
}
