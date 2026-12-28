#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Remote Relay end to end: a phone pairs over loopback, the desktop user allows it, and the
//! phone lists, reads and drives single and multi sessions while the desktop shows the same.

use std::net::Ipv4Addr;

use egui::{Key, Modifiers};
use egui_kittest::kittest::Queryable;
use xade::remote::Phase;
use xade::{i18n, icons};
use xade_core::Role;
use xade_remote::{
    format_sas_code, ClientMsg, HostMsg, RemoteDelta, RemoteRole, RemoteSessionSummary, SessionKind,
};

use crate::fake_provider::{ASK_PERMISSION_PROMPT, HOLD_PROMPT};
use crate::phone::Phone;
use crate::relay_worker::{token_bytes, FakeWorker};
use crate::support::Xade;

fn sessions(phone: &Phone) -> Option<Vec<RemoteSessionSummary>> {
    phone.inbox().into_iter().rev().find_map(|m| match m {
        HostMsg::Sessions { items } => Some(items),
        _ => None,
    })
}

fn events(phone: &Phone, id: &str) -> Vec<RemoteDelta> {
    phone
        .inbox()
        .into_iter()
        .filter_map(|m| match m {
            HostMsg::SessionEvent { id: i, event, .. } if i == id => Some(event),
            _ => None,
        })
        .collect()
}

fn has_snapshot(phone: &Phone, id: &str) -> bool {
    phone
        .inbox()
        .iter()
        .any(|m| matches!(m, HostMsg::SessionSnapshot { id: i, .. } if i == id))
}

#[test]
fn a_phone_pairs_lists_sessions_and_drives_them() {
    let history: &[(&str, &[(Role, &str)])] = &[(
        "Old chat",
        &[
            (Role::User, "an old question"),
            (Role::Assistant, "an old answer"),
        ],
    )];
    // The phone's reconnect answers arrive through this stand-in for the relay worker.
    let worker = FakeWorker::start();
    let settings = format!(r#"{{"remote": {{"worker_url": "{}"}}}}"#, worker.url);
    let mut x = Xade::start_with_history_and_settings(
        &[("README.md", "hi")],
        [1280.0, 800.0],
        history,
        &settings,
    );

    // A stored single session came with the history; make the open one stored too.
    x.write("first prompt");
    x.press(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the first reply", |ui| {
        ui.query_by_label("Echo with rich output note: first prompt")
            .is_some()
    });

    // And an open Multi-Session.
    x.ui.get_by_label(i18n::EN.windows.top_multi).click();
    x.settle();
    x.wait_for("the New Multi-Session modal", |ui| {
        ui.query_by_label(i18n::EN.windows.mm_title_new).is_some()
    });
    x.ui.get_by_label(i18n::EN.windows.mm_start).click();
    x.settle();
    x.wait_for("the Multi-Session window", |ui| {
        ui.query_by_label(i18n::EN.windows.multi_tab_team).is_some()
    });

    // Share over loopback and pair.
    x.ui.state_mut().remote.bind_override = Some(Ipv4Addr::LOCALHOST);
    x.ui.get_by_label(icons::REMOTE_RELAY).click();
    x.settle();
    x.ui.get_by_label(i18n::EN.windows.remote_start).click();
    // Wait on the drawn button, not only the phase: a background task can move the phase after
    // the last frame, which still shows the previous one.
    x.wait_for("the pairing code", |ui| {
        matches!(ui.state().remote.phase(), Phase::Waiting { .. })
            && ui
                .query_by_label(i18n::EN.windows.remote_manual_pair)
                .is_some()
    });
    let Phase::Waiting { qr_url, .. } = x.ui.state().remote.phase() else {
        unreachable!()
    };
    let rt = x.rt().handle().clone();
    let mut phone = Phone::scan(&rt, &qr_url);
    // The first pairing goes through the paste fallback, as a person with no link would do.
    x.ui.state_mut().remote.manual = phone.answer.pack().unwrap();
    x.ui.get_by_label(i18n::EN.windows.remote_manual_pair)
        .click();
    phone.connect(&rt);

    // The desktop shows the same four digits the phone computed; nothing flows before Allow.
    let spaced: Vec<String> = format_sas_code(phone.sas)
        .chars()
        .map(String::from)
        .collect();
    x.wait_for("the confirmation code", |ui| {
        ui.query_by_label(&spaced.join(" ")).is_some()
    });
    assert!(phone.inbox().is_empty(), "frames before Allow");
    x.ui.get_by_label(i18n::EN.windows.remote_allow).click();
    x.wait_for("connected", |ui| {
        matches!(ui.state().remote.phase(), Phase::Connected { .. })
    });
    x.wait_until("the pairing saved", |x| {
        x.data_path("remote_pairing.json").exists()
    });

    // Every session, open ones first.
    x.wait_until("hello and sessions", |_| {
        sessions(&phone).is_some_and(|s| s.len() >= 3)
    });
    let reconnect_token = match &phone.inbox()[0] {
        HostMsg::Hello {
            reconnect_token: Some(t),
            ..
        } => t.clone(),
        other => panic!("expected Hello with reconnect_token, got {other:?}"),
    };
    let list = sessions(&phone).unwrap();
    let single = list
        .iter()
        .find(|s| s.kind == SessionKind::Single && s.is_open && s.title.contains("first prompt"))
        .expect("the open single session")
        .clone();
    let old = list
        .iter()
        .find(|s| s.title == "Old chat")
        .expect("the stored single session");
    assert!(!old.is_open);
    let multi = list
        .iter()
        .find(|s| s.kind == SessionKind::Multi)
        .expect("the open multi-session")
        .clone();
    assert!(multi.is_open && multi.members.len() == 2);
    let first_closed = list.iter().position(|s| !s.is_open).unwrap();
    assert!(
        list[first_closed..].iter().all(|s| !s.is_open),
        "open first"
    );

    // Subscribe and read the history.
    phone.send(&ClientMsg::Subscribe {
        id: single.id.clone(),
        kind: SessionKind::Single,
    });
    x.wait_until("the snapshot", |_| has_snapshot(&phone, &single.id));
    let snap = phone
        .inbox()
        .into_iter()
        .find_map(|m| match m {
            HostMsg::SessionSnapshot { messages, .. } => Some(messages),
            _ => None,
        })
        .unwrap();
    assert!(snap.iter().any(|m| m.text == "first prompt"));

    // A prompt from the phone runs on the model and shows once on the desktop.
    phone.send(&ClientMsg::Send {
        id: single.id.clone(),
        kind: SessionKind::Single,
        text: "from phone".into(),
        steer: false,
    });
    x.wait_until("the reply on the phone", |_| {
        events(&phone, &single.id).iter().any(|e| {
            matches!(e, RemoteDelta::MessageAdded { message, .. }
                if message.role == RemoteRole::Assistant && message.text == "Echo: from phone")
        })
    });
    // The Multi-Session opened as a tab after the session: show the session's tab again.
    x.press(Modifiers::CTRL, Key::Tab);
    x.wait_for("the reply on the desktop", |ui| {
        ui.query_by_label("Echo: from phone").is_some()
    });
    assert_eq!(x.ui.query_all_by_label("from phone").count(), 1);
    let user_echoes = events(&phone, &single.id)
        .iter()
        .filter(|e| {
            matches!(e, RemoteDelta::MessageAdded { message, .. }
            if message.role == RemoteRole::User && message.text == "from phone")
        })
        .count();
    assert_eq!(user_echoes, 1);

    // A permission asked on the model is answered from the phone; the desktop banner clears.
    phone.send(&ClientMsg::Send {
        id: single.id.clone(),
        kind: SessionKind::Single,
        text: ASK_PERMISSION_PROMPT.into(),
        steer: false,
    });
    x.wait_for("the permission banner", |ui| {
        ui.query_all_by_label_contains(i18n::EN.windows.session_approve)
            .next()
            .is_some()
    });
    x.wait_until("the permission on the phone", |_| {
        events(&phone, &single.id)
            .iter()
            .any(|e| matches!(e, RemoteDelta::PermissionRequested { .. }))
    });
    let request = events(&phone, &single.id)
        .into_iter()
        .find_map(|e| match e {
            RemoteDelta::PermissionRequested { request, .. } => Some(request),
            _ => None,
        })
        .unwrap();
    phone.send(&ClientMsg::RespondPermission {
        session_id: request.session_id.clone(),
        request_id: request.request_id.clone(),
        allow: true,
        enable_auto: true,
    });
    x.wait_for("the banner to clear", |ui| {
        ui.query_all_by_label_contains(i18n::EN.windows.session_approve)
            .next()
            .is_none()
    });
    // Approving with Auto from the phone shows Auto on the desktop's own toggle.
    x.wait_for("Auto on the desktop", |ui| {
        ui.query_all_by_label_contains(i18n::EN.chat.composer_auto_on)
            .next()
            .is_some()
    });
    x.wait_for("the verdict", |ui| {
        ui.query_by_label("Echo: permission allowed: true")
            .is_some()
            || ui.query_by_label("permission allowed: true").is_some()
    });
    x.wait_until("permission resolved on the phone", |_| {
        events(&phone, &single.id).iter().any(|e| {
            matches!(e, RemoteDelta::PermissionResolved { request_id, .. }
                if *request_id == request.request_id)
        })
    });
    x.wait_until("Auto echoed to the phone", |_| {
        events(&phone, &single.id).iter().any(|e| {
            matches!(
                e,
                RemoteDelta::AutoModeChanged {
                    member_id: None,
                    auto_mode: true
                }
            )
        })
    });

    // Phone-to-desktop: turning Auto off from the phone updates the desktop toggle and echoes.
    phone.send(&ClientMsg::SetAutoMode {
        session_id: single.id.clone(),
        on: false,
    });
    x.wait_for("Auto off on the desktop", |ui| {
        ui.query_all_by_label_contains(i18n::EN.chat.composer_auto_off)
            .next()
            .is_some()
    });
    x.wait_until("Auto off echoed to the phone", |_| {
        events(&phone, &single.id).iter().any(|e| {
            matches!(
                e,
                RemoteDelta::AutoModeChanged {
                    member_id: None,
                    auto_mode: false
                }
            )
        })
    });
    assert!(
        !x.ui
            .state()
            .sessions
            .iter()
            .find(|(id, _)| id.0.to_string() == single.id)
            .expect("the open single session")
            .1
            .session
            .auto_mode
    );

    // Desktop-to-phone: tapping the desktop Auto pill turns it back on and tells the phone.
    // The Remote modal sits over the chat, so close it first.
    x.ui.get_by_label(i18n::EN.app.dialog_close).click();
    x.settle();
    x.ui.get_by_label(&icons::with(icons::AUTO, i18n::EN.chat.composer_auto_off))
        .click();
    x.settle();
    x.wait_for("Auto on the desktop again", |ui| {
        ui.query_all_by_label_contains(i18n::EN.chat.composer_auto_on)
            .next()
            .is_some()
    });
    x.wait_until("Auto on echoed to the phone", |_| {
        events(&phone, &single.id)
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    RemoteDelta::AutoModeChanged {
                        member_id: None,
                        auto_mode: true
                    }
                )
            })
            .count()
            >= 2
    });

    // A held turn is interrupted from the phone.
    phone.send(&ClientMsg::Send {
        id: single.id.clone(),
        kind: SessionKind::Single,
        text: HOLD_PROMPT.into(),
        steer: false,
    });
    x.wait_until("the status to stream", |_| {
        events(&phone, &single.id).iter().any(|e| {
            matches!(e, RemoteDelta::StatusChanged { status, .. }
                if *status == xade_remote::RemoteStatus::Streaming)
        })
    });
    let completes = |phone: &Phone| {
        events(phone, &single.id)
            .iter()
            .filter(|e| matches!(e, RemoteDelta::TurnComplete { .. }))
            .count()
    };
    let before = completes(&phone);
    phone.send(&ClientMsg::Interrupt {
        id: single.id.clone(),
        kind: SessionKind::Single,
    });
    x.wait_until("the interrupted turn", |_| completes(&phone) > before);

    // A message to the Multi-Session reaches the team and its members.
    phone.send(&ClientMsg::Subscribe {
        id: multi.id.clone(),
        kind: SessionKind::Multi,
    });
    x.wait_until("the multi snapshot", |_| has_snapshot(&phone, &multi.id));
    phone.send(&ClientMsg::Send {
        id: multi.id.clone(),
        kind: SessionKind::Multi,
        text: "hello team".into(),
        steer: false,
    });
    x.wait_until("the team message and a member reply", |_| {
        let ev = events(&phone, &multi.id);
        ev.iter().any(|e| {
            matches!(e, RemoteDelta::TeamMessageAdded { message } if message.text == "hello team")
        }) && ev.iter().any(|e| {
            matches!(e, RemoteDelta::MessageAdded { member_id: Some(_), message }
                if message.role == RemoteRole::Assistant && message.text.starts_with("Echo"))
        })
    });

    // The phone drops unexpectedly (e.g. mobile OS kills the backgrounded browser); the desktop
    // keeps sharing and waits for a reconnect using the saved session token.
    phone.close();
    x.wait_for("the relay to wait for reconnect", |ui| {
        ui.state().remote.phase() == Phase::Reconnecting
    });
    assert!(x.ui.state().remote.phase().is_sharing());

    // A freshly opened browser reconnects using the saved offer, pinned DTLS cert, and reconnect
    // token, without scanning a new QR code or clicking Allow again.
    let mut phone2 = phone.reconnect_from(&rt, &qr_url);
    let token = token_bytes(&reconnect_token);
    worker.listening(&[token]);
    worker.post(&token, &phone2.answer);
    phone2.connect(&rt);
    x.wait_for("reconnected", |ui| {
        matches!(ui.state().remote.phase(), Phase::Connected { .. })
    });
    x.wait_until("hello and sessions after reconnect", |_| {
        sessions(&phone2).is_some_and(|s| s.len() >= 3)
    });
    let rotated_token = match &phone2.inbox()[0] {
        HostMsg::Hello {
            reconnect_token: Some(t),
            ..
        } => t.clone(),
        other => panic!("expected Hello with rotated reconnect_token, got {other:?}"),
    };
    assert_ne!(rotated_token, reconnect_token);

    // Explicit disconnect from the phone ends sharing and invalidates reconnect.
    phone2.disconnect();
    x.wait_for("the relay to end", |ui| {
        ui.state().remote.phase() == Phase::Disconnected
    });
    assert!(!x.ui.state().remote.phase().is_sharing());
    x.wait_until("the pairing deleted", |x| {
        !x.data_path("remote_pairing.json").exists()
    });
}

/// Pairs a fresh phone over loopback and waits until its pairing is persisted.
fn pair_phone(x: &mut Xade) -> (Phone, String) {
    let rt = x.rt().handle().clone();
    x.ui.state_mut().remote.bind_override = Some(Ipv4Addr::LOCALHOST);
    x.ui.state_mut().remote.open = true;
    x.settle();
    x.ui.get_by_label(i18n::EN.windows.remote_start).click();
    x.wait_for("the pairing code", |ui| {
        matches!(ui.state().remote.phase(), Phase::Waiting { .. })
            && ui
                .query_by_label(i18n::EN.windows.remote_manual_pair)
                .is_some()
    });
    let Phase::Waiting { qr_url, .. } = x.ui.state().remote.phase() else {
        unreachable!()
    };
    let mut phone = Phone::scan(&rt, &qr_url);
    x.ui.state_mut().remote.manual = phone.answer.pack().unwrap();
    x.ui.get_by_label(i18n::EN.windows.remote_manual_pair)
        .click();
    phone.connect(&rt);
    let spaced: Vec<String> = format_sas_code(phone.sas)
        .chars()
        .map(String::from)
        .collect();
    x.wait_for("the confirmation code", |ui| {
        ui.query_by_label(&spaced.join(" ")).is_some()
    });
    x.ui.get_by_label(i18n::EN.windows.remote_allow).click();
    x.wait_for("connected", |ui| {
        matches!(ui.state().remote.phase(), Phase::Connected { .. })
    });
    x.wait_until("the pairing saved", |x| {
        x.data_path("remote_pairing.json").exists()
    });
    (phone, qr_url)
}

#[test]
fn closing_keeps_the_pairing_while_stopping_deletes_it() {
    let worker = FakeWorker::start();
    let settings = format!(r#"{{"remote": {{"worker_url": "{}"}}}}"#, worker.url);
    let mut x = Xade::start_with_settings([1280.0, 800.0], &settings);
    let rt = x.rt().handle().clone();
    let path = x.data_path("remote_pairing.json");

    // Closing Xade keeps the pairing file and sends no Disconnect to the phone.
    let (phone, _) = pair_phone(&mut x);
    assert!(path.exists());
    x.ui.state_mut().remote.exit(&rt);
    assert_eq!(x.ui.state().remote.phase(), Phase::Idle);
    assert!(path.exists(), "exit keeps the saved pairing");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        !phone
            .inbox()
            .iter()
            .any(|m| matches!(m, HostMsg::Disconnect { .. })),
        "exit must not send Disconnect"
    );
    phone.close();

    // Explicit stop deletes the pairing.
    let (phone, _) = pair_phone(&mut x);
    assert!(path.exists());
    x.ui.state_mut().remote.stop();
    x.wait_until("stop deletes the pairing", |x| {
        x.ui.state().remote.phase() == Phase::Idle && !x.data_path("remote_pairing.json").exists()
    });
    phone.close();

    // Stop immediately followed by exit still deletes the pairing.
    let (phone, _) = pair_phone(&mut x);
    assert!(path.exists());
    x.ui.state_mut().remote.stop();
    x.ui.state_mut().remote.exit(&rt);
    x.wait_until("the pairing deleted after stop then exit", |x| {
        !x.data_path("remote_pairing.json").exists()
    });
    assert_eq!(x.ui.state().remote.phase(), Phase::Idle);
    phone.close();
}

#[test]
fn resumed_pairing_reconnects_without_approval_and_stop_deletes_it() {
    let worker = FakeWorker::start();
    let settings = format!(r#"{{"remote": {{"worker_url": "{}"}}}}"#, worker.url);
    let mut x = Xade::start_with_settings([1280.0, 800.0], &settings);
    let rt = x.rt().handle().clone();
    let ctx = x.ui.ctx.clone();
    let path = x.data_path("remote_pairing.json");

    let (phone, qr_url) = pair_phone(&mut x);
    x.wait_until("hello after pairing", |_| {
        matches!(
            phone.inbox().first(),
            Some(HostMsg::Hello {
                reconnect_token: Some(_),
                ..
            })
        )
    });
    let token_hex = match &phone.inbox()[0] {
        HostMsg::Hello {
            reconnect_token: Some(t),
            ..
        } => t.clone(),
        other => panic!("expected Hello with reconnect_token, got {other:?}"),
    };

    let token = token_bytes(&token_hex);
    // Drain the pairing run's worker connection so resume's own connection is awaited later.
    worker.listening(&[token]);

    // Closing Xade keeps the pairing; resuming waits for the phone on the worker.
    x.ui.state_mut().remote.exit(&rt);
    assert_eq!(x.ui.state().remote.phase(), Phase::Idle);
    assert!(path.exists());
    phone.close();
    std::thread::sleep(std::time::Duration::from_millis(150));
    xade::remote::resume_if_saved(x.ui.state_mut(), &ctx);
    x.wait_for("the resumed host to listen", |ui| {
        ui.state().remote.phase() == Phase::Reconnecting
    });

    worker.listening(&[token]);
    let mut phone2 = phone.reconnect_from(&rt, &qr_url);
    worker.post(&token, &phone2.answer);
    phone2.connect(&rt);
    x.wait_for("reconnected without approval", |ui| {
        match ui.state().remote.phase() {
            Phase::Awaiting { .. } => panic!("resume must not ask for approval"),
            Phase::Connected { .. } => true,
            _ => false,
        }
    });
    x.wait_until("hello and sessions after resume", |_| {
        let inbox = phone2.inbox();
        inbox.iter().any(|m| matches!(m, HostMsg::Hello { .. }))
            && inbox.iter().any(|m| matches!(m, HostMsg::Sessions { .. }))
    });

    // Stopping while resumed and waiting for the phone deletes the pairing file.
    x.ui.state_mut().remote.exit(&rt);
    assert!(path.exists());
    phone2.close();
    std::thread::sleep(std::time::Duration::from_millis(150));
    xade::remote::resume_if_saved(x.ui.state_mut(), &ctx);
    x.wait_for("the resumed host to wait again", |ui| {
        ui.state().remote.phase() == Phase::Reconnecting
    });
    x.ui.state_mut().remote.stop();
    x.wait_until("stop deletes the resumed pairing", |x| {
        x.ui.state().remote.phase() == Phase::Idle && !x.data_path("remote_pairing.json").exists()
    });
}
