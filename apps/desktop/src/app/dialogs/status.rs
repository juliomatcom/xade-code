//! Status dialog: every registered provider with its preflight state, a Retry and an Update.

use egui::RichText;
use xade_core::{ProviderError, ProviderId};

use crate::app::App;
use crate::chat::conversation;
use crate::settings::theme;
use crate::ui::icons;

#[derive(Debug, PartialEq, Eq)]
enum State {
    Ok(Option<String>),
    Checking,
    Failed(String),
}

fn state_of(app: &App, id: ProviderId) -> State {
    let t = &crate::i18n::t().app;
    if app.home.pending.contains(&id) {
        return State::Checking;
    }
    match app.home.preflight.get(&id) {
        None | Some(Ok(())) => State::Ok(
            app.providers
                .iter()
                .find(|p| p.id() == id)
                .and_then(|p| p.account_label()),
        ),
        Some(Err(ProviderError::NotInstalled)) => State::Failed(t.status_not_installed.into()),
        Some(Err(ProviderError::NotLoggedIn)) => State::Failed(t.status_not_signed_in.into()),
        Some(Err(e)) => State::Failed(e.to_string()),
    }
}

/// Text, dot color and whether Retry applies, for one state.
fn describe(state: &State) -> (String, egui::Color32, bool) {
    let t = &crate::i18n::t().app;
    match state {
        State::Ok(None) => (t.status_ok.into(), theme::indicator_ok(), false),
        State::Ok(Some(label)) => ((t.status_ok_account)(label), theme::indicator_ok(), false),
        State::Checking => (t.status_checking.into(), theme::indicator_idle(), false),
        State::Failed(text) => (text.clone(), theme::indicator_danger(), true),
    }
}

/// The Local row: nothing set up yet is a starting point, not a failure.
fn describe_local(state: &State) -> (String, egui::Color32, bool) {
    let t = &crate::i18n::t().app;
    match state {
        State::Failed(text) if text == t.status_not_installed => {
            (t.status_not_set_up.into(), theme::indicator_idle(), false)
        }
        other => describe(other),
    }
}

/// What is in place for Local AI, in two lines: the hardware, then the pieces.
fn local_lines(local: &xade_local::LocalProvider) -> [String; 2] {
    let t = &crate::i18n::t().app;
    let hardware = local.hardware_if_known().map_or_else(
        || t.status_detecting_hardware.to_string(),
        |hw| hw.summary.clone(),
    );
    let status = local.status();
    let have = |ok: bool| {
        if ok {
            t.status_installed
        } else {
            t.status_not_installed_piece
        }
    };
    let models = match status.models {
        0 => t.status_no_models.to_string(),
        1 => t.status_one_model.to_string(),
        n => (t.status_n_models)(n),
    };
    [
        hardware,
        (t.status_local_pieces)(have(status.opencode), have(status.runtime), &models),
    ]
}

/// Draws the dialog while `app.status_open`; Close, Esc or a click outside closes it.
pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.status_open {
        return;
    }
    let t = &crate::i18n::t().app;
    let rows: Vec<_> = app
        .providers
        .iter()
        .map(|p| {
            let state = state_of(app, p.id());
            let version = (!matches!(state, State::Checking))
                .then(|| p.cli_version())
                .flatten();
            let described = if p.id() == ProviderId::Local {
                describe_local(&state)
            } else {
                describe(&state)
            };
            let updating = app.home.cli_updating.contains(&p.id());
            let can_update = app.can_update_cli(p.id());
            (
                p.id(),
                p.display_name(),
                version,
                described,
                (can_update, updating),
            )
        })
        .collect();
    let can_update_any = rows.iter().any(|r| r.4 .0);
    let updating_all = rows.iter().filter(|r| r.4 .0).all(|r| r.4 .1);
    let mut errors: Vec<_> = rows
        .iter()
        .filter_map(|r| {
            let reason = app.home.cli_update_errors.get(&r.0)?;
            Some((t.status_update_failed)(r.1, reason))
        })
        .collect();
    errors.sort();
    let local_lines = app.local.as_deref().map(local_lines);
    let mut close = false;
    let mut retry = None;
    let mut update = None;
    let mut update_all = false;
    let mut manage_local = false;
    let mut setup_voice = false;
    let voice_state = super::voice::status_line(app.voice.engine.as_ref());
    let voice_missing = app.voice.engine.as_ref().is_some_and(|e| !e.ready());
    let resp = crate::ui::modal(ctx, egui::Id::unique("status")).show(ctx, |ui| {
        ui.set_min_width(400.0);
        ui.set_max_width(560.0);
        close = crate::ui::modal_header(
            ui,
            theme::title(icons::with(icons::PROVIDERS, t.status_title), 20.0),
        );
        ui.add_space(8.0);
        egui::Grid::new("status_grid")
            .num_columns(4)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                for (id, name, version, (text, color, can_retry), (can_update, updating)) in &rows {
                    ui.horizontal(|ui| {
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                        ui.painter().circle_filled(rect.center(), 4.0, *color);
                        if let Some(tex) = conversation::cli_symbol(ui.ctx(), *id) {
                            ui.add(
                                egui::Image::new(&tex).fit_to_exact_size(egui::vec2(14.0, 14.0)),
                            );
                        }
                        ui.label(*name);
                    });
                    let ver = version
                        .as_deref()
                        .map(|v| format!("v{v}"))
                        .unwrap_or_default();
                    ui.label(RichText::new(ver).color(theme::text_muted()));
                    ui.label(RichText::new(text).color(theme::text_muted()));
                    ui.horizontal(|ui| {
                        if *id == ProviderId::Local {
                            // Always there, even with nothing installed: it is how Local gets set up.
                            manage_local |= ui.button(t.status_manage_models).clicked();
                            return;
                        }
                        if *can_retry
                            && ui
                                .button(icons::with(icons::RETRY, t.status_retry))
                                .clicked()
                        {
                            retry = Some(*id);
                        }
                        if *updating {
                            crate::ui::spinner(ui, 12.0);
                            ui.label(RichText::new(t.status_updating).color(theme::text_muted()));
                        } else if *can_update && ui.button(t.status_update).clicked() {
                            update = Some(*id);
                        }
                    });
                    ui.end_row();
                }
                // Voice input: the speech engine dictation runs on.
                let v = &crate::i18n::t().voice;
                ui.horizontal(|ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                    ui.painter()
                        .circle_filled(rect.center(), 4.0, voice_state.1);
                    ui.label(v.status_name);
                });
                ui.label("");
                ui.label(RichText::new(voice_state.0).color(theme::text_muted()));
                setup_voice = ui.button(v.status_setup).clicked();
                ui.end_row();
            });
        if voice_missing {
            ui.add_space(4.0);
            ui.label(
                RichText::new(super::voice::install_hint())
                    .small()
                    .color(theme::text_muted()),
            );
        }
        if can_update_any {
            ui.add_space(8.0);
            let all = egui::Button::new(t.status_update_all);
            update_all = ui.add_enabled(!updating_all, all).clicked();
        }
        for error in &errors {
            ui.add_space(4.0);
            ui.colored_label(theme::danger(), error);
        }
        if let Some(lines) = &local_lines {
            ui.add_space(8.0);
            for line in lines {
                ui.label(
                    RichText::new((t.status_local_line)(line))
                        .small()
                        .color(theme::text_muted()),
                );
            }
        }
    });
    if let Some(id) = retry {
        app.retry_preflight(id);
    }
    if let Some(id) = update {
        app.update_cli(id);
    }
    if update_all {
        app.update_all_clis();
    }
    if manage_local {
        app.open_local_models = true;
        app.status_open = false;
    }
    if setup_voice {
        app.open_voice_setup();
        app.status_open = false;
    }
    if close || resp.should_close() {
        app.status_open = false;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::app::UiMsg;

    #[test]
    fn rows_cover_each_state() {
        let ok = describe(&State::Ok(None));
        assert_eq!(
            (ok.0.as_str(), ok.1, ok.2),
            ("OK", theme::indicator_ok(), false)
        );
        let labelled = describe(&State::Ok(Some("me@x".into())));
        assert_eq!(labelled.0, "OK (me@x)");
        let checking = describe(&State::Checking);
        assert_eq!(checking.0, "Checking\u{2026}");
        assert_eq!((checking.1, checking.2), (theme::indicator_idle(), false));
        for text in ["Not installed", "boom"] {
            let d = describe(&State::Failed(text.into()));
            assert_eq!(
                (d.0.as_str(), d.1, d.2),
                (text, theme::indicator_danger(), true)
            );
        }
    }

    #[test]
    fn local_is_not_set_up_rather_than_failed_and_always_offers_its_models() {
        assert_eq!(
            describe_local(&State::Failed("Not installed".into())),
            ("Not set up".to_string(), theme::indicator_idle(), false)
        );
        assert_eq!(describe_local(&State::Ok(None)), describe(&State::Ok(None)));

        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("xade-status-local-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        use xade_core::AgentProvider;
        let store = std::sync::Arc::new(xade_local::LocalModelStore::new(dir.join("local")));
        let hardware = xade_local::hardware::HardwareInfo::apple_silicon("Apple M5 Pro", 48 << 30);
        let local = std::sync::Arc::new(
            xade_local::LocalProvider::new(store).with_hardware(hardware.clone()),
        );
        app.providers.push(local.clone());
        app.local = Some(local.clone());
        app.home
            .preflight
            .insert(ProviderId::Local, AgentProvider::preflight(&*local));
        assert_eq!(
            app.home.preflight.get(&ProviderId::Local),
            Some(&Err(ProviderError::NotInstalled))
        );

        app.status_open = true;
        let mut texts = Vec::new();
        for _ in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                ..Default::default()
            };
            let out = ctx.run_pass(input, |ctx| show(&mut app, ctx));
            fn walk(s: &egui::Shape, texts: &mut Vec<String>) {
                match s {
                    egui::Shape::Text(t) => texts.push(t.galley.text().to_string()),
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, texts)),
                    _ => {}
                }
            }
            texts.clear();
            out.shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
            out.drop_without_applying_deltas();
        }
        let has = |want: &str| texts.iter().any(|t| t == want);
        assert!(has("Local AI"), "{texts:?}");
        assert!(has("Not set up"), "{texts:?}");
        assert!(has("Models"), "{texts:?}");
        assert!(!texts.iter().any(|t| t.ends_with("Retry")), "{texts:?}");
        assert!(
            has(&format!("Local: {}", hardware.summary)),
            "the probed hardware shows: {texts:?}"
        );
        assert!(
            has("Local: OpenCode not installed, llama-server not installed, no models"),
            "{texts:?}"
        );
        assert!(!app.open_local_models, "nothing opened without a click");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn states_come_from_the_preflight_and_the_menu_item_opens_the_dialog() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("xade-status-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        app.providers.push(std::sync::Arc::new(
            crate::app::StubProvider::antigravity().with_version("1.5.23"),
        ));
        let agy = ProviderId::Antigravity;
        assert_eq!(state_of(&app, agy), State::Ok(None));
        app.home.pending.insert(agy);
        assert_eq!(state_of(&app, agy), State::Checking);
        app.home.pending.clear();
        app.home
            .preflight
            .insert(agy, Err(ProviderError::NotInstalled));
        assert_eq!(state_of(&app, agy), State::Failed("Not installed".into()));
        app.home
            .preflight
            .insert(agy, Err(ProviderError::NotLoggedIn));
        assert_eq!(state_of(&app, agy), State::Failed("Not signed in".into()));
        app.home
            .preflight
            .insert(agy, Err(ProviderError::Spawn("x".into())));
        assert_eq!(
            state_of(&app, agy),
            State::Failed("failed to spawn provider: x".into())
        );

        let frame = |app: &mut App, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                events,
                ..Default::default()
            };
            let out = ctx.run_pass(input, |ctx| show(app, ctx));
            fn walk(s: &egui::Shape, images: &mut usize, texts: &mut Vec<String>) {
                match s {
                    egui::Shape::Rect(r) if r.fill_texture_id() != egui::TextureId::default() => {
                        *images += 1;
                    }
                    egui::Shape::Mesh(m) if m.texture_id != egui::TextureId::default() => {
                        *images += 1;
                    }
                    egui::Shape::Text(t) => texts.push(t.galley.text().to_string()),
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, images, texts)),
                    _ => {}
                }
            }
            let (mut images, mut texts) = (0, Vec::new());
            out.shapes
                .iter()
                .for_each(|c| walk(&c.shape, &mut images, &mut texts));
            out.drop_without_applying_deltas();
            (images, texts)
        };
        frame(&mut app, vec![]);
        assert!(!app.status_open);
        app.status_open = true;
        frame(&mut app, vec![]);
        let (icons, texts) = frame(&mut app, vec![]);
        assert_eq!(icons, 2, "each provider row should draw its CLI icon");
        assert!(
            texts.iter().any(|t| t == "v1.5.23"),
            "installed CLI version should show even when preflight failed: {texts:?}"
        );
        // While Checking, hide any stale version.
        app.home.pending.insert(agy);
        frame(&mut app, vec![]);
        let (_, checking_texts) = frame(&mut app, vec![]);
        assert!(
            !checking_texts.iter().any(|t| t == "v1.5.23"),
            "version should stay hidden while checking: {checking_texts:?}"
        );
        app.home.pending.clear();
        assert!(app.status_open);
        frame(
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!app.status_open);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Draws the open dialog until it settles and returns every text on its last frame.
    fn frame_texts(app: &mut App, ctx: &egui::Context) -> Vec<String> {
        fn walk(s: &egui::Shape, texts: &mut Vec<String>) {
            match s {
                egui::Shape::Text(t) => texts.push(t.galley.text().to_string()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, texts)),
                _ => {}
            }
        }
        let mut texts = Vec::new();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                ..Default::default()
            };
            let out = ctx.run_pass(input, |ctx| show(app, ctx));
            texts.clear();
            out.shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
            out.drop_without_applying_deltas();
        }
        texts
    }

    /// Claude (updatable), Codex (updatable, not installed) and Antigravity (no update command).
    fn updatable_app(
        rt: &tokio::runtime::Runtime,
        claude: Result<(), ProviderError>,
        runs: &std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> (App, egui::Context, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("xade-status-up-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        app.providers.clear();
        app.providers.push(std::sync::Arc::new(
            crate::app::StubProvider::claude().with_cli_update(claude, runs.clone()),
        ));
        app.providers.push(std::sync::Arc::new(
            crate::app::StubProvider::codex().with_cli_update(Ok(()), runs.clone()),
        ));
        app.providers
            .push(std::sync::Arc::new(crate::app::StubProvider::antigravity()));
        app.home
            .preflight
            .insert(ProviderId::Codex, Err(ProviderError::NotInstalled));
        app.status_open = true;
        (app, ctx, dir)
    }

    fn count(texts: &[String], want: &str) -> usize {
        texts.iter().filter(|t| t.as_str() == want).count()
    }

    #[test]
    fn only_an_installed_cli_with_an_update_command_offers_update() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let runs = std::sync::Arc::default();
        let (mut app, ctx, dir) = updatable_app(&rt, Ok(()), &runs);
        let texts = frame_texts(&mut app, &ctx);
        assert_eq!(count(&texts, "Update"), 1, "{texts:?}");
        assert_eq!(count(&texts, "Update all"), 1, "{texts:?}");
        assert_eq!(count(&texts, "Updating\u{2026}"), 0, "{texts:?}");

        // Still checking: not yet known to be installed.
        app.home.pending.insert(ProviderId::Claude);
        let texts = frame_texts(&mut app, &ctx);
        assert_eq!(count(&texts, "Update"), 0, "{texts:?}");
        assert_eq!(count(&texts, "Update all"), 0, "{texts:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_update_shows_a_spinner_then_checks_the_provider_again() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let runs = std::sync::Arc::default();
        let (mut app, ctx, dir) = updatable_app(&rt, Ok(()), &runs);
        let claude = ProviderId::Claude;
        app.update_cli(claude);
        assert!(app.home.cli_updating.contains(&claude));
        let texts = frame_texts(&mut app, &ctx);
        assert_eq!(count(&texts, "Updating\u{2026}"), 1, "{texts:?}");
        assert_eq!(count(&texts, "Update"), 0, "{texts:?}");
        // Asked again while it runs: nothing starts twice.
        app.update_cli(claude);

        let msg = app.events_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let UiMsg::CliUpdated(id, result) = msg else {
            panic!("not a CliUpdated");
        };
        assert_eq!((id, result.clone()), (claude, Ok(())));
        app.on_msg(UiMsg::CliUpdated(id, result));
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(app.home.cli_updating.is_empty());
        assert!(app.home.cli_update_errors.is_empty());
        assert!(
            app.home.pending.contains(&claude),
            "its version is read again"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_all_skips_what_is_not_installed_and_failures_are_listed() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let runs = std::sync::Arc::default();
        let failed = Err(ProviderError::Spawn("boom".into()));
        let (mut app, ctx, dir) = updatable_app(&rt, failed, &runs);
        app.update_all_clis();
        assert_eq!(
            app.home.cli_updating,
            std::collections::HashSet::from([ProviderId::Claude])
        );
        // The only updatable one is busy: Update all is greyed out, and a row says so.
        let texts = frame_texts(&mut app, &ctx);
        assert_eq!(count(&texts, "Updating\u{2026}"), 1, "{texts:?}");

        let msg = app.events_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let UiMsg::CliUpdated(id, result) = msg else {
            panic!("not a CliUpdated");
        };
        assert_eq!(result, Err("boom".to_string()));
        app.on_msg(UiMsg::CliUpdated(id, result));
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
        let texts = frame_texts(&mut app, &ctx);
        assert_eq!(count(&texts, "Claude update failed: boom"), 1, "{texts:?}");

        // A new attempt clears the old reason.
        app.home.pending.clear();
        app.update_cli(ProviderId::Claude);
        assert!(app.home.cli_update_errors.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
