//! Two in-process str0m peers on 127.0.0.1. The "phone" is a real SDP answerer fed only by
//! our synthesized offer SDP, and it sends zero candidates so the host must learn its
//! address as peer-reflexive.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use str0m::change::SdpOffer;
use str0m::channel::{ChannelConfig, ChannelId};
use str0m::config::Fingerprint;
use str0m::ice::IceCreds;
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use xade_remote::*;

const LO: Ipv4Addr = Ipv4Addr::LOCALHOST;
const STEP: Duration = Duration::from_secs(10);

enum PhoneCtl {
    Send(Vec<u8>),
    Close,
}

struct Phone {
    ctl: mpsc::UnboundedSender<PhoneCtl>,
    frames: mpsc::UnboundedReceiver<Vec<u8>>,
    closed: mpsc::UnboundedReceiver<()>,
    chunker: Chunker,
    sas: u16,
}

impl Phone {
    fn send(&mut self, msg: &ClientMsg) {
        let bytes = serde_json::to_vec(msg).unwrap();
        for c in self.chunker.split(&bytes).unwrap() {
            self.ctl.send(PhoneCtl::Send(c)).unwrap();
        }
    }
}

/// Builds the phone from the QR url and returns its answer.
async fn phone_from_qr(qr: &str) -> (AnswerPayload, Phone, PhoneRunner) {
    phone_with_cert(qr, vec![], None).await
}

/// The phone, answering with `candidates` instead of none.
async fn phone_advertising(
    qr: &str,
    candidates: Vec<(Ipv4Addr, u16)>,
) -> (AnswerPayload, Phone, PhoneRunner) {
    phone_with_cert(qr, candidates, None).await
}

async fn phone_with_cert(
    qr: &str,
    candidates: Vec<(Ipv4Addr, u16)>,
    cert: Option<str0m::config::DtlsCert>,
) -> (AnswerPayload, Phone, PhoneRunner) {
    phone_with_opts(qr, candidates, cert, None).await
}

async fn phone_with_opts(
    qr: &str,
    candidates: Vec<(Ipv4Addr, u16)>,
    cert: Option<str0m::config::DtlsCert>,
    local_creds: Option<IceCreds>,
) -> (AnswerPayload, Phone, PhoneRunner) {
    let packed = qr.strip_prefix(QR_BASE_URL).unwrap();
    let offer = OfferPayload::unpack(packed).unwrap();
    let sdp = offer_to_sdp(&offer);

    // Our synthesized offer SDP must be acceptable to a real SDP stack.
    let provider = Arc::new(str0m::crypto::from_feature_flags());
    let mut scratch = Rtc::builder()
        .set_crypto_provider(provider.clone())
        .build(Instant::now());
    scratch
        .sdp_api()
        .accept_offer(SdpOffer::from_sdp_string(&sdp).unwrap())
        .unwrap();

    // The phone itself behaves like a browser answerer (`a=setup:active`): DTLS and SCTP
    // client, controlled ICE, and no candidates advertised.
    let socket = UdpSocket::bind((LO, 0)).await.unwrap();
    let local = socket.local_addr().unwrap();
    let mut builder = Rtc::builder().set_crypto_provider(provider);
    if let Some(c) = cert {
        builder = builder.set_dtls_cert(c);
    }
    if let Some(c) = local_creds {
        builder = builder.set_local_ice_credentials(c);
    }
    let mut rtc = builder.build(Instant::now());
    rtc.add_local_candidate(Candidate::host(local, "udp").unwrap());
    let (creds, fingerprint, channel);
    {
        let mut api = rtc.direct_api();
        api.set_ice_controlling(false);
        creds = api.local_ice_credentials();
        fingerprint = api.local_dtls_fingerprint().clone();
        api.set_remote_ice_credentials(IceCreds {
            ufrag: String::from_utf8_lossy(&offer.ufrag).into_owned(),
            pass: String::from_utf8_lossy(&offer.pwd).into_owned(),
        });
        api.set_remote_fingerprint(Fingerprint {
            hash_func: "sha-256".into(),
            bytes: offer.fingerprint.to_vec(),
        });
        api.start_dtls(true).unwrap();
        api.start_sctp(true);
        channel = api.create_data_channel(ChannelConfig {
            label: "xade-v1".into(),
            negotiated: Some(0),
            ..ChannelConfig::default()
        });
    }
    for ip in &offer.lan_ips {
        let addr = SocketAddr::new((*ip).into(), offer.udp_port);
        rtc.add_remote_candidate(Candidate::host(addr, "udp").unwrap());
    }
    let answer = AnswerPayload {
        fingerprint: fingerprint.bytes.as_slice().try_into().unwrap(),
        ufrag: creds.ufrag,
        pwd: creds.pass,
        candidates, // none forces peer-reflexive discovery on the host
    };
    // The synthesized answer SDP for this payload must itself be well-formed.
    assert!(answer_to_sdp(&answer).contains("a=setup:active"));

    let (ctl, ctl_rx) = mpsc::unbounded_channel();
    let (frames_tx, frames) = mpsc::unbounded_channel();
    let (closed_tx, closed) = mpsc::unbounded_channel();
    let sas = sas_code(&offer.fingerprint, &answer.fingerprint);
    let runner = PhoneRunner {
        rtc,
        socket,
        local,
        channel,
        ctl_rx,
        frames_tx,
        closed_tx,
        close_on_ice_disconnect: true,
        muted: Arc::new(AtomicBool::new(false)),
    };
    (
        answer,
        Phone {
            ctl,
            frames,
            closed,
            chunker: Chunker::new(),
            sas,
        },
        runner,
    )
}

struct PhoneRunner {
    rtc: Rtc,
    socket: UdpSocket,
    local: SocketAddr,
    channel: ChannelId,
    ctl_rx: mpsc::UnboundedReceiver<PhoneCtl>,
    frames_tx: mpsc::UnboundedSender<Vec<u8>>,
    closed_tx: mpsc::UnboundedSender<()>,
    close_on_ice_disconnect: bool,
    /// While set, the phone sends no connectivity checks of its own; it clears on the first
    /// datagram from the host. Models a browser that checked once and then went quiet.
    muted: Arc<AtomicBool>,
}

impl PhoneRunner {
    async fn run(mut self) {
        let mut reasm = Reassembler::new();
        let mut out: VecDeque<Vec<u8>> = VecDeque::new();
        let mut buf = vec![0u8; 2048];
        loop {
            while let Some(front) = out.front() {
                let Some(mut ch) = self.rtc.channel(self.channel) else {
                    break;
                };
                match ch.write(true, front) {
                    Ok(true) => {
                        out.pop_front();
                    }
                    _ => break,
                }
            }
            let timeout = loop {
                match self.rtc.poll_output() {
                    Ok(Output::Timeout(t)) => break t,
                    Ok(Output::Transmit(t)) => {
                        let request = t.contents.starts_with(&[0x00, 0x01]);
                        if !(request && self.muted.load(Ordering::SeqCst)) {
                            let _ = self.socket.try_send_to(&t.contents, t.destination);
                        }
                    }
                    Ok(Output::Event(Event::ChannelData(cd))) => {
                        if let Ok(Some(f)) = reasm.push(&cd.data) {
                            let _ = self.frames_tx.send(f);
                        }
                    }
                    Ok(Output::Event(Event::Closed)) => {
                        let _ = self.closed_tx.send(());
                        let _ = self.rtc.close();
                    }
                    Ok(Output::Event(Event::IceConnectionStateChange(
                        IceConnectionState::Disconnected,
                    ))) if self.close_on_ice_disconnect => {
                        let _ = self.closed_tx.send(());
                        let _ = self.rtc.close();
                    }
                    Ok(Output::Event(_)) => {}
                    Err(_) => return,
                }
                if !self.rtc.is_alive() {
                    return;
                }
            };
            let mut wait = timeout.saturating_duration_since(Instant::now());
            if !out.is_empty() {
                wait = wait.min(Duration::from_millis(5));
            }
            tokio::select! {
                r = self.socket.recv_from(&mut buf) => {
                    let (n, src) = r.unwrap();
                    self.muted.store(false, Ordering::SeqCst);
                    if let Ok(rx) = Receive::new(Protocol::Udp, src, self.local, &buf[..n]) {
                        let _ = self.rtc.handle_input(Input::Receive(Instant::now(), rx));
                    }
                }
                _ = tokio::time::sleep(wait) => {
                    let _ = self.rtc.handle_input(Input::Timeout(Instant::now()));
                }
                c = self.ctl_rx.recv() => match c {
                    Some(PhoneCtl::Send(b)) => out.push_back(b),
                    Some(PhoneCtl::Close) | None => {
                        let _ = self.rtc.close();
                    }
                },
            }
        }
    }
}

async fn next(host: &mut RemoteHost) -> HostEvent {
    tokio::time::timeout(STEP, host.next_event())
        .await
        .expect("host event in time")
        .expect("host event stream open")
}

fn big_snapshot() -> HostMsg {
    let messages = (0..40)
        .map(|i| RemoteMessage {
            id: format!("m{i}"),
            seq: i,
            role: RemoteRole::Assistant,
            text: format!("{i}:{}", "x".repeat(3000)),
            body: None,
            images: Vec::new(),
            thinking: None,
            tool_name: None,
            tool_use_id: None,
            tool_payload: None,
            is_error: false,
            created_at: 1,
            sender_handle: None,
            starts_turn: false,
        })
        .collect();
    HostMsg::SessionSnapshot {
        id: "s".into(),
        kind: SessionKind::Single,
        messages,
        cards: vec![],
        stale_before: None,
        files_before: None,
        live_text: Some("live".into()),
        live_thinking: None,
        pending_permissions: vec![],
        team_messages: vec![],
        member_snapshots: vec![],
        broadcast_paused: None,
        has_older: false,
        team_has_older: false,
        auto_mode: false,
        provider: None,
    }
}

async fn recv_frame(phone: &mut Phone) -> Vec<u8> {
    tokio::time::timeout(STEP, phone.frames.recv())
        .await
        .expect("phone frame in time")
        .expect("phone open")
}

#[tokio::test]
async fn pairs_gates_exchanges_and_disconnects() {
    let pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    let sender = pending.answer_sender();
    let qr = pending.qr_url().to_string();
    let waiter = tokio::spawn(pending.wait_for_answer());

    let (answer, mut phone, runner) = phone_from_qr(&qr).await;
    sender.submit(answer).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    tokio::spawn(runner.run());

    assert_eq!(host.sas_code(), phone.sas);
    assert_eq!(
        host.next_event().await,
        Some(HostEvent::AwaitingApproval {
            sas_code: phone.sas
        })
    );
    assert!(format_sas_code(host.sas_code()).len() == 4);

    // Gate: host cannot send, and a client frame sent before approve() is dropped.
    assert!(matches!(
        host.send(&big_snapshot()),
        Err(RemoteError::NotApproved)
    ));
    phone.send(&ClientMsg::Interrupt {
        id: "early".into(),
        kind: SessionKind::Single,
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(800), host.next_event())
            .await
            .is_err(),
        "frame leaked before approval"
    );

    host.approve();
    phone.send(&ClientMsg::Subscribe {
        id: "s".into(),
        kind: SessionKind::Single,
    });
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Subscribe {
            id: "s".into(),
            kind: SessionKind::Single
        })
    );

    // Host -> phone: > 100 KiB, many chunks.
    let snapshot = big_snapshot();
    host.send(&snapshot).unwrap();
    let frame = recv_frame(&mut phone).await;
    assert!(frame.len() > 100 * 1024);
    assert_eq!(serde_json::from_slice::<HostMsg>(&frame).unwrap(), snapshot);

    // Phone -> host: > 100 KiB.
    let big = ClientMsg::Send {
        id: "s".into(),
        kind: SessionKind::Single,
        text: "y".repeat(120 * 1024),
        steer: false,
    };
    phone.send(&big);
    assert_eq!(next(&mut host).await, HostEvent::ClientMessage(big));

    // Phone goes away.
    phone.ctl.send(PhoneCtl::Close).unwrap();
    assert!(matches!(next(&mut host).await, HostEvent::Disconnected(_)));
}

#[tokio::test]
async fn manual_answer_then_reject_closes() {
    let pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    let qr = pending.qr_url().to_string();
    let sender = pending.answer_sender();
    let waiter = tokio::spawn(pending.wait_for_answer());

    let (answer, mut phone, runner) = phone_from_qr(&qr).await;
    sender.submit(answer).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    tokio::spawn(runner.run());

    assert!(matches!(
        next(&mut host).await,
        HostEvent::AwaitingApproval { .. }
    ));
    host.reject();
    assert_eq!(
        next(&mut host).await,
        HostEvent::Disconnected("rejected".into())
    );
    // The phone's runner reports a close, or simply ends (dropping the sender).
    tokio::time::timeout(STEP, phone.closed.recv())
        .await
        .expect("phone notices the close");
}

#[tokio::test]
async fn pairing_expires() {
    let mut pending = PendingHost::start(LO, vec![LO], Duration::from_millis(100))
        .await
        .unwrap();
    pending.set_manual_ttl_for_test(Duration::from_millis(300));
    assert!(matches!(
        pending.wait_for_answer().await,
        Err(RemoteError::Expired)
    ));
}

/// The QR expires first; a pasted answer still connects until its own deadline.
#[tokio::test]
async fn manual_answer_after_qr_expiry_still_connects() {
    let mut pending = PendingHost::start(LO, vec![LO], Duration::from_millis(100))
        .await
        .unwrap();
    pending.set_manual_ttl_for_test(Duration::from_secs(5));
    let qr = pending.qr_url().to_string();
    let sender = pending.answer_sender();
    let waiter = tokio::spawn(pending.wait_for_answer());

    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!waiter.is_finished(), "an expired QR must not end the wait");
    let (answer, _phone, runner) = phone_from_qr(&qr).await;
    sender.submit(answer).unwrap();
    let mut host = tokio::time::timeout(STEP, waiter)
        .await
        .expect("paste accepted")
        .unwrap()
        .unwrap();
    tokio::spawn(runner.run());
    assert!(matches!(
        next(&mut host).await,
        HostEvent::AwaitingApproval { .. }
    ));
}

/// The worker is only heard while the QR lives: a sealed answer after the pairing TTL is ignored.
#[tokio::test]
async fn worker_answer_after_qr_expiry_is_ignored() {
    let mut wk = fake_worker().await;
    let net = NetOptions {
        worker: Some(wk.url.clone()),
        ..NetOptions::default()
    };
    let mut pending = PendingHost::start_with(LO, vec![LO], Duration::from_millis(800), net)
        .await
        .unwrap();
    pending.set_manual_ttl_for_test(Duration::from_secs(5));
    let qr = pending.qr_url().to_string();
    let offer = OfferPayload::unpack(qr.strip_prefix(QR_BASE_URL).unwrap()).unwrap();
    let sender = pending.answer_sender();
    let waiter = tokio::spawn(pending.wait_for_answer());
    worker_listening(&mut wk, &[offer.session_token]).await;

    tokio::time::sleep(Duration::from_millis(1200)).await;
    let (answer, phone, runner) = phone_from_qr(&qr).await;
    wk.bodies
        .send(sealed(&offer.session_token, &answer))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!waiter.is_finished(), "a late worker answer was taken");

    sender.submit(answer).unwrap();
    let host = tokio::time::timeout(STEP, waiter)
        .await
        .expect("paste accepted")
        .unwrap()
        .unwrap();
    tokio::spawn(runner.run());
    assert_eq!(host.sas_code(), phone.sas);
}

#[tokio::test]
async fn manual_answer_after_its_deadline_is_refused() {
    let mut pending = PendingHost::start(LO, vec![LO], Duration::from_millis(100))
        .await
        .unwrap();
    pending.set_manual_ttl_for_test(Duration::from_millis(300));
    let qr = pending.qr_url().to_string();
    let sender = pending.answer_sender();
    let waiter = tokio::spawn(pending.wait_for_answer());
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(matches!(waiter.await.unwrap(), Err(RemoteError::Expired)));
    let (answer, _phone, _runner) = phone_from_qr(&qr).await;
    assert!(sender.submit(answer).is_err(), "nobody takes a late paste");
}

/// Carrier NAT: the phone advertises the address a STUN server saw (`P0`), but its checks and
/// data leave from another mapping. Junk datagrams from strangers arrive meanwhile.
#[tokio::test]
async fn survives_a_rebound_phone_port_and_stray_datagrams() {
    let pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    let sender = pending.answer_sender();
    let udp_port = pending.udp_port();
    let qr = pending.qr_url().to_string();
    let waiter = tokio::spawn(pending.wait_for_answer());

    // `P0` is bound but never answers, like a mapping the phone's traffic does not use; the
    // second candidate is a public address nothing listens on.
    let p0 = UdpSocket::bind((LO, 0)).await.unwrap();
    let p0_port = p0.local_addr().unwrap().port();
    let (answer, mut phone, runner) = phone_advertising(
        &qr,
        vec![(LO, p0_port), (Ipv4Addr::new(203, 0, 113, 9), 40_000)],
    )
    .await;
    sender.submit(answer).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    tokio::spawn(runner.run());

    assert!(matches!(
        next(&mut host).await,
        HostEvent::AwaitingApproval { .. }
    ));
    host.approve();

    // Strangers poke the host's socket before and during the session.
    let stranger = UdpSocket::bind((LO, 0)).await.unwrap();
    for junk in [&b"\x00\x01garbage"[..], &[0x16; 64][..], &[0xff; 5][..]] {
        stranger.send_to(junk, (LO, udp_port)).await.unwrap();
    }
    phone.send(&ClientMsg::Subscribe {
        id: "s".into(),
        kind: SessionKind::Single,
    });
    stranger.send_to(&[0u8; 20], (LO, udp_port)).await.unwrap();
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Subscribe {
            id: "s".into(),
            kind: SessionKind::Single
        })
    );
    host.send(&big_snapshot()).unwrap();
    assert!(recv_frame(&mut phone).await.len() > 100 * 1024);
}

/// The fingerprint in the offer must be the one the `Rtc` built later presents.
#[tokio::test]
async fn offer_fingerprint_matches_the_rtc_built_at_pairing() {
    let pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    let qr = pending.qr_url().to_string();
    let sender = pending.answer_sender();
    let waiter = tokio::spawn(pending.wait_for_answer());
    let (answer, phone, runner) = phone_from_qr(&qr).await;
    // The phone verifies the host's DTLS certificate against the offer's fingerprint, so a
    // mismatch fails the handshake and the host never reaches the approval step.
    sender.submit(answer).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    tokio::spawn(runner.run());
    assert_eq!(host.sas_code(), phone.sas);
    assert!(matches!(
        next(&mut host).await,
        HostEvent::AwaitingApproval { .. }
    ));
}

/// A person pasting the answer by hand takes far longer than a DTLS handshake may. The host
/// must not start that clock until the answer arrives. Slow: run with `--ignored`.
#[tokio::test]
#[ignore = "waits 50 s"]
async fn a_slow_manual_paste_still_connects() {
    let pending = PendingHost::start(LO, vec![LO], Duration::from_secs(120))
        .await
        .unwrap();
    let qr = pending.qr_url().to_string();
    tokio::time::sleep(Duration::from_secs(50)).await;
    let (answer, phone, runner) = phone_from_qr(&qr).await;
    let mut host = pending.submit_answer(answer).unwrap();
    tokio::spawn(runner.run());
    assert_eq!(host.sas_code(), phone.sas);
    assert!(matches!(
        next(&mut host).await,
        HostEvent::AwaitingApproval { .. }
    ));
}

/// How long a rejected reconnect gets to (wrongly) produce a `Reconnected` event.
const NO_RECONNECT: Duration = Duration::from_millis(500);

async fn assert_no_event(host: &mut RemoteHost) {
    if let Ok(ev) = tokio::time::timeout(NO_RECONNECT, host.next_event()).await {
        panic!("unexpected host event: {ev:?}");
    }
}

#[tokio::test]
async fn approved_phone_reconnects_rotates_token_and_pins_fingerprint() {
    let mut wk = fake_worker().await;
    let net = NetOptions {
        worker: Some(wk.url.clone()),
        ..NetOptions::default()
    };
    let pending = PendingHost::start_with(LO, vec![LO], Duration::from_secs(30), net)
        .await
        .unwrap();
    let qr_token = token_bytes(&pending.offer().token_hex());
    let qr = pending.qr_url().to_string();
    let udp_port = pending_udp_port_from_qr(&qr);
    let sender = pending.answer_sender();
    let waiter = tokio::spawn(pending.wait_for_answer());

    let provider = str0m::crypto::from_feature_flags();
    let phone_cert = provider.dtls_provider.generate_certificate().unwrap();

    let (answer1, mut phone1, runner1) =
        phone_with_cert(&qr, vec![], Some(phone_cert.clone())).await;
    sender.submit(answer1.clone()).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    tokio::spawn(runner1.run());

    assert_eq!(
        next(&mut host).await,
        HostEvent::AwaitingApproval {
            sas_code: phone1.sas
        }
    );
    host.approve();
    let token1_hex = host.enable_reconnect();
    let token1 = token_bytes(&token1_hex);
    assert_ne!(token1, qr_token);
    worker_listening(&mut wk, &[token1]).await;

    // The link is fully up once a message gets through; only then is a close a drop.
    phone1.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );

    // 1. The original QR token no longer opens a channel, and a valid token with a DIFFERENT
    //    DTLS fingerprint (attacker) is not let through; both would connect if they were.
    let (answer_qr, _qr_phone, runner_qr) =
        phone_with_cert(&qr, vec![], Some(phone_cert.clone())).await;
    wk.bodies.send(sealed(&qr_token, &answer_qr)).unwrap();
    tokio::spawn(runner_qr.run());
    let (attacker_ans, _attacker, attacker_runner) = phone_from_qr(&qr).await;
    assert_ne!(attacker_ans.fingerprint, answer1.fingerprint);
    wk.bodies.send(sealed(&token1, &attacker_ans)).unwrap();
    tokio::spawn(attacker_runner.run());
    assert_no_event(&mut host).await;
    phone1.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );

    // 2. Phone 1 drops unexpectedly -> host stays alive in Reconnecting.
    phone1.ctl.send(PhoneCtl::Close).unwrap();
    assert_eq!(next(&mut host).await, HostEvent::Reconnecting);

    // 3. Same phone (same pinned DTLS cert) reconnects -> succeeds and rotates token.
    let (answer2, mut phone2, runner2) =
        phone_with_cert(&qr, vec![], Some(phone_cert.clone())).await;
    wk.bodies.send(sealed(&token1, &answer2)).unwrap();
    tokio::spawn(runner2.run());
    let token2_hex = match next(&mut host).await {
        HostEvent::Reconnected { reconnect_token } => reconnect_token,
        other => panic!("expected Reconnected, got {other:?}"),
    };
    assert_ne!(token2_hex, token1_hex);
    let token2 = token_bytes(&token2_hex);
    worker_listening(&mut wk, &[token2, token1]).await;

    // 4. Before phone2 sends its first message, old token1 is still accepted (grace window in
    //    case the phone was killed before receiving Hello), and does not knock off phone2.
    let (answer_grace, _grace_phone, _grace_runner) =
        phone_with_cert(&qr, vec![], Some(phone_cert.clone())).await;
    wk.bodies.send(sealed(&token1, &answer_grace)).unwrap();
    phone2.send(&ClientMsg::Subscribe {
        id: "s1".into(),
        kind: SessionKind::Single,
    });
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Subscribe {
            id: "s1".into(),
            kind: SessionKind::Single
        })
    );

    // Once phone2 has sent a message on the new link, old token1 is no longer listened to.
    worker_listening(&mut wk, &[token2]).await;
    let (answer_stale, _stale, stale_runner) =
        phone_with_cert(&qr, vec![], Some(phone_cert.clone())).await;
    wk.bodies.send(sealed(&token1, &answer_stale)).unwrap();
    tokio::spawn(stale_runner.run());
    assert_no_event(&mut host).await;

    // 5. A reconnect answer whose peer never connects must NOT knock off the live phone2.
    let (dead_ans, _dead_phone, _dead_runner) =
        phone_with_cert(&qr, vec![], Some(phone_cert.clone())).await;
    wk.bodies.send(sealed(&token2, &dead_ans)).unwrap();
    phone2.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );

    // 6. Reconnect succeeds even while the old peer is actively sending UDP traffic.
    let (answer3, mut phone3, runner3) =
        phone_with_cert(&qr, vec![], Some(phone_cert.clone())).await;
    let flooder = UdpSocket::bind((LO, 0)).await.unwrap();
    let flood_task = tokio::spawn(async move {
        for _ in 0..80 {
            let _ = flooder.send_to(b"noise", (LO, udp_port)).await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    wk.bodies.send(sealed(&token2, &answer3)).unwrap();
    let _ = flood_task.await;

    tokio::spawn(runner3.run());
    let token3 = match next(&mut host).await {
        HostEvent::Reconnected { reconnect_token } => reconnect_token,
        other => panic!("expected Reconnected, got {other:?}"),
    };
    assert_ne!(token3, token2_hex);

    phone3.send(&ClientMsg::Subscribe {
        id: "s2".into(),
        kind: SessionKind::Single,
    });
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Subscribe {
            id: "s2".into(),
            kind: SessionKind::Single
        })
    );

    // Explicit shutdown ends everything.
    host.shutdown();
    assert!(matches!(next(&mut host).await, HostEvent::Disconnected(_)));
}

fn pending_udp_port_from_qr(qr: &str) -> u16 {
    OfferPayload::unpack(qr.strip_prefix(QR_BASE_URL).unwrap())
        .unwrap()
        .udp_port
}

#[tokio::test]
async fn parked_host_sends_keepalives_past_90s_without_ending_session() {
    let pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    let sender = pending.answer_sender();
    let qr = pending.qr_url().to_string();
    let waiter = tokio::spawn(pending.wait_for_answer());

    let (answer, mut phone, runner) = phone_from_qr(&qr).await;
    let phone_addr = runner.local;
    sender.submit(answer).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    let runner_task = tokio::spawn(runner.run());

    assert_eq!(
        next(&mut host).await,
        HostEvent::AwaitingApproval {
            sas_code: phone.sas
        }
    );
    host.approve();
    let _token = host.enable_reconnect();
    phone.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );

    // Phone drops -> host parks in Reconnecting and keeps `active_source`.
    phone.ctl.send(PhoneCtl::Close).unwrap();
    assert_eq!(next(&mut host).await, HostEvent::Reconnecting);
    runner_task.abort();
    let _ = runner_task.await;

    // Rebind the phone's last UDP address to observe desktop keepalives over >90 s.
    let probe_sock = UdpSocket::bind(phone_addr).await.unwrap();
    tokio::time::pause();

    let mut received = 0usize;
    let mut buf = [0u8; 64];
    for _ in 0..7 {
        tokio::time::advance(Duration::from_secs(15)).await;
        // Let the driver task wake on the interval tick and send the datagram.
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        let (n, _) = tokio::time::timeout(Duration::from_secs(5), probe_sock.recv_from(&mut buf))
            .await
            .expect("expected STUN Binding Indication keepalive")
            .unwrap();
        assert_eq!(n, 20);
        assert_eq!(&buf[0..2], &0x0011u16.to_be_bytes());
        assert_eq!(&buf[4..8], &0x2112_a442u32.to_be_bytes());
        received += 1;
    }
    assert_eq!(received, 7);

    // After 105 s (> 90 s), the host must still be alive and parked (not Disconnected).
    assert!(
        tokio::time::timeout(Duration::from_millis(50), host.next_event())
            .await
            .is_err(),
        "host unexpectedly ended sharing while parked"
    );

    host.shutdown();
    assert!(matches!(next(&mut host).await, HostEvent::Disconnected(_)));
}

#[tokio::test]
async fn half_open_peer_parks_after_pause_after_and_ignores_stray_source_for_keepalives() {
    let mut pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    pending.set_fast_ice_for_test();
    let sender = pending.answer_sender();
    let udp_port = pending.udp_port();
    let qr = pending.qr_url().to_string();
    let waiter = tokio::spawn(pending.wait_for_answer());

    let (answer, mut phone, runner) = phone_from_qr(&qr).await;
    let phone_addr = runner.local;
    sender.submit(answer).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    let runner_task = tokio::spawn(runner.run());

    assert_eq!(
        next(&mut host).await,
        HostEvent::AwaitingApproval {
            sas_code: phone.sas
        }
    );
    host.approve();
    let _token = host.enable_reconnect();
    phone.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );

    // A third address sends stray UDP packets to the host; this must NOT hijack `active_source`.
    let stranger = UdpSocket::bind((LO, 0)).await.unwrap();
    let mut bogus_stun = [0u8; 20];
    bogus_stun[0..2].copy_from_slice(&0x0001u16.to_be_bytes());
    bogus_stun[4..8].copy_from_slice(&0x2112_a442u32.to_be_bytes());
    for _ in 0..5 {
        stranger.send_to(&bogus_stun, (LO, udp_port)).await.unwrap();
    }

    // Simulate a half-open phone: kill its runner without sending SCTP/DTLS close.
    runner_task.abort();
    let _ = runner_task.await;
    let probe_sock = UdpSocket::bind(phone_addr).await.unwrap();

    // Wait for str0m's fast ICE checks (after its 15 s RECENT_BINDING_REQUEST window) to mark
    // the peer Disconnected, then advance PAUSE_AFTER via paused tokio time.
    let deadline = Instant::now() + Duration::from_secs(20);
    while !host.is_ice_disconnected() {
        assert!(Instant::now() < deadline, "ICE did not enter Disconnected");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(16)).await;
    tokio::task::yield_now().await;

    assert_eq!(next(&mut host).await, HostEvent::Reconnecting);

    // Drain any pre-park STUN/DTLS packets buffered on `probe_sock`, then verify the next
    // parked keepalive goes to `phone_addr` and never to `stranger`.
    let mut buf = [0u8; 256];
    while probe_sock.try_recv_from(&mut buf).is_ok() {}
    tokio::time::advance(Duration::from_secs(15)).await;
    tokio::task::yield_now().await;
    // The paused peer also re-arms ICE toward the same address, so skip its binding requests.
    loop {
        let (n, _) = tokio::time::timeout(Duration::from_secs(1), probe_sock.recv_from(&mut buf))
            .await
            .expect("keepalive to original phone address")
            .unwrap();
        if n == 20 && buf[0..2] == 0x0011u16.to_be_bytes() {
            break;
        }
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(50), stranger.recv_from(&mut buf))
            .await
            .is_err(),
        "stray address must not receive keepalives"
    );

    host.shutdown();
    assert!(matches!(next(&mut host).await, HostEvent::Disconnected(_)));
}

#[tokio::test]
async fn dial_back_reconnects_without_an_answer_rejects_bad_cert_or_pwd_and_rate_limits() {
    let pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    let sender = pending.answer_sender();
    let qr = pending.qr_url().to_string();
    let waiter = tokio::spawn(pending.wait_for_answer());

    let provider = str0m::crypto::from_feature_flags();
    let phone_cert = provider.dtls_provider.generate_certificate().unwrap();

    let (answer1, mut phone1, runner1) =
        phone_with_cert(&qr, vec![], Some(phone_cert.clone())).await;
    let saved_creds = IceCreds {
        ufrag: answer1.ufrag.clone(),
        pass: answer1.pwd.clone(),
    };
    sender.submit(answer1).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    tokio::spawn(runner1.run());

    assert_eq!(
        next(&mut host).await,
        HostEvent::AwaitingApproval {
            sas_code: phone1.sas
        }
    );
    host.approve();
    let token1 = host.enable_reconnect();
    phone1.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );

    // 1. Wrong ICE password while phone1 is live: ignored, phone1 stays untouched and the
    //    failed probe is dropped immediately rather than holding the pending slot.
    let mut bad_offer = OfferPayload::unpack(qr.strip_prefix(QR_BASE_URL).unwrap()).unwrap();
    bad_offer.pwd = *b"wrongpasswordwrongpass";
    let bad_qr = bad_offer.to_qr_url().unwrap();
    let (_, _bad_pwd_phone, bad_pwd_runner) = phone_with_opts(
        &bad_qr,
        vec![],
        Some(phone_cert.clone()),
        Some(saved_creds.clone()),
    )
    .await;
    let bad_pwd_task = tokio::spawn(bad_pwd_runner.run());
    tokio::time::sleep(Duration::from_millis(150)).await;
    phone1.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );
    bad_pwd_task.abort();

    // Park the host by dropping phone1, and wait out the 2 s cooldown before testing rate limit.
    phone1.ctl.send(PhoneCtl::Close).unwrap();
    assert_eq!(next(&mut host).await, HostEvent::Reconnecting);
    tokio::time::sleep(Duration::from_secs(2)).await;

    // 2. Rate limit: a flood of real STUN Binding Requests from unauthorized peers creates at
    //    most 1 dial-back attempt within the 2 s cooldown.
    let before_flood = host.dial_back_attempts();
    let mut flood_tasks = Vec::new();
    for _ in 0..4 {
        let (_, _p, r) = phone_from_qr(&qr).await;
        flood_tasks.push(tokio::spawn(r.run()));
    }
    tokio::time::sleep(Duration::from_millis(600)).await;
    for t in flood_tasks {
        t.abort();
    }
    assert_eq!(host.dial_back_attempts() - before_flood, 1);

    // Wait out the 2 s cooldown.
    tokio::time::sleep(Duration::from_secs(2)).await;

    // 3. Wrong DTLS cert with the right ICE credentials: rejected, no promote.
    let (_, _bad_cert_phone, bad_cert_runner) =
        phone_with_opts(&qr, vec![], None, Some(saved_creds.clone())).await;
    let bad_cert_task = tokio::spawn(bad_cert_runner.run());
    assert!(
        tokio::time::timeout(Duration::from_millis(800), host.next_event())
            .await
            .is_err(),
        "wrong DTLS cert must not promote"
    );
    bad_cert_task.abort();

    // Wait out the 2 s cooldown so the real phone can dial back.
    tokio::time::sleep(Duration::from_secs(2)).await;

    // 4. Real phone (same ICE credentials + same pinned DTLS cert) dials back with no answer sent
    //    call and reaches Reconnected with a rotated token.
    let (_, mut phone2, runner2) = phone_with_opts(
        &qr,
        vec![],
        Some(phone_cert.clone()),
        Some(saved_creds.clone()),
    )
    .await;
    tokio::spawn(runner2.run());
    let token2 = match next(&mut host).await {
        HostEvent::Reconnected { reconnect_token } => reconnect_token,
        other => panic!("expected Reconnected via dial-back, got {other:?}"),
    };
    assert_ne!(token2, token1);

    phone2.send(&ClientMsg::Subscribe {
        id: "s-dialback".into(),
        kind: SessionKind::Single,
    });
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Subscribe {
            id: "s-dialback".into(),
            kind: SessionKind::Single
        })
    );

    host.shutdown();
    assert!(matches!(next(&mut host).await, HostEvent::Disconnected(_)));
}

#[tokio::test]
async fn paused_phone_with_changed_nat_port_resumes_seamlessly_on_old_peer() {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum NatMode {
        Forward,
        Paused,
        Rebound,
    }

    let mut pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    pending.set_fast_ice_for_test();
    let sender = pending.answer_sender();
    let host_addr = SocketAddr::new(LO.into(), pending.udp_port());
    let mut proxy_offer = pending.offer().clone();
    let waiter = tokio::spawn(pending.wait_for_answer());

    // Simulated carrier NAT between phone and host.
    let nat_phone_side = UdpSocket::bind((LO, 0)).await.unwrap();
    proxy_offer.udp_port = nat_phone_side.local_addr().unwrap().port();
    let proxy_qr = proxy_offer.to_qr_url().unwrap();

    let (answer, mut phone, mut runner) = phone_from_qr(&proxy_qr).await;
    runner.close_on_ice_disconnect = false;
    let phone_addr = runner.local;

    let (nat_tx, mut nat_rx) = tokio::sync::watch::channel(NatMode::Forward);
    let nat_task = tokio::spawn(async move {
        let mut nat_host_side = UdpSocket::bind((LO, 0)).await.unwrap();
        let mut pbuf = [0u8; 2048];
        let mut hbuf = [0u8; 2048];
        let mut mode = NatMode::Forward;
        loop {
            tokio::select! {
                Ok(()) = nat_rx.changed() => {
                    let next_mode = *nat_rx.borrow();
                    if next_mode == NatMode::Rebound && mode != NatMode::Rebound {
                        nat_host_side = UdpSocket::bind((LO, 0)).await.unwrap();
                    }
                    mode = next_mode;
                }
                Ok((n, _)) = nat_phone_side.recv_from(&mut pbuf) => {
                    if mode != NatMode::Paused {
                        let _ = nat_host_side.send_to(&pbuf[..n], host_addr).await;
                    }
                }
                Ok((n, _)) = nat_host_side.recv_from(&mut hbuf) => {
                    if mode != NatMode::Paused {
                        let _ = nat_phone_side.send_to(&hbuf[..n], phone_addr).await;
                    }
                }
            }
        }
    });

    sender.submit(answer).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    let runner_task = tokio::spawn(runner.run());

    assert_eq!(
        next(&mut host).await,
        HostEvent::AwaitingApproval {
            sas_code: phone.sas
        }
    );
    host.approve();
    let _token = host.enable_reconnect();
    phone.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );

    // Pause traffic until the host's ICE enters Disconnected.
    nat_tx.send_replace(NatMode::Paused);
    let deadline = Instant::now() + Duration::from_secs(20);
    while !host.is_ice_disconnected() {
        assert!(Instant::now() < deadline, "ICE did not enter Disconnected");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Resume on a brand new carrier NAT port (same client Rtc).
    nat_tx.send_replace(NatMode::Rebound);
    let recover_deadline = Instant::now() + Duration::from_secs(10);
    while host.is_ice_disconnected() {
        assert!(
            Instant::now() < recover_deadline,
            "old peer did not recover after NAT port change"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Traffic continues directly on the old peer: no Reconnecting, no Reconnected/new token.
    phone.send(&ClientMsg::Subscribe {
        id: "after-rebind".into(),
        kind: SessionKind::Single,
    });
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Subscribe {
            id: "after-rebind".into(),
            kind: SessionKind::Single
        })
    );

    nat_task.abort();
    runner_task.abort();
    host.shutdown();
    assert!(matches!(next(&mut host).await, HostEvent::Disconnected(_)));
}

/// A phone silent past `PAUSE_AFTER` (screen off, app frozen) keeps its old peer: the host
/// reports `Reconnecting`, keeps answering on the same port, and when the phone's same
/// connection speaks again it resumes in place with a fresh token and no dial-back.
#[tokio::test]
async fn phone_silent_past_pause_after_resumes_its_old_connection() {
    let mut pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    pending.set_fast_ice_for_test();
    let sender = pending.answer_sender();
    let host_addr = SocketAddr::new(LO.into(), pending.udp_port());
    let mut proxy_offer = pending.offer().clone();
    let waiter = tokio::spawn(pending.wait_for_answer());

    // A carrier NAT that keeps the same public port but drops everything while paused.
    let nat_phone_side = UdpSocket::bind((LO, 0)).await.unwrap();
    proxy_offer.udp_port = nat_phone_side.local_addr().unwrap().port();
    let proxy_qr = proxy_offer.to_qr_url().unwrap();
    let (answer, mut phone, mut runner) = phone_from_qr(&proxy_qr).await;
    runner.close_on_ice_disconnect = false;
    let phone_addr = runner.local;
    let (pause_tx, mut pause_rx) = tokio::sync::watch::channel(false);
    let nat_task = tokio::spawn(async move {
        let nat_host_side = UdpSocket::bind((LO, 0)).await.unwrap();
        let (mut pbuf, mut hbuf) = ([0u8; 2048], [0u8; 2048]);
        let mut paused = false;
        loop {
            tokio::select! {
                Ok(()) = pause_rx.changed() => paused = *pause_rx.borrow(),
                Ok((n, _)) = nat_phone_side.recv_from(&mut pbuf) => if !paused {
                    let _ = nat_host_side.send_to(&pbuf[..n], host_addr).await;
                },
                Ok((n, _)) = nat_host_side.recv_from(&mut hbuf) => if !paused {
                    let _ = nat_phone_side.send_to(&hbuf[..n], phone_addr).await;
                },
            }
        }
    });

    sender.submit(answer).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    let runner_task = tokio::spawn(runner.run());
    assert_eq!(
        next(&mut host).await,
        HostEvent::AwaitingApproval {
            sas_code: phone.sas
        }
    );
    host.approve();
    let token = host.enable_reconnect();
    phone.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );

    // Silence well past PAUSE_AFTER: the host reports Reconnecting but keeps the peer.
    pause_tx.send_replace(true);
    let silent = tokio::time::timeout(Duration::from_secs(40), host.next_event())
        .await
        .expect("Reconnecting after PAUSE_AFTER");
    assert_eq!(silent, Some(HostEvent::Reconnecting));
    tokio::time::sleep(Duration::from_secs(2)).await;

    // The same phone connection speaks again through the same public port.
    pause_tx.send_replace(false);
    let resumed = tokio::time::timeout(Duration::from_secs(15), host.next_event())
        .await
        .expect("resume in time");
    let Some(HostEvent::Reconnected { reconnect_token }) = resumed else {
        panic!("expected Reconnected, got {resumed:?}");
    };
    assert_ne!(reconnect_token, token, "resume rotates the token");
    assert_eq!(host.dial_back_attempts(), 0, "resume needs no dial-back");
    phone.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );

    nat_task.abort();
    runner_task.abort();
    host.shutdown();
    assert!(matches!(next(&mut host).await, HostEvent::Disconnected(_)));
}

/// A page that goes to the background says so: the host pauses at once (no 15 s wait, no app
/// traffic piling up unacknowledged) and resumes in place, with a fresh token, when it returns.
#[tokio::test]
async fn phone_pause_and_resume_messages_suspend_and_resume_in_place() {
    let pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    let sender = pending.answer_sender();
    let qr = pending.qr_url().to_string();
    let waiter = tokio::spawn(pending.wait_for_answer());
    let (answer, mut phone, runner) = phone_from_qr(&qr).await;
    sender.submit(answer).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    let runner_task = tokio::spawn(runner.run());
    assert_eq!(
        next(&mut host).await,
        HostEvent::AwaitingApproval {
            sas_code: phone.sas
        }
    );
    host.approve();
    let token = host.enable_reconnect();
    phone.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );

    phone.send(&ClientMsg::Pause);
    assert_eq!(next(&mut host).await, HostEvent::Reconnecting);
    // App traffic is held while paused: nothing reaches the phone.
    host.send(&HostMsg::Ping).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        phone.frames.try_recv().is_err(),
        "no app traffic while paused"
    );

    phone.send(&ClientMsg::Resume);
    let Some(HostEvent::Reconnected { reconnect_token }) =
        tokio::time::timeout(STEP, host.next_event()).await.unwrap()
    else {
        panic!("expected Reconnected after resume");
    };
    assert_ne!(reconnect_token, token);

    // Another pause and resume before the phone confirmed that token (pings do not count) keeps
    // it: rotating again would forget the one before, the only one the phone may have read.
    phone.send(&ClientMsg::Pause);
    assert_eq!(next(&mut host).await, HostEvent::Reconnecting);
    phone.send(&ClientMsg::Resume);
    assert_eq!(
        next(&mut host).await,
        HostEvent::Reconnected {
            reconnect_token: reconnect_token.clone()
        }
    );
    assert_eq!(host.dial_back_attempts(), 0);
    host.send(&HostMsg::Ping).unwrap();
    let frame = tokio::time::timeout(STEP, phone.frames.recv())
        .await
        .expect("traffic flows again after resume")
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<HostMsg>(&frame).unwrap(),
        HostMsg::Ping
    );

    runner_task.abort();
    host.shutdown();
    assert!(matches!(next(&mut host).await, HostEvent::Disconnected(_)));
}

#[tokio::test]
async fn reload_while_healthy_dials_back_and_replaces_old_peer() {
    let pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    let sender = pending.answer_sender();
    let qr = pending.qr_url().to_string();
    let waiter = tokio::spawn(pending.wait_for_answer());

    let provider = str0m::crypto::from_feature_flags();
    let phone_cert = provider.dtls_provider.generate_certificate().unwrap();

    let (answer1, mut phone1, runner1) =
        phone_with_cert(&qr, vec![], Some(phone_cert.clone())).await;
    let saved_creds = IceCreds {
        ufrag: answer1.ufrag.clone(),
        pass: answer1.pwd.clone(),
    };
    sender.submit(answer1).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    let runner1_task = tokio::spawn(runner1.run());

    assert_eq!(
        next(&mut host).await,
        HostEvent::AwaitingApproval {
            sas_code: phone1.sas
        }
    );
    host.approve();
    let token1 = host.enable_reconnect();
    phone1.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );
    assert!(!host.is_ice_disconnected());

    // Simulate a page reload while the old peer is still healthy: new Rtc with the same ICE
    // credentials and pinned cert dials from a new UDP socket, with no answer sent.
    let (_, mut phone2, runner2) = phone_with_opts(
        &qr,
        vec![],
        Some(phone_cert.clone()),
        Some(saved_creds.clone()),
    )
    .await;
    let runner2_task = tokio::spawn(runner2.run());

    let token2 = match next(&mut host).await {
        HostEvent::Reconnected { reconnect_token } => reconnect_token,
        other => panic!("expected Reconnected on reload while healthy, got {other:?}"),
    };
    assert_ne!(token2, token1);

    phone2.send(&ClientMsg::Subscribe {
        id: "after-reload-healthy".into(),
        kind: SessionKind::Single,
    });
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Subscribe {
            id: "after-reload-healthy".into(),
            kind: SessionKind::Single
        })
    );

    runner1_task.abort();
    runner2_task.abort();
    host.shutdown();
    assert!(matches!(next(&mut host).await, HostEvent::Disconnected(_)));
}

#[tokio::test]
async fn reload_while_ice_disconnected_before_pause_after_replaces_old_peer() {
    let mut pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    pending.set_fast_ice_for_test();
    let sender = pending.answer_sender();
    let qr = pending.qr_url().to_string();
    let waiter = tokio::spawn(pending.wait_for_answer());

    let provider = str0m::crypto::from_feature_flags();
    let phone_cert = provider.dtls_provider.generate_certificate().unwrap();

    let (answer1, mut phone1, runner1) =
        phone_with_cert(&qr, vec![], Some(phone_cert.clone())).await;
    let saved_creds = IceCreds {
        ufrag: answer1.ufrag.clone(),
        pass: answer1.pwd.clone(),
    };
    sender.submit(answer1).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    let runner1_task = tokio::spawn(runner1.run());

    assert_eq!(
        next(&mut host).await,
        HostEvent::AwaitingApproval {
            sas_code: phone1.sas
        }
    );
    host.approve();
    let token1 = host.enable_reconnect();
    phone1.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );

    // Kill phone1 without closing it and wait until ICE enters Disconnected (still < PAUSE_AFTER).
    runner1_task.abort();
    let _ = runner1_task.await;
    let deadline = Instant::now() + Duration::from_secs(20);
    while !host.is_ice_disconnected() {
        assert!(Instant::now() < deadline, "ICE did not enter Disconnected");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Reopened tab dials back before PAUSE_AFTER expires (no answer sent).
    let (_, mut phone2, runner2) = phone_with_opts(
        &qr,
        vec![],
        Some(phone_cert.clone()),
        Some(saved_creds.clone()),
    )
    .await;
    let runner2_task = tokio::spawn(runner2.run());

    let token2 = match next(&mut host).await {
        HostEvent::Reconnected { reconnect_token } => reconnect_token,
        other => panic!("expected Reconnected before PAUSE_AFTER, got {other:?}"),
    };
    assert_ne!(token2, token1);

    phone2.send(&ClientMsg::Subscribe {
        id: "after-reload-disconnected".into(),
        kind: SessionKind::Single,
    });
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Subscribe {
            id: "after-reload-disconnected".into(),
            kind: SessionKind::Single
        })
    );

    runner2_task.abort();
    host.shutdown();
    assert!(matches!(next(&mut host).await, HostEvent::Disconnected(_)));
}

#[tokio::test]
async fn healthy_backup_interface_probe_with_same_tiebreaker_starts_no_dial_back() {
    let pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    let sender = pending.answer_sender();
    let host_addr = SocketAddr::new(LO.into(), pending.udp_port());
    let mut proxy_offer = pending.offer().clone();
    let waiter = tokio::spawn(pending.wait_for_answer());

    // Transparent tap between phone and host that records a real STUN Binding Request from the
    // live phone (carrying its exact 64-bit ICE-CONTROLLED tie-breaker).
    let tap_phone_side = UdpSocket::bind((LO, 0)).await.unwrap();
    proxy_offer.udp_port = tap_phone_side.local_addr().unwrap().port();
    let proxy_qr = proxy_offer.to_qr_url().unwrap();

    let (answer, mut phone, runner) = phone_from_qr(&proxy_qr).await;
    let phone_addr = runner.local;
    let (stun_tx, mut stun_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let tap_task = tokio::spawn(async move {
        let tap_host_side = UdpSocket::bind((LO, 0)).await.unwrap();
        let mut pbuf = [0u8; 2048];
        let mut hbuf = [0u8; 2048];
        loop {
            tokio::select! {
                Ok((n, _)) = tap_phone_side.recv_from(&mut pbuf) => {
                    if n >= 20
                        && pbuf[0..2] == 0x0001u16.to_be_bytes()
                        && pbuf[4..8] == 0x2112_a442u32.to_be_bytes()
                    {
                        let _ = stun_tx.send(pbuf[..n].to_vec());
                    }
                    let _ = tap_host_side.send_to(&pbuf[..n], host_addr).await;
                }
                Ok((n, _)) = tap_host_side.recv_from(&mut hbuf) => {
                    let _ = tap_phone_side.send_to(&hbuf[..n], phone_addr).await;
                }
            }
        }
    });

    sender.submit(answer).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    let runner_task = tokio::spawn(runner.run());

    assert_eq!(
        next(&mut host).await,
        HostEvent::AwaitingApproval {
            sas_code: phone.sas
        }
    );
    host.approve();
    let _token = host.enable_reconnect();
    phone.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );

    // Replay the live phone's STUN Binding Request (same tie-breaker) from a second local socket
    // (simulating a multi-interface backup candidate pair probe on a healthy phone).
    let stun_req = tokio::time::timeout(STEP, stun_rx.recv())
        .await
        .expect("captured STUN binding request")
        .unwrap();
    let backup_sock = UdpSocket::bind((LO, 0)).await.unwrap();
    for _ in 0..5 {
        backup_sock.send_to(&stun_req, host_addr).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Must NOT start a dial-back pending peer, and the live peer stays healthy and untouched.
    assert_eq!(host.dial_back_attempts(), 0);
    phone.send(&ClientMsg::Subscribe {
        id: "still-healthy".into(),
        kind: SessionKind::Single,
    });
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Subscribe {
            id: "still-healthy".into(),
            kind: SessionKind::Single
        })
    );
    assert_eq!(host.dial_back_attempts(), 0);

    tap_task.abort();
    runner_task.abort();
    host.shutdown();
    assert!(matches!(next(&mut host).await, HostEvent::Disconnected(_)));
}

#[tokio::test]
async fn newer_dial_back_attempt_replaces_stalled_pending_peer() {
    let pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    let sender = pending.answer_sender();
    let qr = pending.qr_url().to_string();
    let waiter = tokio::spawn(pending.wait_for_answer());

    let provider = str0m::crypto::from_feature_flags();
    let phone_cert = provider.dtls_provider.generate_certificate().unwrap();

    let (answer1, mut phone1, runner1) =
        phone_with_cert(&qr, vec![], Some(phone_cert.clone())).await;
    let saved_creds = IceCreds {
        ufrag: answer1.ufrag.clone(),
        pass: answer1.pwd.clone(),
    };
    sender.submit(answer1).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    let runner1_task = tokio::spawn(runner1.run());

    assert_eq!(
        next(&mut host).await,
        HostEvent::AwaitingApproval {
            sas_code: phone1.sas
        }
    );
    host.approve();
    let token1 = host.enable_reconnect();
    phone1.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );

    // Park the host.
    phone1.ctl.send(PhoneCtl::Close).unwrap();
    assert_eq!(next(&mut host).await, HostEvent::Reconnecting);
    runner1_task.abort();

    // Attempt A: sends a valid STUN Binding Request (right ICE creds) from socket A, then stalls
    // (we use a wrong cert or abort before DTLS finishes, leaving pending_rtc occupied for 20 s).
    let (_, _attempt_a_phone, mut attempt_a_runner) = phone_with_opts(
        &qr,
        vec![],
        Some(phone_cert.clone()),
        Some(saved_creds.clone()),
    )
    .await;
    // Transmit only Attempt A's initial STUN Binding Request(s) and stop, leaving pending_rtc stalled.
    let _ = attempt_a_runner
        .rtc
        .handle_input(Input::Timeout(Instant::now()));
    while let Ok(out) = attempt_a_runner.rtc.poll_output() {
        match out {
            Output::Transmit(t) => {
                let _ = attempt_a_runner
                    .socket
                    .send_to(&t.contents, t.destination)
                    .await;
            }
            Output::Timeout(_) => break,
            Output::Event(_) => {}
        }
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(host.dial_back_attempts(), 1);

    // Wait out the 2 s cooldown (far shorter than the 20 s pending timeout).
    tokio::time::sleep(Duration::from_secs(2)).await;

    // Attempt B from a new socket with a new tie-breaker replaces Attempt A and promotes.
    let (_, mut phone_b, runner_b) = phone_with_opts(
        &qr,
        vec![],
        Some(phone_cert.clone()),
        Some(saved_creds.clone()),
    )
    .await;
    let runner_b_task = tokio::spawn(runner_b.run());

    let token2 = match next(&mut host).await {
        HostEvent::Reconnected { reconnect_token } => reconnect_token,
        other => panic!("expected attempt B to replace stalled attempt A, got {other:?}"),
    };
    assert_ne!(token2, token1);

    phone_b.send(&ClientMsg::Subscribe {
        id: "attempt-b".into(),
        kind: SessionKind::Single,
    });
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Subscribe {
            id: "attempt-b".into(),
            kind: SessionKind::Single
        })
    );

    runner_b_task.abort();
    host.shutdown();
    assert!(matches!(next(&mut host).await, HostEvent::Disconnected(_)));
}

/// The phone answers, then its browser sits in the background until the host's ICE checks have
/// run out; once it starts checking, the link still comes up instead of having ended.
#[tokio::test]
async fn phone_that_wakes_after_ice_ran_out_still_connects() {
    let mut pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    pending.set_fast_ice_for_test();
    let qr = pending.qr_url().to_string();
    let sender = pending.answer_sender();
    let waiter = tokio::spawn(pending.wait_for_answer());

    // Advertising a candidate (as browsers do) lets the host's checks run out: nobody answers
    // on that port, so ICE reaches `Disconnected` before the phone ever speaks.
    let dead_port = UdpSocket::bind((LO, 0))
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (answer, _phone, runner) = phone_advertising(&qr, vec![(LO, dead_port)]).await;
    sender.submit(answer).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    // The phone stays silent meanwhile, as a backgrounded browser does.
    tokio::time::sleep(Duration::from_secs(2)).await;
    tokio::spawn(runner.run());
    assert!(matches!(
        next(&mut host).await,
        HostEvent::AwaitingApproval { .. }
    ));
}

#[tokio::test]
async fn checks_that_arrive_before_the_answer_are_not_lost() {
    let mut pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    // A STUN server that never replies: the wait reads the socket, as it does in production.
    let stun = UdpSocket::bind((LO, 0)).await.unwrap();
    pending.set_stun_target_for_test(stun.local_addr().unwrap());
    let qr = pending.qr_url().to_string();
    let sender = pending.answer_sender();
    let waiter = tokio::spawn(pending.wait_for_answer());

    // The phone starts checking as soon as it has the offer, long before the desktop has its
    // answer, then goes quiet until the desktop speaks.
    let (answer, _phone, runner) = phone_from_qr(&qr).await;
    let muted = runner.muted.clone();
    tokio::spawn(runner.run());
    tokio::time::sleep(Duration::from_millis(500)).await;
    muted.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!waiter.is_finished());

    sender.submit(answer).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    assert!(matches!(
        next(&mut host).await,
        HostEvent::AwaitingApproval { .. }
    ));
    assert_eq!(host.link_stage(), LinkStage::Securing);
}

#[tokio::test]
async fn link_stage_starts_at_searching() {
    let pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    let sender = pending.answer_sender();
    let qr = pending.qr_url().to_string();
    let waiter = tokio::spawn(pending.wait_for_answer());
    let (answer, _phone, _runner) = phone_from_qr(&qr).await;
    sender.submit(answer).unwrap();
    let host = waiter.await.unwrap().unwrap();
    // Nothing heard from the (never started) phone yet.
    assert_eq!(host.link_stage(), LinkStage::Searching);
}

#[tokio::test]
async fn metrics_become_available_with_nonzero_rtt_after_connect() {
    let mut pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    pending.set_stats_interval_for_test(Duration::from_millis(200));
    let qr = pending.qr_url().to_string();
    let sender = pending.answer_sender();
    let waiter = tokio::spawn(pending.wait_for_answer());

    let (answer, mut phone, runner) = phone_from_qr(&qr).await;
    let runner_task = tokio::spawn(runner.run());
    sender.submit(answer).unwrap();
    let mut host = waiter.await.unwrap().unwrap();

    assert_eq!(
        next(&mut host).await,
        HostEvent::AwaitingApproval {
            sas_code: phone.sas
        }
    );
    host.approve();
    phone.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    let metrics = loop {
        if let Some(m) = host.metrics() {
            if m.rtt.is_some_and(|d| !d.is_zero()) && m.bytes_rx > 0 && m.bytes_tx > 0 {
                break m;
            }
        }
        assert!(
            Instant::now() < deadline,
            "metrics did not populate with nonzero RTT and bytes: {:?}",
            host.metrics()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(metrics.is_lan, Some(true));
    assert_eq!(metrics.peer.map(|p| p.ip()), Some(LO.into()));
    assert_eq!(metrics.reconnects, 0);

    runner_task.abort();
    host.shutdown();
    assert!(matches!(next(&mut host).await, HostEvent::Disconnected(_)));
}

#[tokio::test]
async fn fixed_udp_port_is_bound_and_advertised_and_still_pairs() {
    // A free port, released for the host to take.
    let port = UdpSocket::bind((LO, 0))
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let net = NetOptions {
        udp_port: port,
        map_port: true, // never asked on loopback
        worker: None,
    };
    let pending = PendingHost::start_with(LO, vec![LO], Duration::from_secs(30), net.clone())
        .await
        .unwrap();
    let qr = pending.qr_url().to_string();
    assert_eq!(pending_udp_port_from_qr(&qr), port);
    let net_info = pending.net_info();
    assert_eq!(
        (net_info.lan_ip, net_info.udp_port, net_info.fixed),
        (LO, port, true)
    );
    assert_eq!((net_info.public, net_info.forwarded_by), (None, None));

    // A second share on the same fixed port says so plainly.
    match PendingHost::start_with(LO, vec![LO], Duration::from_secs(30), net).await {
        Err(RemoteError::PortInUse(p)) => assert_eq!(p, port),
        Err(e) => panic!("expected PortInUse, got {e}"),
        Ok(_) => panic!("expected PortInUse, got a second host"),
    }

    let sender = pending.answer_sender();
    let waiter = tokio::spawn(pending.wait_for_answer());
    let (answer, _phone, runner) = phone_from_qr(&qr).await;
    sender.submit(answer).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    assert_eq!(host.net_info(), net_info);
    tokio::spawn(runner.run());
    assert!(matches!(
        next(&mut host).await,
        HostEvent::AwaitingApproval { .. }
    ));
}

/// A stand-in for the worker Worker: each WebSocket that connects is reported by its path and
/// sent whatever bodies are queued for that path; each body posted is reported with its path.
struct FakeWorker {
    url: String,
    posts: mpsc::UnboundedReceiver<(String, String)>,
    paths: mpsc::UnboundedReceiver<String>,
    bodies: mpsc::UnboundedSender<(String, String)>,
}

#[allow(clippy::result_large_err)] // The handshake callback's error type is tungstenite's.
async fn fake_worker() -> FakeWorker {
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
    let listener = tokio::net::TcpListener::bind((LO, 0)).await.unwrap();
    let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let (path_tx, paths) = mpsc::unbounded_channel();
    let (post_tx, posts) = mpsc::unbounded_channel();
    let (bodies, mut body_rx) = mpsc::unbounded_channel::<(String, String)>();
    tokio::spawn(async move {
        let mut sockets = Vec::new();
        loop {
            tokio::select! {
                Ok((mut stream, _)) = listener.accept() => {
                    let mut buf = vec![0u8; 2048];
                    let n = stream.peek(&mut buf).await.unwrap();
                    if buf[..n].starts_with(b"POST ") {
                        use tokio::io::{AsyncReadExt, AsyncWriteExt};
                        let n = stream.read(&mut buf).await.unwrap();
                        let text = String::from_utf8(buf[..n].to_vec()).unwrap();
                        let path = text.split(' ').nth(1).unwrap().to_string();
                        let body = text.split("\r\n\r\n").nth(1).unwrap().to_string();
                        stream.write_all(b"HTTP/1.1 202 Accepted\r\n\r\n").await.unwrap();
                        let _ = post_tx.send((path, body));
                        continue;
                    }
                    let mut path = String::new();
                    let ws = tokio_tungstenite::accept_hdr_async(stream, |req: &Request, resp: Response| {
                        path = req.uri().path().to_string();
                        Ok(resp)
                    })
                    .await
                    .unwrap();
                    let _ = path_tx.send(path.clone());
                    sockets.push((path, ws));
                }
                Some((path, body)) = body_rx.recv() => {
                    for (p, ws) in &mut sockets {
                        if *p == path {
                            let _ = ws.send(tokio_tungstenite::tungstenite::Message::text(body.clone())).await;
                        }
                    }
                }
            }
        }
    });
    FakeWorker {
        url,
        posts,
        paths,
        bodies,
    }
}

fn sealed(token: &[u8; 16], answer: &AnswerPayload) -> (String, String) {
    let ch = worker::Channel::new(token);
    let body = ch.seal(answer, worker::now_ms(), [9; 12]).unwrap();
    (format!("/m/{}", ch.id), body)
}

/// Waits until the host has opened the worker channel of every one of `tokens`.
async fn worker_listening(wk: &mut FakeWorker, tokens: &[[u8; 16]]) {
    let mut want: Vec<String> = tokens
        .iter()
        .map(|t| format!("/m/{}", worker::Channel::new(t).id))
        .collect();
    while !want.is_empty() {
        let p = tokio::time::timeout(STEP, wk.paths.recv())
            .await
            .expect("host opens the worker channel")
            .expect("fake worker open");
        want.retain(|w| *w != p);
    }
}

fn token_bytes(hex: &str) -> [u8; 16] {
    let mut t = [0u8; 16];
    for (i, b) in t.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap();
    }
    t
}

#[tokio::test]
async fn worker_answer_pairs_without_paste_or_pair_link() {
    let mut wk = fake_worker().await;
    let net = NetOptions {
        worker: Some(wk.url.clone()),
        ..NetOptions::default()
    };
    let pending = PendingHost::start_with(LO, vec![LO], Duration::from_secs(30), net)
        .await
        .unwrap();
    let qr = pending.qr_url().to_string();
    let offer = OfferPayload::unpack(qr.strip_prefix(QR_BASE_URL).unwrap()).unwrap();
    assert_eq!(offer.worker.as_deref(), Some(wk.url.as_str()));
    let waiter = tokio::spawn(pending.wait_for_answer());

    let (answer, phone, runner) = phone_from_qr(&qr).await;
    tokio::spawn(runner.run());
    let (channel, body) = sealed(&offer.session_token, &answer);
    let path = tokio::time::timeout(STEP, wk.paths.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(path, channel);
    // Not a sealed answer: dropped without ending the wait.
    wk.bodies.send((path.clone(), "garbage".into())).unwrap();
    wk.bodies.send((path, body)).unwrap();
    let mut host = tokio::time::timeout(STEP, waiter)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        next(&mut host).await,
        HostEvent::AwaitingApproval {
            sas_code: phone.sas
        }
    );
}

#[tokio::test]
async fn approved_phone_reconnects_through_the_worker_only_with_its_pinned_cert() {
    let mut wk = fake_worker().await;
    let net = NetOptions {
        worker: Some(wk.url.clone()),
        ..NetOptions::default()
    };
    let pending = PendingHost::start_with(LO, vec![LO], Duration::from_secs(30), net)
        .await
        .unwrap();
    let qr = pending.qr_url().to_string();
    let sender = pending.answer_sender();
    let waiter = tokio::spawn(pending.wait_for_answer());

    let provider = str0m::crypto::from_feature_flags();
    let phone_cert = provider.dtls_provider.generate_certificate().unwrap();
    let (answer1, mut phone1, runner1) =
        phone_with_cert(&qr, vec![], Some(phone_cert.clone())).await;
    sender.submit(answer1).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    tokio::spawn(runner1.run());
    assert!(matches!(
        next(&mut host).await,
        HostEvent::AwaitingApproval { .. }
    ));
    host.approve();
    let token1 = token_bytes(&host.enable_reconnect());
    let channel1 = format!("/m/{}", worker::Channel::new(&token1).id);
    // The pairing channel's socket is closed; the reconnect one opens.
    loop {
        let p = tokio::time::timeout(STEP, wk.paths.recv())
            .await
            .unwrap()
            .unwrap();
        if p == channel1 {
            break;
        }
    }

    // The link is fully up once a message gets through; only then is a close a drop.
    phone1.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );
    phone1.ctl.send(PhoneCtl::Close).unwrap();
    assert_eq!(next(&mut host).await, HostEvent::Reconnecting);

    // Another phone that somehow learned the token still cannot take over.
    let (attacker, _, _) = phone_from_qr(&qr).await;
    wk.bodies.send(sealed(&token1, &attacker)).unwrap();

    let (answer2, mut phone2, runner2) =
        phone_with_cert(&qr, vec![], Some(phone_cert.clone())).await;
    wk.bodies.send(sealed(&token1, &answer2)).unwrap();
    tokio::spawn(runner2.run());
    assert!(matches!(
        next(&mut host).await,
        HostEvent::Reconnected { .. }
    ));
    phone2.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );
}

/// A STUN server that always sees the host at `addr`.
async fn stun_seeing(addr: Arc<std::sync::Mutex<SocketAddrV4>>) -> SocketAddr {
    let socket = UdpSocket::bind((LO, 0)).await.unwrap();
    let at = socket.local_addr().unwrap();
    tokio::spawn(async move {
        let mut buf = [0u8; 64];
        while let Ok((n, from)) = socket.recv_from(&mut buf).await {
            assert_eq!(n, 20);
            let seen = *addr.lock().unwrap();
            let mut out = vec![0x01, 0x01, 0, 12];
            out.extend_from_slice(&buf[4..20]);
            out.extend_from_slice(&[0x00, 0x01, 0, 8, 0, 1]);
            out.extend_from_slice(&seen.port().to_be_bytes());
            out.extend_from_slice(&seen.ip().octets());
            let _ = socket.send_to(&out, from).await;
        }
    });
    at
}

/// The phone changed network and the computer's public address is no longer the QR's: the phone's
/// answer is replied to with the address the computer has now, and the phone reconnects.
#[tokio::test]
async fn a_reconnecting_phone_is_told_the_computers_new_public_address() {
    let mut wk = fake_worker().await;
    let net = NetOptions {
        worker: Some(wk.url.clone()),
        ..NetOptions::default()
    };
    let mut pending = PendingHost::start_with(LO, vec![LO], Duration::from_secs(30), net)
        .await
        .unwrap();
    let old = SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 7), 41000);
    let new = SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 9), 42000);
    let seen = Arc::new(std::sync::Mutex::new(old));
    pending.set_stun_target_for_test(stun_seeing(seen.clone()).await);
    let qr = pending.qr_url().to_string();
    let sender = pending.answer_sender();
    let waiter = tokio::spawn(pending.wait_for_answer());

    let provider = str0m::crypto::from_feature_flags();
    let cert = provider.dtls_provider.generate_certificate().unwrap();
    let (answer1, mut phone1, runner1) = phone_with_cert(&qr, vec![], Some(cert.clone())).await;
    sender.submit(answer1).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    tokio::spawn(runner1.run());
    assert!(matches!(
        next(&mut host).await,
        HostEvent::AwaitingApproval { .. }
    ));
    host.approve();
    let token = token_bytes(&host.enable_reconnect());
    worker_listening(&mut wk, &[token]).await;
    phone1.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );
    phone1.ctl.send(PhoneCtl::Close).unwrap();
    assert_eq!(next(&mut host).await, HostEvent::Reconnecting);

    *seen.lock().unwrap() = new;
    let (answer2, _phone2, runner2) = phone_with_cert(&qr, vec![], Some(cert)).await;
    wk.bodies.send(sealed(&token, &answer2)).unwrap();

    let ch = worker::Channel::new(&token);
    let told = tokio::time::timeout(STEP, async {
        loop {
            let (path, body) = wk.posts.recv().await.unwrap();
            assert_eq!(path, format!("/m/{}", ch.reply_id));
            let addrs = ch.open_addrs(&body, worker::now_ms()).unwrap();
            if addrs.contains(&new) {
                return addrs;
            }
        }
    })
    .await
    .expect("the new address reaches the phone");
    assert!(!told.contains(&old), "the stale address is gone: {told:?}");

    tokio::spawn(runner2.run());
    assert!(matches!(
        next(&mut host).await,
        HostEvent::Reconnected { .. }
    ));
}

#[tokio::test]
async fn resumed_host_accepts_direct_dial_back_and_rotates_token() {
    let pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    let sender = pending.answer_sender();
    let qr = pending.qr_url().to_string();
    let waiter = tokio::spawn(pending.wait_for_answer());

    let provider = str0m::crypto::from_feature_flags();
    let phone_cert = provider.dtls_provider.generate_certificate().unwrap();
    let (answer1, mut phone1, runner1) =
        phone_with_cert(&qr, vec![], Some(phone_cert.clone())).await;
    let saved_creds = IceCreds {
        ufrag: answer1.ufrag.clone(),
        pass: answer1.pwd.clone(),
    };
    sender.submit(answer1).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    let runner1_task = tokio::spawn(runner1.run());
    assert_eq!(
        next(&mut host).await,
        HostEvent::AwaitingApproval {
            sas_code: phone1.sas
        }
    );
    host.approve();
    let token1 = host.enable_reconnect();
    let saved = host.pairing().expect("pairing snapshot");
    assert_eq!(saved.current_token, token1);
    assert_eq!(saved.previous_token, None);
    phone1.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );

    // Close the desktop without a phone disconnect: the pairing stays saved.
    host.shutdown();
    assert!(matches!(next(&mut host).await, HostEvent::Disconnected(_)));
    drop(host);
    runner1_task.abort();
    tokio::time::sleep(Duration::from_millis(50)).await;

    let mut resumed = RemoteHost::resume(LO, vec![LO], NetOptions::default(), saved.clone())
        .await
        .unwrap();
    assert_eq!(resumed.pairing(), Some(saved.clone()));

    // A different DTLS identity with the right credentials is refused.
    let (_, _wrong_phone, wrong_runner) =
        phone_with_opts(&qr, vec![], None, Some(saved_creds.clone())).await;
    let wrong_task = tokio::spawn(wrong_runner.run());
    assert_no_event(&mut resumed).await;
    wrong_task.abort();
    tokio::time::sleep(Duration::from_secs(2)).await;

    // The paired phone dials back without a new answer or approval.
    let (_, mut phone2, runner2) =
        phone_with_opts(&qr, vec![], Some(phone_cert.clone()), Some(saved_creds)).await;
    tokio::spawn(runner2.run());
    let token2 = match next(&mut resumed).await {
        HostEvent::Reconnected { reconnect_token } => reconnect_token,
        other => panic!("expected Reconnected, got {other:?}"),
    };
    assert_ne!(token2, token1);
    let updated = resumed.pairing().expect("updated pairing");
    assert_eq!(updated.current_token, token2);
    assert_eq!(updated.previous_token, Some(token1.clone()));

    resumed.send(&HostMsg::Ping).unwrap();
    let frame = tokio::time::timeout(STEP, phone2.frames.recv())
        .await
        .expect("phone frame")
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<HostMsg>(&frame).unwrap(),
        HostMsg::Ping
    );
    phone2.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut resumed).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );

    resumed.shutdown();
    assert!(matches!(
        next(&mut resumed).await,
        HostEvent::Disconnected(_)
    ));
}

#[tokio::test]
async fn resumed_host_reconnects_through_the_worker() {
    let mut wk = fake_worker().await;
    let net = NetOptions {
        worker: Some(wk.url.clone()),
        ..NetOptions::default()
    };
    let pending = PendingHost::start_with(LO, vec![LO], Duration::from_secs(30), net.clone())
        .await
        .unwrap();
    let qr = pending.qr_url().to_string();
    let sender = pending.answer_sender();
    let waiter = tokio::spawn(pending.wait_for_answer());

    let provider = str0m::crypto::from_feature_flags();
    let phone_cert = provider.dtls_provider.generate_certificate().unwrap();
    let (answer1, mut phone1, runner1) =
        phone_with_cert(&qr, vec![], Some(phone_cert.clone())).await;
    sender.submit(answer1).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    let runner1_task = tokio::spawn(runner1.run());
    assert!(matches!(
        next(&mut host).await,
        HostEvent::AwaitingApproval { .. }
    ));
    host.approve();
    let token1 = host.enable_reconnect();
    let token1_bytes = token_bytes(&token1);
    worker_listening(&mut wk, &[token1_bytes]).await;
    phone1.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut host).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );
    let saved = host.pairing().unwrap();

    host.shutdown();
    assert!(matches!(next(&mut host).await, HostEvent::Disconnected(_)));
    drop(host);
    runner1_task.abort();
    tokio::time::sleep(Duration::from_millis(50)).await;

    let mut resumed = RemoteHost::resume(LO, vec![LO], net, saved).await.unwrap();
    worker_listening(&mut wk, &[token1_bytes]).await;

    // An answer sealed under the right token but from another DTLS identity is ignored.
    let (attacker, _, _) = phone_from_qr(&qr).await;
    wk.bodies.send(sealed(&token1_bytes, &attacker)).unwrap();
    assert_no_event(&mut resumed).await;

    let (answer2, mut phone2, runner2) = phone_with_cert(&qr, vec![], Some(phone_cert)).await;
    wk.bodies.send(sealed(&token1_bytes, &answer2)).unwrap();
    tokio::spawn(runner2.run());
    let token2 = match next(&mut resumed).await {
        HostEvent::Reconnected { reconnect_token } => reconnect_token,
        other => panic!("expected Reconnected, got {other:?}"),
    };
    assert_ne!(token2, token1);
    assert_eq!(resumed.pairing().unwrap().current_token, token2);

    phone2.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut resumed).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );
    resumed.send(&HostMsg::Ping).unwrap();
    let frame = tokio::time::timeout(STEP, phone2.frames.recv())
        .await
        .expect("phone frame")
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<HostMsg>(&frame).unwrap(),
        HostMsg::Ping
    );
    resumed.shutdown();
    assert!(matches!(
        next(&mut resumed).await,
        HostEvent::Disconnected(_)
    ));
}

#[tokio::test]
async fn resumed_host_accepts_previous_token_as_well_as_current() {
    let mut wk = fake_worker().await;
    let net = NetOptions {
        worker: Some(wk.url.clone()),
        ..NetOptions::default()
    };
    let pending = PendingHost::start_with(LO, vec![LO], Duration::from_secs(30), net)
        .await
        .unwrap();
    let qr = pending.qr_url().to_string();
    let sender = pending.answer_sender();
    let waiter = tokio::spawn(pending.wait_for_answer());

    let provider = str0m::crypto::from_feature_flags();
    let phone_cert = provider.dtls_provider.generate_certificate().unwrap();
    let (answer1, _phone1, runner1) = phone_with_cert(&qr, vec![], Some(phone_cert.clone())).await;
    sender.submit(answer1).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    let runner1_task = tokio::spawn(runner1.run());
    assert!(matches!(
        next(&mut host).await,
        HostEvent::AwaitingApproval { .. }
    ));
    host.approve();
    let token1 = host.enable_reconnect();
    let token1_bytes = token_bytes(&token1);
    worker_listening(&mut wk, &[token1_bytes]).await;

    // One reconnect rotates the token and keeps the previous one until the phone confirms.
    let (answer2, _phone2, runner2) = phone_with_cert(&qr, vec![], Some(phone_cert.clone())).await;
    wk.bodies.send(sealed(&token1_bytes, &answer2)).unwrap();
    let runner2_task = tokio::spawn(runner2.run());
    let token2 = match next(&mut host).await {
        HostEvent::Reconnected { reconnect_token } => reconnect_token,
        other => panic!("expected Reconnected, got {other:?}"),
    };
    assert_ne!(token2, token1);
    let token2_bytes = token_bytes(&token2);
    let saved = host.pairing().expect("pairing snapshot");
    assert_eq!(saved.current_token, token2);
    assert_eq!(saved.previous_token.as_deref(), Some(token1.as_str()));

    host.shutdown();
    assert!(matches!(next(&mut host).await, HostEvent::Disconnected(_)));
    drop(host);
    runner1_task.abort();
    runner2_task.abort();
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Resume with the previous token still accepted.
    let mut wk_prev = fake_worker().await;
    let net_prev = NetOptions {
        worker: Some(wk_prev.url.clone()),
        ..NetOptions::default()
    };
    let mut resumed_prev = RemoteHost::resume(LO, vec![LO], net_prev, saved.clone())
        .await
        .unwrap();
    worker_listening(&mut wk_prev, &[token2_bytes, token1_bytes]).await;
    let (answer3, _phone3, runner3) = phone_with_cert(&qr, vec![], Some(phone_cert.clone())).await;
    wk_prev
        .bodies
        .send(sealed(&token1_bytes, &answer3))
        .unwrap();
    let runner3_task = tokio::spawn(runner3.run());
    let token3 = match next(&mut resumed_prev).await {
        HostEvent::Reconnected { reconnect_token } => reconnect_token,
        other => panic!("expected Reconnected with previous token, got {other:?}"),
    };
    // The current token was never confirmed by the phone, so rotating keeps it.
    assert_eq!(token3, token2);
    resumed_prev.shutdown();
    assert!(matches!(
        next(&mut resumed_prev).await,
        HostEvent::Disconnected(_)
    ));
    drop(resumed_prev);
    runner3_task.abort();
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Resume again and reconnect with the saved current token.
    let mut wk_cur = fake_worker().await;
    let net_cur = NetOptions {
        worker: Some(wk_cur.url.clone()),
        ..NetOptions::default()
    };
    let mut resumed_cur = RemoteHost::resume(LO, vec![LO], net_cur, saved)
        .await
        .unwrap();
    worker_listening(&mut wk_cur, &[token2_bytes, token1_bytes]).await;
    let (answer4, mut phone4, runner4) = phone_with_cert(&qr, vec![], Some(phone_cert)).await;
    wk_cur.bodies.send(sealed(&token2_bytes, &answer4)).unwrap();
    tokio::spawn(runner4.run());
    let token4 = match next(&mut resumed_cur).await {
        HostEvent::Reconnected { reconnect_token } => reconnect_token,
        other => panic!("expected Reconnected with current token, got {other:?}"),
    };
    assert_eq!(token4, token2);
    phone4.send(&ClientMsg::Ping);
    assert_eq!(
        next(&mut resumed_cur).await,
        HostEvent::ClientMessage(ClientMsg::Ping)
    );
    resumed_cur.shutdown();
    assert!(matches!(
        next(&mut resumed_cur).await,
        HostEvent::Disconnected(_)
    ));
}
#[tokio::test]
async fn cards_and_image_messages_round_trip_over_the_loopback_link() {
    let pending = PendingHost::start(LO, vec![LO], Duration::from_secs(30))
        .await
        .unwrap();
    let sender = pending.answer_sender();
    let qr = pending.qr_url().to_string();
    let waiter = tokio::spawn(pending.wait_for_answer());
    let (answer, mut phone, runner) = phone_from_qr(&qr).await;
    sender.submit(answer).unwrap();
    let mut host = waiter.await.unwrap().unwrap();
    tokio::spawn(runner.run());
    assert!(matches!(
        next(&mut host).await,
        HostEvent::AwaitingApproval { .. }
    ));
    host.approve();

    let card = RemoteCard {
        prompt_id: "u1".into(),
        end_seq: 2,
        checks: vec![],
        checks_off: false,
        files: vec![],
        files_more: 0,
        added: 0,
        removed: 0,
        picture: Some("i2".into()),
        picture_before: Some("i1".into()),
    };
    let msg = RemoteMessage {
        id: "u1".into(),
        seq: 1,
        role: RemoteRole::User,
        text: "look".into(),
        body: None,
        images: vec!["i3".into()],
        thinking: None,
        tool_name: None,
        tool_use_id: None,
        tool_payload: None,
        is_error: false,
        created_at: 1,
        sender_handle: None,
        starts_turn: false,
    };
    let snapshot = HostMsg::SessionSnapshot {
        id: "s".into(),
        kind: SessionKind::Single,
        messages: vec![msg],
        cards: vec![card],
        stale_before: None,
        files_before: None,
        live_text: None,
        live_thinking: None,
        pending_permissions: vec![],
        team_messages: vec![],
        member_snapshots: vec![],
        broadcast_paused: None,
        has_older: false,
        team_has_older: false,
        auto_mode: false,
        provider: None,
    };
    host.send(&snapshot).unwrap();
    let frame = recv_frame(&mut phone).await;
    assert_eq!(serde_json::from_slice::<HostMsg>(&frame).unwrap(), snapshot);

    let ask = ClientMsg::LoadImage {
        image_id: "i2".into(),
        full: true,
    };
    phone.send(&ask);
    assert_eq!(next(&mut host).await, HostEvent::ClientMessage(ask));
    let image = HostMsg::Image {
        image_id: "i2".into(),
        full: true,
        width: 2,
        height: 1,
        mime: "image/png".into(),
        data: "AAAA".into(),
    };
    host.send(&image).unwrap();
    let frame = recv_frame(&mut phone).await;
    assert_eq!(serde_json::from_slice::<HostMsg>(&frame).unwrap(), image);
    let failed = HostMsg::ImageFailed {
        image_id: "nope".into(),
        full: true,
    };
    host.send(&failed).unwrap();
    let frame = recv_frame(&mut phone).await;
    assert_eq!(serde_json::from_slice::<HostMsg>(&frame).unwrap(), failed);
    host.shutdown();
}
