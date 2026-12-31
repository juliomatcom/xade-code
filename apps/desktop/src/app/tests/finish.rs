//! The finish sound and the bell on a chat that finished unseen.

use super::*;
use crate::sound::FinishSound;

/// The app with one open session per provider event stream, and what it played.
fn app_with_sound(
    rt: &tokio::runtime::Runtime,
    sessions: usize,
) -> (App, Vec<SessionId>, Arc<std::sync::Mutex<Vec<FinishSound>>>) {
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
        app.poll_finishes(ui.ctx(), start);
        app.poll_finishes(ui.ctx(), start + Duration::from_secs(5));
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
    assert_eq!(*played.lock().unwrap(), [FinishSound::Bell]);
    assert!(app.finishes.is_unseen(behind));
    app.layout.add_tab(behind);
    poll(&mut app, true);
    assert!(!app.finishes.is_unseen(behind));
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
        assert_eq!(app.finishes.is_unseen(kind), !in_front);
        assert_eq!(played.lock().unwrap().len(), usize::from(!in_front));
    }
    // Back in the app, it is seen.
    poll(&mut app, true);
    assert!(!app.finishes.is_unseen(kind));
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

#[test]
fn a_failed_turn_rings_and_one_that_waits_for_an_answer_does_not() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ids, played) = app_with_sound(&rt, 1);
    status(&mut app, ids[0], SessionStatus::Streaming);
    status(&mut app, ids[0], SessionStatus::NeedsApproval);
    poll(&mut app, false);
    assert!(played.lock().unwrap().is_empty());
    status(&mut app, ids[0], SessionStatus::Error("boom".into()));
    if let Some(vm) = app.sessions.get_mut(&ids[0]) {
        vm.rewind.settling = false;
    }
    poll(&mut app, false);
    assert_eq!(played.lock().unwrap().len(), 1);
}

#[test]
fn sessions_that_finish_together_share_one_sound_and_off_only_marks() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ids, played) = app_with_sound(&rt, 2);
    for sound in [FinishSound::Chime, FinishSound::Off] {
        app.config.finish_sound = sound;
        for id in &ids {
            status(&mut app, *id, SessionStatus::Streaming);
            turn_complete(&mut app, *id, false);
            status(&mut app, *id, SessionStatus::Idle);
        }
        poll(&mut app, false);
        assert_eq!(*played.lock().unwrap(), [FinishSound::Chime]);
        assert!(ids
            .iter()
            .all(|id| app.finishes.is_unseen(WindowKind::Session(*id))));
    }
}
