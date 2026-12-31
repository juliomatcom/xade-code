//! The dialog that asks which model and thinking effort a diff review runs on, and remembers the
//! choice per provider in `review_prefs.json`.

use std::collections::HashMap;
use std::path::Path;

use egui::RichText;
use xade_core::{AgentProvider, Effort, ModelOption, ProviderId, SessionId};
use xade_runtime::{ManagerCmd, ReviewScope};

use crate::app::msg::UiMsg;
use crate::app::App;
use crate::chat::composer::{effort_choices, effort_label};
use crate::chat::conversation;
use crate::settings::config;
use crate::settings::theme;
use crate::workspace::WindowKind;

/// Minimum width of the dialog's content.
const MIN_WIDTH: f32 = 520.0;

/// The model and effort last used for a review, by reviewing provider.
pub type ReviewPrefs = HashMap<ProviderId, (String, Effort)>;

/// The open dialog: a review of `session_id` by `provider`, with the choice made so far.
pub struct ReviewModal {
    pub session_id: SessionId,
    pub provider: ProviderId,
    pub model_id: String,
    pub effort: Effort,
    /// How many files this session is known to have changed; the scope toggle shows only when
    /// there are some.
    pub session_files: usize,
    /// Review every uncommitted change instead of the session's files.
    pub whole_tree: bool,
    /// True while checking the diff before the reviewer starts; prevents double-submitting.
    pub starting: bool,
    /// Inline warning (e.g. no uncommitted changes) kept inside the modal instead of closing it.
    pub warning: Option<String>,
    /// The repository the review diffs (the one holding the session's folder), filled off the UI
    /// thread; empty while git answers.
    pub repo: std::sync::Arc<std::sync::OnceLock<Option<RepoInfo>>>,
}

/// Which repository a review reads: with submodules the session's folder may sit in a nested
/// one, so the dialog names it.
pub struct RepoInfo {
    pub name: String,
    pub branch: Option<String>,
    /// The superproject's folder name when the repository is a submodule.
    pub parent: Option<String>,
}

/// First line of a successful `git` run in `dir`: read-only, no console window, killed when
/// dropped, and gone after two seconds.
async fn git_line(dir: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    xade_core::proc::LeadGroup::no_window(&mut cmd);
    let out = tokio::time::timeout(std::time::Duration::from_secs(2), cmd.output())
        .await
        .ok()?
        .ok()?;
    let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !line.is_empty()).then_some(line)
}

fn folder_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

/// Reads the repository holding `dir`; `None` when it is not in one. A detached HEAD (common in
/// submodules) shows the short commit instead of a branch.
async fn read_repo(dir: &Path) -> Option<RepoInfo> {
    let (top, branch, parent) = tokio::join!(
        git_line(dir, &["rev-parse", "--show-toplevel"]),
        git_line(dir, &["branch", "--show-current"]),
        git_line(dir, &["rev-parse", "--show-superproject-working-tree"]),
    );
    let top = top?;
    let branch = match branch {
        Some(b) => Some(b),
        None => git_line(dir, &["rev-parse", "--short", "HEAD"]).await,
    };
    Some(RepoInfo {
        name: folder_name(&top),
        branch,
        parent: parent.map(|p| folder_name(&p)),
    })
}

/// One provider's entry in `review_prefs.json`.
#[derive(serde::Serialize, serde::Deserialize)]
struct Pref {
    model: String,
    effort: Effort,
}

/// Reads the text of a `review_prefs.json`.
pub fn parse_prefs(text: &str) -> Result<ReviewPrefs, String> {
    serde_json::from_str::<HashMap<ProviderId, Pref>>(text)
        .map(|map| {
            map.into_iter()
                .map(|(k, p)| (k, (p.model, p.effort)))
                .collect()
        })
        .map_err(|e| e.to_string())
}

/// The saved choices; a missing or unreadable file is an empty set, never an error: it only
/// pre-fills a dialog.
pub fn load_prefs(path: &Path) -> ReviewPrefs {
    let Ok(text) = std::fs::read_to_string(path) else {
        return ReviewPrefs::new();
    };
    parse_prefs(&text).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "review_prefs.json ignored");
        ReviewPrefs::new()
    })
}

/// Writes the choices whole, through a temp file so a crash never leaves half of them.
pub fn save_prefs(path: &Path, prefs: &ReviewPrefs) -> std::io::Result<()> {
    let map: HashMap<ProviderId, Pref> = prefs
        .iter()
        .map(|(k, (model, effort))| {
            (
                *k,
                Pref {
                    model: model.clone(),
                    effort: *effort,
                },
            )
        })
        .collect();
    let text = serde_json::to_string_pretty(&map).map_err(std::io::Error::other)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// What the dialog starts on: the saved choice while `p` still offers that model and effort, else
/// its default model with `Effort::Default`.
pub fn initial_choice(p: &dyn AgentProvider, saved: Option<&(String, Effort)>) -> (String, Effort) {
    if let Some((model, effort)) = saved.filter(|(model, _)| p.offers(model)) {
        let efforts = effort_choices(&p.models(), model, &p.effort_levels());
        if *effort == Effort::Default || efforts.contains(effort) {
            return (model.clone(), *effort);
        }
    }
    (p.default_model(), Effort::Default)
}

impl App {
    /// The files the session is known to have changed, sorted, without repeats.
    fn session_files(&self, session_id: SessionId) -> Vec<std::path::PathBuf> {
        let mut files: Vec<std::path::PathBuf> = self
            .sessions
            .get(&session_id)
            .map(|vm| {
                vm.turn_files
                    .values()
                    .flat_map(|c| c.files.iter().map(|f| f.path.clone()))
                    .collect()
            })
            .unwrap_or_default();
        files.sort();
        files.dedup();
        files
    }

    /// Opens the dialog for a review of `session_id` by `provider`, on the saved choice and
    /// scoped to the session's own files.
    pub fn open_review_modal(&mut self, session_id: SessionId, provider: ProviderId) {
        let Some(p) = self.provider(provider) else {
            return;
        };
        let (model_id, effort) = initial_choice(p.as_ref(), self.review_prefs.get(&provider));
        let repo = std::sync::Arc::new(std::sync::OnceLock::new());
        if let Some(vm) = self.sessions.get(&session_id) {
            let (dir, slot, ctx) = (vm.cwd.clone(), repo.clone(), self.bridge.ctx.clone());
            self.rt.spawn(async move {
                let _ = slot.set(read_repo(&dir).await);
                ctx.request_repaint();
            });
        }
        self.review_modal = Some(ReviewModal {
            session_id,
            provider,
            model_id,
            effort,
            session_files: self.session_files(session_id).len(),
            whole_tree: false,
            starting: false,
            warning: None,
            repo,
        });
    }

    /// The single session a review from a dialog is of: the focused one, else the one focused
    /// last; none while it already has a review running.
    pub fn review_target(&self) -> Option<SessionId> {
        let open = |k: &WindowKind| match k {
            WindowKind::Session(id) => {
                self.layout.contains_kind(*k)
                    && self
                        .sessions
                        .get(id)
                        .is_some_and(|vm| vm.review_running.is_none())
            }
            _ => false,
        };
        self.focused()
            .filter(open)
            .or(self.last_chat.filter(open))
            .and_then(WindowKind::session)
    }

    /// The providers a review can be asked of, with their names.
    pub fn review_targets(&self) -> Vec<(ProviderId, &'static str)> {
        self.selectable_providers()
            .into_iter()
            .filter_map(|id| Some((id, self.provider(id)?.display_name())))
            .collect()
    }

    /// Brings the session's window forward, then asks for the model to review it with. From the
    /// Git Changes list, which shows every uncommitted change, the review covers all of them.
    pub fn open_review_for(&mut self, session_id: SessionId, provider: ProviderId) {
        let kind = WindowKind::Session(session_id);
        self.activate(kind);
        self.view = crate::app::View::Workspace;
        self.open_review_modal(session_id, provider);
        if let Some(m) = self.review_modal.as_mut() {
            m.whole_tree = true;
        }
    }

    /// Reads the reviewer's instructions off the UI thread (the bundled ones on any failure, with
    /// a warning), then sends the review.
    fn start_review(
        &self,
        session_id: SessionId,
        provider: ProviderId,
        model_id: String,
        effort: Effort,
        whole_tree: bool,
    ) {
        let path = self
            .config_watch
            .as_ref()
            .and_then(|w| w.path().parent())
            .map(|dir| dir.join(&self.config.diff_review_prompt));
        let scope = if whole_tree {
            ReviewScope::WorkingTree
        } else {
            ReviewScope::Session(self.session_files(session_id))
        };
        let (cmd_tx, bridge) = (self.cmd_tx.clone(), self.bridge.clone());
        self.rt.spawn_blocking(move || {
            let (text, warning) = config::read_diff_review_prompt(path.as_deref());
            if let Some(w) = warning {
                bridge.send(UiMsg::Warn(w));
            }
            let _ = cmd_tx.send(ManagerCmd::ReviewDiff {
                session_id,
                provider,
                model_id: Some(model_id),
                effort: Some(effort),
                instructions: Some(text),
                scope,
            });
        });
    }

    /// Remembers the choice and writes the file off the UI thread.
    pub(crate) fn remember_review_choice(
        &mut self,
        provider: ProviderId,
        model_id: String,
        effort: Effort,
    ) {
        self.review_prefs.insert(provider, (model_id, effort));
        let (path, prefs) = (self.review_prefs_path.clone(), self.review_prefs.clone());
        self.rt.spawn_blocking(move || {
            if let Err(e) = save_prefs(&path, &prefs) {
                tracing::warn!(error = %e, "could not save review_prefs.json");
            }
        });
    }
}

/// The model and effort pickers side by side, each taking half the dialog's content width. Shared
/// by every dialog that asks which model a read-only run uses; changing the model resets an
/// effort it does not offer.
pub fn pickers(
    ui: &mut egui::Ui,
    models: &[ModelOption],
    fallback: &[Effort],
    model_id: &mut String,
    effort: &mut Effort,
) {
    let t = &crate::i18n::t().app;
    let ct = &crate::i18n::t().chat;
    let efforts = effort_choices(models, model_id, fallback);
    let show_effort = efforts.iter().any(|e| *e != Effort::Default);
    let effort_width = 130.0;
    let model_width = if show_effort {
        MIN_WIDTH - effort_width - ui.spacing().item_spacing.x
    } else {
        MIN_WIDTH
    };
    ui.horizontal_top(|ui| {
        if !models.is_empty() {
            ui.vertical(|ui| {
                ui.label(RichText::new(t.review_modal_model).color(theme::text_muted()));
                let options: Vec<crate::ui::search_select::SearchOption<'_>> = models
                    .iter()
                    .map(|m| crate::ui::search_select::SearchOption {
                        id: &m.id,
                        label: &m.label,
                        tooltip: None,
                    })
                    .collect();
                let changed = crate::ui::search_select::SearchSelect {
                    id: ui.make_persistent_id("review_model"),
                    placeholder: "",
                    search_hint: ct.model_search_hint,
                    empty_text: ct.model_search_empty,
                    hover_text: None,
                    width: model_width,
                    max_width: None,
                    popup_width: model_width.max(320.0),
                    allow_custom: false,
                    monospace: false,
                    icon: None,
                }
                .show_options(ui, &options, model_id, |_| false);
                if changed && !effort_choices(models, model_id, fallback).contains(effort) {
                    *effort = Effort::Default;
                }
            });
        }
        let efforts = effort_choices(models, model_id, fallback);
        if efforts.iter().any(|e| *e != Effort::Default) {
            ui.vertical(|ui| {
                ui.label(RichText::new(t.review_modal_effort).color(theme::text_muted()));
                egui::ComboBox::from_id_salt("review_effort")
                    .selected_text(effort_label(*effort))
                    .width(effort_width)
                    .show_ui(ui, |ui| {
                        for e in &efforts {
                            if ui
                                .selectable_label(*effort == *e, effort_label(*e))
                                .clicked()
                            {
                                *effort = *e;
                            }
                        }
                    });
            });
        }
    });
}

/// Draws the dialog when open. Start review sends the review and saves the choice; Cancel, Esc
/// or a click outside drops it.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(modal) = app.review_modal.as_ref() else {
        return;
    };
    // The window went away while the dialog was open.
    if !app.sessions.contains_key(&modal.session_id) {
        app.review_modal = None;
        return;
    }
    let provider = modal.provider;
    let Some(p) = app.provider(provider).cloned() else {
        app.review_modal = None;
        return;
    };
    let models = p.models();
    let name = p.display_name();
    let t = &crate::i18n::t().app;
    let Some(modal) = app.review_modal.as_mut() else {
        return;
    };
    let session_id = modal.session_id;
    let fallback = p.effort_levels();
    let (mut start, mut cancel) = (false, false);
    let resp = crate::ui::modal(ctx, egui::Id::unique("review_diff_modal")).show(ctx, |ui| {
        ui.set_min_width(MIN_WIDTH);
        ui.horizontal(|ui| {
            if let Some(tex) = conversation::cli_symbol(ui.ctx(), provider) {
                ui.add(egui::Image::new(&tex).fit_to_exact_size(egui::vec2(18.0, 18.0)));
            }
            ui.label(theme::title((t.review_modal_title)(name), 18.0));
        });
        ui.add_space(6.0);
        // The row always takes its height, so the layout does not jump when git answers.
        let line = match modal.repo.get() {
            Some(Some(r)) => {
                (t.review_modal_repo)(&r.name, r.branch.as_deref(), r.parent.as_deref())
            }
            _ => " ".to_string(),
        };
        ui.label(RichText::new(line).color(theme::text_muted()));
        ui.add_space(10.0);
        pickers(
            ui,
            &models,
            &fallback,
            &mut modal.model_id,
            &mut modal.effort,
        );
        if modal.session_files > 0 {
            ui.add_space(10.0);
            let line = if modal.whole_tree {
                t.review_modal_scope_all.to_string()
            } else {
                (t.review_modal_scope_session)(modal.session_files)
            };
            ui.label(RichText::new(line).color(theme::text_muted()));
            if crate::ui::controls::checkbox(ui, &mut modal.whole_tree, t.review_modal_all)
                .changed()
            {
                modal.warning = None;
            }
        }
        if let Some(warning) = &modal.warning {
            ui.add_space(10.0);
            egui::Frame::new()
                .fill(theme::warn_bg())
                .stroke(egui::Stroke::new(1.0, theme::warn()))
                .corner_radius(egui::CornerRadius::same(theme::CARD_RADIUS))
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(crate::ui::icons::with(crate::ui::icons::WARNING, warning))
                            .color(theme::warn()),
                    );
                });
        }
        ui.add_space(12.0);
        let starting = modal.starting;
        crate::ui::modal_actions(ui, |ui| {
            start = ui
                .add_enabled(
                    !starting,
                    egui::Button::new(RichText::new(t.review_modal_start).color(theme::bg_app()))
                        .fill(theme::accent()),
                )
                .clicked();
            cancel = ui.button(t.dialog_cancel).clicked();
        });
    });
    // Enter submits, unless a picker is open or a check is already in flight.
    let starting = app.review_modal.as_ref().is_some_and(|m| m.starting);
    let enter = !starting
        && ctx.input(|i| i.key_pressed(egui::Key::Enter))
        && !egui::Popup::is_any_open(ctx);
    if start || enter {
        if let Some(m) = app.review_modal.as_mut() {
            m.starting = true;
            m.warning = None;
            let (model_id, effort, whole_tree) = (m.model_id.clone(), m.effort, m.whole_tree);
            app.start_review(session_id, provider, model_id.clone(), effort, whole_tree);
            app.remember_review_choice(provider, model_id, effort);
        }
    } else if cancel || resp.should_close() {
        app.review_modal = None;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn model(id: &str, efforts: &[Effort]) -> ModelOption {
        ModelOption {
            id: id.into(),
            label: id.into(),
            description: String::new(),
            effort_levels: efforts.to_vec(),
        }
    }

    fn dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("xade-rp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn prefs_survive_a_round_trip() {
        let path = dir().join("review_prefs.json");
        let mut prefs = ReviewPrefs::new();
        prefs.insert(ProviderId::Claude, ("opus".into(), Effort::High));
        prefs.insert(ProviderId::Codex, ("gpt".into(), Effort::Default));
        save_prefs(&path, &prefs).unwrap();
        assert_eq!(load_prefs(&path), prefs);
        assert!(!path.with_extension("json.tmp").exists());
    }

    #[test]
    fn a_missing_or_invalid_file_starts_empty() {
        let d = dir();
        assert!(load_prefs(&d.join("review_prefs.json")).is_empty());
        let bad = d.join("bad.json");
        std::fs::write(&bad, "{ not json").unwrap();
        assert!(load_prefs(&bad).is_empty());
        let wrong = d.join("wrong.json");
        std::fs::write(&wrong, r#"{"claude": {"model": 3}}"#).unwrap();
        assert!(load_prefs(&wrong).is_empty());
    }

    #[test]
    fn the_saved_choice_is_used_only_while_the_provider_still_offers_it() {
        let models = vec![model("a", &[Effort::High]), model("b", &[])];
        let p = crate::app::StubProvider::codex().with_models(models.clone());
        let saved = |m: &str, e| Some((m.to_string(), e));
        let pick = |s: Option<&(String, Effort)>| initial_choice(&p, s);
        assert_eq!(pick(None), ("a".into(), Effort::Default));
        assert_eq!(
            pick(saved("a", Effort::High).as_ref()),
            ("a".into(), Effort::High)
        );
        assert_eq!(
            pick(saved("b", Effort::Default).as_ref()),
            ("b".into(), Effort::Default)
        );
        // The model no longer exists, or no longer takes that effort.
        assert_eq!(
            pick(saved("gone", Effort::High).as_ref()),
            ("a".into(), Effort::Default)
        );
        assert_eq!(
            pick(saved("b", Effort::High).as_ref()),
            ("a".into(), Effort::Default)
        );
        // Not listed yet: it is kept while models are still to come.
        let p = crate::app::StubProvider::codex()
            .with_models(models)
            .with_late_models(&[&["late"]]);
        for effort in [Effort::Default, Effort::High] {
            let late = ("late".to_string(), effort);
            assert_eq!(initial_choice(&p, Some(&late)), late);
        }
    }

    #[test]
    fn the_dialog_opens_on_the_saved_choice_and_start_sends_and_saves_it() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let dir = dir();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
        app.cmd_tx = tx;
        let vm = crate::chat::composer::test_support::vm(String::new());
        let id = vm.session.id;
        app.sessions.insert(id, vm);
        let models = app.provider(ProviderId::Claude).unwrap().models();
        let first = models[0].id.clone();
        app.review_prefs
            .insert(ProviderId::Claude, (first.clone(), Effort::High));
        app.open_review_modal(id, ProviderId::Claude);
        let m = app.review_modal.as_ref().unwrap();
        assert_eq!(
            (m.model_id.as_str(), m.effort),
            (first.as_str(), Effort::High)
        );

        // A saved model the provider dropped starts on its default.
        app.review_prefs
            .insert(ProviderId::Claude, ("gone".into(), Effort::High));
        app.open_review_modal(id, ProviderId::Claude);
        let m = app.review_modal.as_ref().unwrap();
        assert_eq!(
            (m.model_id.as_str(), m.effort),
            (first.as_str(), Effort::Default)
        );

        // Enter starts the review with what the dialog holds, and remembers it.
        app.review_modal.as_mut().unwrap().effort = Effort::Low;
        let enter = egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 700.0),
                )),
                events,
                ..Default::default()
            };
            ctx.run_pass(input, |ctx| show(app, ctx))
                .textures_delta
                .clear();
        };
        frame(&mut app, vec![]);
        assert!(cmds.try_recv().is_err(), "nothing starts by itself");
        frame(&mut app, vec![enter]);
        // Stays open until `DiffReviewStarted` confirms a diff exists, or a warning shows inline.
        assert!(app.review_modal.as_ref().is_some_and(|m| m.starting));
        // Sent once the instructions are read, off the UI thread.
        let sent = std::time::Instant::now();
        let cmd = loop {
            match cmds.try_recv() {
                Ok(cmd) => break cmd,
                Err(_) if sent.elapsed() < std::time::Duration::from_secs(5) => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(e) => panic!("the review was not sent: {e}"),
            }
        };
        match cmd {
            ManagerCmd::ReviewDiff {
                session_id,
                provider,
                model_id,
                effort,
                instructions,
                ..
            } => {
                assert_eq!((session_id, provider), (id, ProviderId::Claude));
                assert_eq!((model_id, effort), (Some(first.clone()), Some(Effort::Low)));
                // No settings file here: the bundled instructions.
                assert_eq!(
                    instructions.as_deref(),
                    Some(config::BUNDLED_DIFF_REVIEW_PROMPT)
                );
            }
            _ => panic!("not a review"),
        }
        assert_eq!(
            app.review_prefs.get(&ProviderId::Claude),
            Some(&(first, Effort::Low))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Presses Enter in the dialog and returns the review it sent.
    fn start_with_enter(
        app: &mut App,
        ctx: &egui::Context,
        cmds: &mut tokio::sync::mpsc::UnboundedReceiver<ManagerCmd>,
    ) -> ReviewScope {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 700.0),
            )),
            events: vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        ctx.run_pass(input, |ctx| show(app, ctx))
            .textures_delta
            .clear();
        let sent = std::time::Instant::now();
        loop {
            match cmds.try_recv() {
                Ok(ManagerCmd::ReviewDiff { scope, .. }) => return scope,
                Ok(_) => {}
                Err(_) if sent.elapsed() < std::time::Duration::from_secs(5) => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(e) => panic!("the review was not sent: {e}"),
            }
        }
    }

    #[test]
    fn a_review_covers_the_sessions_files_unless_the_whole_tree_is_chosen() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let dir = dir();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
        app.cmd_tx = tx;
        let mut vm = crate::chat::composer::test_support::vm(String::new());
        let id = vm.session.id;
        let file = |name: &str| crate::chat::turn_files::TurnFile {
            path: name.into(),
            added: 1,
            removed: 0,
            old: String::new(),
            new: "x".into(),
            ..Default::default()
        };
        // Two turns, one file in both: it counts once, and the list is sorted.
        for files in [vec![file("b.rs"), file("a.rs")], vec![file("b.rs")]] {
            vm.turn_files.insert(
                uuid::Uuid::new_v4(),
                crate::chat::turn_files::TurnChanges {
                    files,
                    ..Default::default()
                },
            );
        }
        app.sessions.insert(id, vm);

        // From the header or a turn card: the session's files.
        app.open_review_modal(id, ProviderId::Claude);
        let m = app.review_modal.as_ref().unwrap();
        assert_eq!((m.session_files, m.whole_tree), (2, false));
        let scope = start_with_enter(&mut app, &ctx, &mut cmds);
        assert_eq!(
            scope,
            ReviewScope::Session(vec!["a.rs".into(), "b.rs".into()])
        );

        // From the Git Changes list, which shows everything: the whole tree.
        app.open_review_for(id, ProviderId::Claude);
        assert!(app.review_modal.as_ref().unwrap().whole_tree);
        assert_eq!(
            start_with_enter(&mut app, &ctx, &mut cmds),
            ReviewScope::WorkingTree
        );

        // The toggle is the user's: turning it on from the session's own dialog works too.
        app.open_review_modal(id, ProviderId::Claude);
        app.review_modal.as_mut().unwrap().whole_tree = true;
        assert_eq!(
            start_with_enter(&mut app, &ctx, &mut cmds),
            ReviewScope::WorkingTree
        );

        // A session with no known file has nothing to scope by, and no toggle to show.
        let bare = crate::chat::composer::test_support::vm(String::new());
        let bare_id = bare.session.id;
        app.sessions.insert(bare_id, bare);
        app.open_review_modal(bare_id, ProviderId::Claude);
        assert_eq!(app.review_modal.as_ref().unwrap().session_files, 0);
        assert_eq!(
            start_with_enter(&mut app, &ctx, &mut cmds),
            ReviewScope::Session(Vec::new())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
