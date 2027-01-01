//! The Remote Relay modal: start sharing, pair by QR (or a pasted answer), confirm the code.

use std::time::{Duration, Instant};

use egui::RichText;
use xade_remote::{format_sas_code, AnswerPayload, LinkMetrics, LinkStage};

use super::relay::{Deps, Seed, SeedMulti, SeedSession};
use super::{Ctl, Failure, Phase};
use crate::app::App;
use crate::settings::theme;
use crate::ui::controls;

fn deps(app: &App) -> Deps {
    Deps {
        reader: app.reader.clone(),
        writer: app.writer.clone(),
        cmd_tx: app.cmd_tx.clone(),
        rewind: app.rewind_store.clone(),
        snapshots: app.media.snapshot_pixels(),
    }
}

fn net_options(app: &App) -> xade_remote::NetOptions {
    xade_remote::NetOptions {
        udp_port: app.config.remote_udp_port,
        map_port: app.config.remote_port_mapping,
        worker: app.config.remote_worker_url.clone(),
    }
}

fn pairing_path(app: &App) -> Option<std::path::PathBuf> {
    app.settings_path().map(|p| super::pairing::file_in_dir(&p))
}

/// Dark modules of a QR code, row by row.
pub struct QrMatrix {
    width: usize,
    dark: Vec<bool>,
}

fn qr_matrix(url: &str) -> Option<QrMatrix> {
    let code = qrcode::QrCode::new(url.as_bytes()).ok()?;
    Some(QrMatrix {
        width: code.width(),
        dark: code
            .to_colors()
            .into_iter()
            .map(|c| c == qrcode::Color::Dark)
            .collect(),
    })
}

/// Black on white whatever the theme: cameras scan that, dark mode included.
fn paint_qr(ui: &mut egui::Ui, m: &QrMatrix, side: f32) {
    const QUIET: usize = 4;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, theme::QR_LIGHT);
    let cells = (m.width + 2 * QUIET) as f32;
    let cell = (side / cells).floor().max(1.0);
    let used = cell * cells;
    let origin = rect.min + egui::vec2((side - used) / 2.0, (side - used) / 2.0);
    for (i, dark) in m.dark.iter().enumerate() {
        if !*dark {
            continue;
        }
        let (x, y) = ((i % m.width + QUIET) as f32, (i / m.width + QUIET) as f32);
        let min = origin + egui::vec2(x * cell, y * cell);
        painter.rect_filled(
            egui::Rect::from_min_size(min, egui::vec2(cell, cell)),
            0.0,
            theme::QR_DARK,
        );
    }
}

/// What the phone's page offers to copy: the bare payload, or the `ans=` part of its link.
fn parse_answer(text: &str) -> Option<AnswerPayload> {
    // A wrapped or hand-split paste may carry line breaks or spaces: the token has none.
    let joined: String = text.split_whitespace().collect();
    let t = joined.as_str();
    let t = t.rsplit_once("ans=").map_or(t, |(_, a)| a);
    AnswerPayload::unpack(t.split('&').next().unwrap_or(t)).ok()
}

/// The sessions open right now, so the relay starts knowing them.
fn seed(app: &App) -> Seed {
    let one = |id, vm: &crate::app::SessionVm| SeedSession {
        id,
        workspace_id: vm.session.workspace_id,
        status: vm.status.clone(),
        auto_mode: vm.session.auto_mode,
        provider: vm.session.provider_id,
        running_checks: vm.background_checks.clone(),
        pending: vm
            .pending_permission
            .as_ref()
            // A question is answered here, not from the phone.
            .filter(|p| p.question.is_none())
            .map(|p| xade_remote::RemotePermission {
                request_id: p.request_id.clone(),
                session_id: id.0.to_string(),
                tool_name: p.tool_name.clone(),
                summary: crate::chat::rich::tool_card::summary(&p.tool_name, &p.input_json),
            }),
    };
    let singles = app
        .sessions
        .iter()
        .filter(|(_, vm)| vm.session.multi_session_id.is_none())
        .map(|(id, vm)| one(*id, vm))
        .collect();
    let multis = app
        .multi_sessions
        .iter()
        .map(|(mid, m)| SeedMulti {
            id: *mid,
            workspace_id: m.multi.workspace_id,
            members: m
                .member_ids
                .iter()
                .filter_map(|sid| {
                    let vm = app.sessions.get(sid)?;
                    Some((one(*sid, vm), vm.session.agent_handle.clone()?))
                })
                .collect(),
        })
        .collect();
    Seed { singles, multis }
}

pub fn start(app: &mut App, ctx: &egui::Context) {
    let deps = deps(app);
    let seed = seed(app);
    let rt = app.rt.clone();
    let net = net_options(app);
    let settings = app.settings_path();
    let pairing_path = pairing_path(app);
    let voice = app.voice.link();
    app.remote
        .start(&rt, ctx, deps, seed, net, settings, pairing_path, voice);
    app.remote.sync_launch(app);
}

/// Resumes listening for the paired phone saved from an earlier run, if any.
pub fn resume_if_saved(app: &mut App, ctx: &egui::Context) {
    let deps = deps(app);
    let seed = seed(app);
    let rt = app.rt.clone();
    let net = net_options(app);
    let settings = app.settings_path();
    let pairing_path = pairing_path(app);
    let voice = app.voice.link();
    app.remote
        .resume(&rt, ctx, deps, seed, net, settings, pairing_path, voice);
    app.remote.sync_launch(app);
}

enum Action {
    Start,
    Stop,
    Ctl(Ctl),
}

/// Longest the "New code" spinner shows; past it the dialog falls back to whatever the phase shows.
const REGENERATE_SPIN: Duration = Duration::from_secs(15);

/// Draws the modal while `app.remote.open`; Close, Esc or a click outside only hides it.
pub fn show(app: &mut App, ctx: &egui::Context) {
    app.remote.sync_launch(app);
    let phase = app.remote.phase();
    // The code must never go unseen: the pairing waits on the user's answer to it.
    let awaiting = matches!(phase, Phase::Awaiting { .. });
    if awaiting && !app.remote.was_awaiting {
        app.remote.open = true;
    }
    app.remote.was_awaiting = awaiting;
    if !app.remote.open {
        return;
    }
    let t = &crate::i18n::t().windows;
    // "New code" shows a spinner until a different link arrives, the phase moves on, or it gives up.
    let regenerating = match (&phase, &app.remote.regenerating) {
        (Phase::Waiting { qr_url, .. }, Some((old, since))) => {
            old == qr_url && since.elapsed() < REGENERATE_SPIN
        }
        _ => false,
    };
    if !regenerating {
        app.remote.regenerating = None;
    }
    if let Phase::Waiting { qr_url, .. } = &phase {
        if app.remote.qr.as_ref().is_none_or(|(u, _)| u != qr_url) {
            app.remote.qr = qr_matrix(qr_url).map(|m| (qr_url.clone(), m));
        }
        // The countdown moves.
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    }
    let mut action = None;
    let mut close = false;
    let resp = crate::ui::modal(ctx, egui::Id::unique("remote_relay")).show(ctx, |ui| {
        let width = if matches!(phase, Phase::Connected { .. }) {
            520.0
        } else {
            440.0
        };
        ui.set_width(width);
        close = crate::ui::modal_header(ui, theme::title(icons_title(t.remote_title), 20.0));
        ui.add_space(8.0);
        match &phase {
            Phase::Idle => {
                super::how::paint_link(ui);
                ui.add_space(8.0);
                super::how::steps(ui, t.remote_how);
                ui.add_space(4.0);
                ui.label(
                    RichText::new(t.remote_idle_note)
                        .small()
                        .color(theme::text_muted()),
                );
                ui.add_space(12.0);
                ui.vertical_centered(|ui| {
                    if ui.add(controls::primary_button(t.remote_start)).clicked() {
                        action = Some(Action::Start);
                    }
                });
            }
            Phase::Starting => {
                ui.label(RichText::new(t.remote_starting).color(theme::text_muted()));
            }
            Phase::Connecting {
                since,
                deadline,
                stage,
            } => {
                ctx.request_repaint_after(std::time::Duration::from_millis(500));
                if connecting(ui, t, *since, *deadline, *stage) {
                    action = Some(Action::Stop);
                }
            }
            Phase::Waiting {
                qr_url,
                expires_at,
                paste_until,
                net,
            } => {
                let now = std::time::Instant::now();
                let qr_live = now < *expires_at;
                if regenerating {
                    ui.label(RichText::new(t.remote_scan).color(theme::text_muted()));
                    ui.add_space(8.0);
                    ui.vertical_centered(|ui| {
                        // Same footprint as the QR, so the dialog does not jump.
                        ui.allocate_ui(egui::vec2(232.0, 232.0), |ui| {
                            ui.set_min_size(egui::vec2(232.0, 232.0));
                            ui.centered_and_justified(|ui| {
                                ui.vertical_centered(|ui| {
                                    ui.add_space(96.0);
                                    crate::ui::spinner(ui, 24.0);
                                    ui.add_space(8.0);
                                    ui.label(
                                        RichText::new(t.remote_regenerating)
                                            .color(theme::text_muted()),
                                    );
                                });
                            });
                        });
                    });
                } else if qr_live {
                    // Past its TTL the QR's link no longer works: hide it, but keep the paste field.
                    ui.label(RichText::new(t.remote_scan).color(theme::text_muted()));
                    ui.add_space(8.0);
                    ui.vertical_centered(|ui| {
                        if let Some((_, m)) = &app.remote.qr {
                            paint_qr(ui, m, 232.0);
                        }
                    });
                }
                let status = if qr_live {
                    (t.remote_expires)(expires_at.saturating_duration_since(now).as_secs())
                } else {
                    (t.remote_paste_expires)(paste_until.saturating_duration_since(now).as_secs())
                };
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(status).color(theme::text_muted()));
                    if ui
                        .add_enabled(!regenerating, egui::Button::new(t.remote_regenerate))
                        .clicked()
                    {
                        app.remote.regenerating = Some((qr_url.clone(), Instant::now()));
                        action = Some(Action::Ctl(Ctl::Regenerate));
                    }
                });
                let (local, reach) = net_lines(t, net);
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("{}: {local}", t.remote_metric_computer))
                        .small()
                        .monospace()
                        .color(theme::text_muted()),
                );
                ui.label(RichText::new(reach).small().color(theme::text_muted()));
                ui.add_space(8.0);
                ui.separator();
                ui.label(RichText::new(t.remote_manual_label).color(theme::text_muted()));
                ui.add_space(4.0);
                // The answer is a long single token: a wide, few-rows field shows enough of it.
                let edit = egui::TextEdit::multiline(&mut app.remote.manual)
                    .desired_width(ui.available_width())
                    .desired_rows(4)
                    .font(egui::TextStyle::Monospace);
                if ui.add(edit).changed() {
                    app.remote.manual_invalid = false;
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if app.remote.manual_invalid {
                        ui.label(RichText::new(t.remote_manual_invalid).color(theme::danger()));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(controls::primary_button(t.remote_manual_pair))
                            .clicked()
                        {
                            match parse_answer(&app.remote.manual) {
                                Some(a) => action = Some(Action::Ctl(Ctl::Manual(a))),
                                None => app.remote.manual_invalid = true,
                            }
                        }
                    });
                });
                ui.add_space(12.0);
                ui.vertical_centered(|ui| {
                    if ui.button(t.remote_stop).clicked() {
                        action = Some(Action::Stop);
                    }
                });
            }
            Phase::Awaiting { code } => {
                ui.label(theme::title(t.remote_confirm_title, 16.0));
                ui.add_space(8.0);
                let spaced: Vec<String> = format_sas_code(*code)
                    .chars()
                    .map(|c| c.to_string())
                    .collect();
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(spaced.join(" "))
                            .size(44.0)
                            .monospace()
                            .strong()
                            .color(theme::accent()),
                    );
                });
                ui.add_space(8.0);
                ui.label(RichText::new(t.remote_confirm_note).color(theme::warn()));
                ui.add_space(12.0);
                crate::ui::modal_actions(ui, |ui| {
                    if ui.add(controls::primary_button(t.remote_allow)).clicked() {
                        action = Some(Action::Ctl(Ctl::Approve));
                    }
                    if ui.button(t.remote_reject).clicked() {
                        action = Some(Action::Ctl(Ctl::Reject));
                    }
                });
            }
            Phase::Connected {
                since,
                sessions,
                code,
                metrics,
                net,
            } => {
                ctx.request_repaint_after(Duration::from_secs(1));
                if connected(ui, t, *since, *sessions, *code, *metrics, net) {
                    action = Some(Action::Stop);
                }
            }
            Phase::Reconnecting => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("\u{25CF}").color(theme::warn()));
                    ui.label(theme::title(t.remote_reconnecting, 16.0));
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(t.remote_reconnecting_note)
                        .small()
                        .color(theme::text_muted()),
                );
                ui.add_space(6.0);
                troubleshoot(ui, t);
                ui.add_space(12.0);
                if ui.button(t.remote_disconnect).clicked() {
                    action = Some(Action::Stop);
                }
            }
            Phase::Disconnected | Phase::Expired | Phase::Failed(_) => {
                let (msg, detail) = match &phase {
                    Phase::Failed(Failure::NoLan) => (t.remote_failed, Some(t.remote_no_lan)),
                    Phase::Failed(Failure::Unreachable) => {
                        (t.remote_failed, Some(t.remote_unreachable))
                    }
                    Phase::Failed(Failure::Other(e)) => (t.remote_failed, Some(e.as_str())),
                    Phase::Disconnected => (t.remote_phone_disconnected, None),
                    _ => (t.remote_expired, None),
                };
                ui.label(RichText::new(msg).color(theme::danger()));
                if let Some(d) = detail {
                    ui.label(RichText::new(d).small().color(theme::text_muted()));
                }
                if matches!(phase, Phase::Disconnected) {
                    ui.add_space(6.0);
                    troubleshoot(ui, t);
                }
                ui.add_space(12.0);
                if ui
                    .add(controls::primary_button(t.remote_try_again))
                    .clicked()
                {
                    action = Some(Action::Start);
                }
            }
        }
        // How the link is protected, at the foot of every state.
        ui.add_space(14.0);
        ui.separator();
        ui.vertical_centered(|ui| {
            // One label, so the icon and text center together.
            let mut job = egui::text::LayoutJob::default();
            let style = ui.style().clone();
            RichText::new(format!("{} ", crate::ui::icons::SECURE))
                .color(theme::ok())
                .append_to(
                    &mut job,
                    &style,
                    egui::FontSelection::Default,
                    egui::Align::Center,
                );
            RichText::new(t.remote_encrypted)
                .small()
                .color(theme::text_muted())
                .append_to(
                    &mut job,
                    &style,
                    egui::FontSelection::Default,
                    egui::Align::Center,
                );
            ui.label(job);
        });
    });
    match action {
        Some(Action::Start) => start(app, ctx),
        Some(Action::Stop) => app.remote.stop(),
        Some(Action::Ctl(c)) => app.remote.send(c),
        None => {}
    }
    if close || resp.should_close() {
        app.remote.open = false;
    }
}

/// The Connecting body: how far the link has come, the time left, the "bring the browser back"
/// callout while the phone is silent, and Stop. Returns whether Stop was clicked.
fn connecting(
    ui: &mut egui::Ui,
    t: &crate::i18n::windows::Strings,
    since: std::time::Instant,
    deadline: std::time::Instant,
    stage: LinkStage,
) -> bool {
    let now = std::time::Instant::now();
    ui.label(RichText::new(t.remote_connecting).color(theme::text_muted()));
    ui.add_space(8.0);
    // The answer is in hand; then the phone's checks arrive; then the encrypted link forms.
    let steps = [
        (t.remote_step_answer, true, false),
        (
            t.remote_step_reach,
            stage >= LinkStage::PhoneReached,
            stage == LinkStage::Searching,
        ),
        (t.remote_step_secure, false, stage == LinkStage::Securing),
    ];
    for (label, done, active) in steps {
        ui.horizontal(|ui| {
            ui.add_sized([18.0, 18.0], |ui: &mut egui::Ui| {
                if done {
                    ui.label(RichText::new(crate::ui::icons::APPROVE).color(theme::ok()))
                } else if active {
                    crate::ui::spinner(ui, 12.0)
                } else {
                    ui.label(RichText::new("·").color(theme::text_muted()))
                }
            });
            let color = if done || active {
                theme::text()
            } else {
                theme::text_muted()
            };
            ui.label(RichText::new(label).color(color));
        });
    }
    ui.add_space(6.0);
    ui.label(
        RichText::new((t.remote_connecting_time)(
            now.saturating_duration_since(since).as_secs(),
            deadline.saturating_duration_since(now).as_secs(),
        ))
        .small()
        .color(theme::text_muted()),
    );
    // Until the phone is heard from, its browser is most likely in the background: make that
    // impossible to miss.
    if stage == LinkStage::Searching {
        ui.add_space(8.0);
        egui::Frame::new()
            .fill(theme::warn_bg())
            .stroke(egui::Stroke::new(1.0, theme::warn()))
            .inner_margin(egui::Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(crate::ui::icons::REMOTE_RELAY)
                            .size(28.0)
                            .color(theme::warn()),
                    );
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(t.remote_connecting_note).color(theme::warn()),
                        )
                        .wrap(),
                    );
                });
            });
    }
    ui.add_space(12.0);
    ui.button(t.remote_stop).clicked()
}

fn icons_title(text: &str) -> String {
    crate::ui::icons::with(crate::ui::icons::REMOTE_RELAY, text)
}

/// RTT bands for the 4-bar signal indicator, kept in one place so bars and labels always agree:
/// `< 40 ms` = 4 (Excellent), `< 120 ms` = 3 (Good), `< 250 ms` = 2 (Fair), `>= 250 ms` = 1 (Slow).
fn signal_quality(
    rtt: Option<Duration>,
    t: &crate::i18n::windows::Strings,
) -> (u8, egui::Color32, &'static str, String) {
    match rtt {
        None => (
            0,
            theme::text_muted(),
            t.remote_signal_measuring,
            "—".into(),
        ),
        Some(d) if d < Duration::from_millis(40) => {
            (4, theme::ok(), t.remote_signal_excellent, fmt_rtt(d))
        }
        Some(d) if d < Duration::from_millis(120) => {
            (3, theme::ok(), t.remote_signal_good, fmt_rtt(d))
        }
        Some(d) if d < Duration::from_millis(250) => {
            (2, theme::warn(), t.remote_signal_fair, fmt_rtt(d))
        }
        Some(d) => (1, theme::danger(), t.remote_signal_slow, fmt_rtt(d)),
    }
}

fn fmt_rtt(d: Duration) -> String {
    if d < Duration::from_millis(1) {
        "<1 ms".into()
    } else {
        format!("{} ms", d.as_millis())
    }
}

fn fmt_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{:.2} GB", b / GB)
    }
}

fn fmt_uptime(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!(
            "{}h {:02}m {:02}s",
            secs / 3600,
            (secs % 3600) / 60,
            secs % 60
        )
    }
}

/// Four square signal bars (no corner radius). Active bars use `color`, inactive use `border_strong`.
fn paint_signal_bars(ui: &mut egui::Ui, bars: u8, color: egui::Color32) {
    const HEIGHTS: [f32; 4] = [5.0, 9.0, 13.0, 17.0];
    const BAR_W: f32 = 4.0;
    const GAP: f32 = 2.5;
    let total_w = BAR_W * 4.0 + GAP * 3.0;
    let total_h = HEIGHTS[3];
    let (rect, _) = ui.allocate_exact_size(egui::vec2(total_w, total_h), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let dim = theme::border_strong();
    for (i, h) in HEIGHTS.iter().enumerate() {
        let x = rect.min.x + i as f32 * (BAR_W + GAP);
        let y = rect.max.y - h;
        let fill = if (i as u8) < bars { color } else { dim };
        painter.rect_filled(
            egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(BAR_W, *h)),
            0.0,
            fill,
        );
    }
}

/// Square telemetry card used in the Connected modal's 2×2 grid.
fn metric_card(ui: &mut egui::Ui, label: &str, value: &str, sub: &str, monospace: bool) {
    egui::Frame::new()
        .fill(theme::bg_raised())
        .stroke(egui::Stroke::new(1.0, theme::border()))
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(label).small().color(theme::text_muted()));
            ui.add_space(2.0);
            let mut val = RichText::new(value)
                .size(15.0)
                .strong()
                .color(theme::text());
            if monospace {
                val = val.monospace();
            }
            ui.label(val);
            ui.add_space(2.0);
            ui.label(RichText::new(sub).small().color(theme::text_muted()));
        });
}

/// This computer's `ip:port` (marked when the port is fixed in settings) and how the phone
/// reaches it from outside.
fn net_lines(t: &crate::i18n::windows::Strings, net: &xade_remote::NetInfo) -> (String, String) {
    let mut local = format!("{}:{}", net.lan_ip, net.udp_port);
    if net.fixed {
        local = format!("{local} · {}", t.remote_net_fixed);
    }
    let reach = match (net.public, net.forwarded_by) {
        (Some(p), Some(how)) => format!(
            "{} · {}",
            (t.remote_net_public)(&p.to_string()),
            (t.remote_net_forwarded)(how)
        ),
        // A fixed port is likely forwarded by a manual rule, which cannot be detected.
        (Some(p), None) if net.fixed => (t.remote_net_public)(&p.to_string()),
        (Some(p), None) => format!(
            "{} · {}",
            (t.remote_net_public)(&p.to_string()),
            t.remote_net_not_forwarded
        ),
        (None, _) => t.remote_net_no_public.to_string(),
    };
    (local, reach)
}

/// The Connected body: status + signal strength hero card, 2×2 live metrics grid, awake note,
/// and Disconnect. Returns whether Disconnect was clicked.
fn connected(
    ui: &mut egui::Ui,
    t: &crate::i18n::windows::Strings,
    since: Instant,
    sessions: usize,
    code: u16,
    metrics: Option<LinkMetrics>,
    net: &xade_remote::NetInfo,
) -> bool {
    let m = metrics.unwrap_or_default();
    let (bars, sig_color, sig_label, rtt_text) = signal_quality(metrics.and_then(|x| x.rtt), t);
    let sas = format_sas_code(code);

    // Hero banner: connection status + DTLS code on the left, live signal bars + RTT on the right.
    egui::Frame::new()
        .fill(theme::bg_raised())
        .stroke(egui::Stroke::new(1.0, theme::border()))
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("\u{25CF}").color(theme::ok()));
                        ui.label(theme::title(t.remote_connected, 16.0));
                    });
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new((t.remote_verified_code)(&sas))
                            .small()
                            .monospace()
                            .color(theme::text_muted()),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                        ui.horizontal(|ui| {
                            paint_signal_bars(ui, bars, sig_color);
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(&rtt_text)
                                    .size(16.0)
                                    .monospace()
                                    .strong()
                                    .color(sig_color),
                            );
                        });
                        ui.label(RichText::new(sig_label).small().color(theme::text_muted()));
                    });
                });
            });
        });

    ui.add_space(10.0);

    // 2×2 live metrics grid.
    let path_label = match metrics.and_then(|x| x.is_lan) {
        Some(true) => t.remote_path_lan,
        Some(false) => t.remote_path_wan,
        None => t.remote_path_p2p,
    };
    let traffic_val = format!("{} / {}", fmt_bytes(m.bytes_tx), fmt_bytes(m.bytes_rx));
    let total_bps = m.tx_bps.saturating_add(m.rx_bps);
    let rate_text = if total_bps > 0 {
        format!("{}/s", fmt_bytes(total_bps))
    } else {
        t.remote_traffic_idle.to_string()
    };
    let traffic_sub = (t.remote_traffic_sub)(&rate_text);
    let uptime_val = fmt_uptime(since.elapsed().as_secs());
    let reconnects_sub = (t.remote_reconnects)(m.reconnects);
    let sessions_val = (t.remote_sessions_shared)(sessions);

    ui.columns(2, |cols| {
        metric_card(
            &mut cols[0],
            t.remote_metric_network,
            path_label,
            t.remote_no_relay,
            false,
        );
        metric_card(
            &mut cols[1],
            t.remote_metric_traffic,
            &traffic_val,
            &traffic_sub,
            true,
        );
    });
    ui.add_space(8.0);
    ui.columns(2, |cols| {
        metric_card(
            &mut cols[0],
            t.remote_metric_uptime,
            &uptime_val,
            &reconnects_sub,
            true,
        );
        metric_card(
            &mut cols[1],
            t.remote_metric_sessions,
            &sessions_val,
            t.remote_live_sync,
            false,
        );
    });
    ui.add_space(8.0);
    // Where each end is: what to check against a router port-forward rule.
    let (local, reach) = net_lines(t, net);
    let phone = metrics
        .and_then(|x| x.peer)
        .map_or_else(|| "—".to_string(), |p| p.to_string());
    let phone_sub = match metrics.and_then(|x| x.is_lan) {
        Some(true) => t.remote_path_lan,
        Some(false) => t.remote_path_wan,
        None => t.remote_path_p2p,
    };
    ui.columns(2, |cols| {
        metric_card(&mut cols[0], t.remote_metric_computer, &local, &reach, true);
        metric_card(&mut cols[1], t.remote_metric_phone, &phone, phone_sub, true);
    });

    ui.add_space(12.0);
    ui.label(
        RichText::new(t.remote_awake_note)
            .small()
            .color(theme::text_muted()),
    );
    ui.add_space(10.0);
    ui.button(t.remote_disconnect).clicked()
}

/// The user guide's steps for a router port forward, the fix when a phone cannot reconnect over
/// mobile data.
const TROUBLESHOOT_URL: &str =
    "https://github.com/juliomatcom/xade-code/blob/main/docs/remote.md#forward-the-port-on-your-router-once";

fn troubleshoot(ui: &mut egui::Ui, t: &crate::i18n::windows::Strings) {
    let label = format!(
        "{} {}",
        t.remote_troubleshoot,
        crate::ui::icons::EXTERNAL_LINK
    );
    ui.hyperlink_to(RichText::new(label).small(), TROUBLESHOOT_URL);
}
