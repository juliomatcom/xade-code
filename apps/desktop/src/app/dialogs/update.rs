//! The Update dialog: what is new in the release, an install that runs off the UI thread, and a
//! restart into the new version.

use egui::RichText;

use crate::app::dialogs::release_notes;
use crate::app::{App, UiMsg};
use crate::settings::theme;
use crate::settings::update::{self, ReleaseInfo, UpdateStatus};
use crate::ui::controls;

const WIDTH: f32 = 480.0;
const NOTES_MAX_HEIGHT: f32 = 260.0;
const ERROR_MAX_HEIGHT: f32 = 100.0;

/// Where an update stands. Kept on the app, so closing the dialog after the install ("Later")
/// and opening it again still offers the restart.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UpdatePhase {
    #[default]
    Idle,
    Installing,
    Done,
    Failed(String),
}

#[derive(Debug, Default)]
pub struct UpdateModal {
    pub open: bool,
    pub phase: UpdatePhase,
}

impl App {
    /// Opens the Update dialog when a newer release is known.
    pub fn open_update_modal(&mut self) {
        if self
            .update_status
            .as_ref()
            .is_some_and(|s| s.available().is_some())
        {
            self.update_modal.open = true;
        }
    }

    /// Runs the installer off the UI thread; the result comes back as `AppUpdateDone`.
    pub fn start_app_update(&mut self) {
        if self.update_modal.phase == UpdatePhase::Installing {
            return;
        }
        self.update_modal.phase = UpdatePhase::Installing;
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            bridge.send(UiMsg::AppUpdateDone(update::run_install()));
        });
    }

    pub(in crate::app) fn on_app_update_done(&mut self, result: Result<(), String>) {
        self.update_modal.phase = match result {
            Ok(()) => UpdatePhase::Done,
            Err(e) => UpdatePhase::Failed(e),
        };
    }

    /// Starts the new copy, then quits this one the way Exit does. A copy that cannot start
    /// leaves this one running, with the reason in the dialog.
    pub fn restart_after_update(&mut self, ctx: &egui::Context) {
        match update::spawn_relaunch() {
            Ok(()) => {
                self.update_modal.open = false;
                self.begin_exit(ctx);
            }
            Err(e) => self.update_modal.phase = UpdatePhase::Failed(e),
        }
    }
}

enum Act {
    Install,
    Restart,
    Close,
}

/// Draws the dialog while `app.update_modal.open`; Close, Esc or a click outside closes it. An
/// install keeps running behind a closed dialog, which shows where it stands when reopened.
pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.update_modal.open {
        return;
    }
    let Some(release) = app
        .update_status
        .as_ref()
        .and_then(UpdateStatus::available)
        .cloned()
    else {
        app.update_modal.open = false;
        return;
    };
    let phase = app.update_modal.phase.clone();
    let busy = app.busy_sessions();
    let mut act = None;
    let resp = crate::ui::modal(ctx, egui::Id::unique("app_update")).show(ctx, |ui| {
        ui.set_width(WIDTH);
        let t = &crate::i18n::t().app;
        if crate::ui::modal_header(ui, theme::title(t.update_title, 20.0)) {
            act = Some(Act::Close);
        }
        ui.add_space(8.0);
        version_leap(ui, &release);
        if !release.notes.is_empty() {
            ui.add_space(10.0);
            egui::Frame::new()
                .fill(theme::bg_panel())
                .stroke(egui::Stroke::new(1.0, theme::border()))
                .corner_radius(egui::CornerRadius::same(theme::CARD_RADIUS))
                .inner_margin(12)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::vertical()
                        .id_salt("update_notes")
                        .max_height(NOTES_MAX_HEIGHT)
                        .show(ui, |ui| {
                            release_notes::show(
                                ui,
                                &mut app.md_cache,
                                "update_notes",
                                &release.notes,
                            );
                        });
                });
        }
        ui.add_space(12.0);
        if let Some(chosen) = actions(ui, &phase, &release, busy) {
            act = Some(chosen);
        }
    });
    match act {
        Some(Act::Close) => app.update_modal.open = false,
        Some(Act::Install) => app.start_app_update(),
        Some(Act::Restart) => app.restart_after_update(ctx),
        None if resp.should_close() => app.update_modal.open = false,
        None => {}
    }
}

/// `v<this version>  →  v<the release>`.
fn version_leap(ui: &mut egui::Ui, release: &ReleaseInfo) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("v{}", update::CURRENT_VERSION)).color(theme::text_muted()));
        ui.label(RichText::new("\u{2192}").color(theme::text_muted()));
        ui.label(
            RichText::new(format!("v{}", release.version))
                .strong()
                .color(theme::ok()),
        );
    });
}

/// The bottom row for `phase`; what was chosen.
/// `busy` is how many sessions a restart would stop.
fn actions(
    ui: &mut egui::Ui,
    phase: &UpdatePhase,
    release: &ReleaseInfo,
    busy: usize,
) -> Option<Act> {
    let t = &crate::i18n::t().app;
    let mut act = None;
    match phase {
        UpdatePhase::Idle => crate::ui::modal_actions(ui, |ui| {
            if ui
                .add(controls::primary_button((t.update_install)(
                    &release.version,
                )))
                .clicked()
            {
                act = Some(Act::Install);
            }
            ui.hyperlink_to(t.update_release_notes, &release.url);
        }),
        UpdatePhase::Installing => {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(14.0).color(theme::accent()));
                ui.label((t.update_installing)(&release.version));
            });
        }
        UpdatePhase::Done => {
            ui.label(RichText::new((t.update_installed)(&release.version)).color(theme::ok()));
            if busy > 0 {
                ui.add_space(4.0);
                ui.label(RichText::new(t.update_busy_warning).color(theme::warn()));
            }
            ui.add_space(8.0);
            crate::ui::modal_actions(ui, |ui| {
                if ui.add(controls::primary_button(t.update_restart)).clicked() {
                    act = Some(Act::Restart);
                }
                if ui.button(t.update_later).clicked() {
                    act = Some(Act::Close);
                }
            });
        }
        UpdatePhase::Failed(error) => {
            egui::ScrollArea::vertical()
                .id_salt("update_error")
                .max_height(ERROR_MAX_HEIGHT)
                .show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(error).color(theme::danger())).wrap());
                });
            ui.add_space(8.0);
            crate::ui::modal_actions(ui, |ui| {
                if ui.add(controls::primary_button(t.update_retry)).clicked() {
                    act = Some(Act::Install);
                }
                ui.hyperlink_to(t.update_manual, update::INSTALL_URL);
            });
        }
    }
    act
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    struct Fixture {
        app: App,
        ctx: egui::Context,
        dir: std::path::PathBuf,
        _rt: tokio::runtime::Runtime,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn fixture(phase: UpdatePhase) -> Fixture {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("xade-upd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        app.update_status = Some(UpdateStatus::Available(ReleaseInfo {
            version: "9.9.9".into(),
            notes: crate::settings::changelog::parse_body(
                "### Bug Fixes 🐛\n- a thing that was fixed\n\n---\n\nAutomated build of abc.",
            ),
            url: "https://github.com/juliomatcom/xade-code/releases/tag/v9.9.9".into(),
        }));
        app.update_modal = UpdateModal { open: true, phase };
        Fixture {
            app,
            ctx,
            dir,
            _rt: rt,
        }
    }

    /// Every text the dialog drew in the last of a few frames; `events` go in the last one.
    fn texts(f: &mut Fixture, events: Vec<egui::Event>) -> Vec<String> {
        let input = |events| egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        for _ in 0..2 {
            f.ctx
                .run_pass(input(vec![]), |ctx| show(&mut f.app, ctx))
                .drop_without_applying_deltas();
        }
        let out = f.ctx.run_pass(input(events), |ctx| show(&mut f.app, ctx));
        let mut v = Vec::new();
        fn walk(s: &egui::Shape, v: &mut Vec<String>) {
            match s {
                egui::Shape::Text(t) => v.push(t.galley.text().to_string()),
                egui::Shape::Vec(l) => l.iter().for_each(|s| walk(s, v)),
                _ => {}
            }
        }
        out.shapes.iter().for_each(|c| walk(&c.shape, &mut v));
        out.drop_without_applying_deltas();
        v
    }

    fn escape() -> Vec<egui::Event> {
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]
    }

    fn has(texts: &[String], needle: &str) -> bool {
        texts.iter().any(|t| t.contains(needle))
    }

    #[test]
    fn idle_shows_the_versions_the_notes_and_an_install_button_and_escape_closes() {
        let mut f = fixture(UpdatePhase::Idle);
        let shown = texts(&mut f, vec![]);
        assert!(has(&shown, "Update Xade Code"), "{shown:?}");
        assert!(
            has(&shown, &format!("v{}", update::CURRENT_VERSION)),
            "{shown:?}"
        );
        assert!(has(&shown, "v9.9.9"), "{shown:?}");
        assert!(has(&shown, "Bug Fixes"), "{shown:?}");
        assert!(has(&shown, "a thing that was fixed"), "{shown:?}");
        // The build note under the rule is for the release page.
        assert!(!has(&shown, "Automated build"), "{shown:?}");
        assert!(has(&shown, "Install v9.9.9"), "{shown:?}");
        assert!(has(&shown, "Release page"), "{shown:?}");
        assert!(!has(&shown, "Restart Xade Code"));
        texts(&mut f, escape());
        assert!(!f.app.update_modal.open);
    }

    #[test]
    fn installing_shows_its_progress_and_escape_closes_while_the_install_runs() {
        let mut f = fixture(UpdatePhase::Installing);
        let shown = texts(&mut f, vec![]);
        assert!(has(&shown, "Installing v9.9.9"), "{shown:?}");
        assert!(!has(&shown, "Install v9.9.9"));
        texts(&mut f, escape());
        assert!(!f.app.update_modal.open);
        assert_eq!(f.app.update_modal.phase, UpdatePhase::Installing);
        // Reopened, it still shows the progress; the result lands in the same phase.
        f.app.open_update_modal();
        let shown = texts(&mut f, vec![]);
        assert!(has(&shown, "Installing v9.9.9"), "{shown:?}");
        f.app.on_app_update_done(Ok(()));
        assert_eq!(f.app.update_modal.phase, UpdatePhase::Done);
    }

    #[test]
    fn done_warns_only_while_sessions_are_working() {
        use xade_core::{SessionId, SessionStatus};
        let mut f = fixture(UpdatePhase::Done);
        let shown = texts(&mut f, vec![]);
        assert!(!has(&shown, "will be stopped on restart"), "{shown:?}");
        let sid = SessionId::new();
        let mut session = crate::chat::composer::test_support::vm(String::new()).session;
        session.id = sid;
        let vm = f
            .app
            .build_session_vm(session, Vec::new(), SessionStatus::Streaming);
        f.app.sessions.insert(sid, vm);
        let shown = texts(&mut f, vec![]);
        assert!(
            has(&shown, "Active sessions will be stopped on restart."),
            "{shown:?}"
        );
        assert!(has(&shown, "Restart Xade Code"), "{shown:?}");
    }

    #[test]
    fn done_offers_a_restart_or_later_and_later_keeps_the_phase() {
        let mut f = fixture(UpdatePhase::Done);
        let shown = texts(&mut f, vec![]);
        assert!(has(&shown, "v9.9.9 is installed."), "{shown:?}");
        assert!(has(&shown, "Restart Xade Code"), "{shown:?}");
        assert!(has(&shown, "Later"), "{shown:?}");
        texts(&mut f, escape());
        assert!(!f.app.update_modal.open);
        // Opened again, it still offers the restart.
        f.app.open_update_modal();
        assert!(f.app.update_modal.open);
        assert_eq!(f.app.update_modal.phase, UpdatePhase::Done);
    }

    #[test]
    fn failed_shows_the_error_and_retry() {
        let mut f = fixture(UpdatePhase::Failed(
            "curl: (6) Could not resolve host".into(),
        ));
        let shown = texts(&mut f, vec![]);
        assert!(has(&shown, "Could not resolve host"), "{shown:?}");
        assert!(has(&shown, "Retry"), "{shown:?}");
        assert!(has(&shown, "Install manually"), "{shown:?}");
    }

    #[test]
    fn the_installer_result_sets_the_phase() {
        let mut f = fixture(UpdatePhase::Installing);
        f.app.on_app_update_done(Err("no network".into()));
        assert_eq!(
            f.app.update_modal.phase,
            UpdatePhase::Failed("no network".into())
        );
        f.app.on_app_update_done(Ok(()));
        assert_eq!(f.app.update_modal.phase, UpdatePhase::Done);
    }

    #[test]
    fn it_opens_only_for_a_known_newer_release() {
        let mut f = fixture(UpdatePhase::Idle);
        f.app.update_modal.open = false;
        f.app.update_status = Some(UpdateStatus::UpToDate);
        f.app.open_update_modal();
        assert!(!f.app.update_modal.open);
        f.app.update_status = None;
        f.app.open_update_modal();
        assert!(!f.app.update_modal.open);
    }
}
