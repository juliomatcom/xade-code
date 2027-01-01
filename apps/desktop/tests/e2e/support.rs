#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Once;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers, PointerButton, Pos2, Vec2};
use xade_core::{AgentProvider, Effort, Role};

use crate::fake_provider::FakeProvider;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use tokio::sync::Notify;
use xade::{icons, App};

/// Keeps the app away from the machine it runs on: no real `claude` or `agy` is found (so no
/// provider starts and no history is imported), and nothing is read from or written to the real
/// home folder. Set once, before any app starts.
fn isolate() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let home = std::env::temp_dir().join(format!("xade-e2e-home-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        std::env::set_var("HOME", &home);
        std::env::set_var("PATH", "/usr/bin:/bin");
        // The mocked model answers at once, so a turn must not start without its snapshot.
        xade::set_snapshot_wait(Duration::from_secs(10));
    });
}

/// How long a wait for background work may take before the test gives up.
const WAIT_LIMIT: Duration = Duration::from_secs(20);

/// A running Xade Code on a workspace folder holding some files.
pub struct Xade {
    pub ui: Harness<'static, App>,
    dir: PathBuf,
    /// The mocked model's gate (see `advance`).
    gate: Arc<Notify>,
    prompts: Arc<Mutex<Vec<String>>>,
    /// The Local provider, when the app was started with one.
    pub local: Option<Arc<xade_local::LocalProvider>>,
    /// For each model process, whether it was given the `computer` tool.
    pub spawned_with_computer: Arc<Mutex<Vec<bool>>>,
    /// The model and thinking level each model process was started with.
    pub spawned_with_model: Arc<Mutex<Vec<(String, Effort)>>>,
    // The session manager runs on this; it must outlive the window.
    rt: tokio::runtime::Runtime,
    /// Keep `dir` when this app is dropped for a restart on the same data folder.
    keep_dir: bool,
}

/// Sets up the workspace folder before the app launches (see `Xade::start_prepared`).
type Prepare<'a> = Box<dyn FnOnce(&Path) + 'a>;

/// Builds the Local provider over Xade Code's data folder.
type LocalBuilder = Box<dyn FnOnce(&Path) -> Arc<xade_local::LocalProvider>>;

/// Sessions a CLI already has: their title and messages.
pub type History = &'static [(&'static str, &'static [(Role, &'static str)])];

impl Xade {
    /// Starts the app on a new workspace with `files` in it, in a window of `size`, over a
    /// mocked model with no history.
    pub fn start(files: &[(&str, &str)], size: impl Into<Vec2>) -> Self {
        Self::start_with(files, size, &[])
    }

    /// Like `start`, with the mocked model already holding `history` sessions (title, messages)
    /// in the workspace, to be imported on startup like a real provider's.
    pub fn start_with(
        files: &[(&str, &str)],
        size: impl Into<Vec2>,
        history: &[(&str, &[(Role, &str)])],
    ) -> Self {
        Self::build(files, size, history, None, None, None, None)
    }

    /// Like `start_with`, over a data folder that already holds `settings` as its `settings.json`.
    pub fn start_with_history_and_settings(
        files: &[(&str, &str)],
        size: impl Into<Vec2>,
        history: &[(&str, &[(Role, &str)])],
        settings: &str,
    ) -> Self {
        Self::build(files, size, history, None, Some(settings), None, None)
    }

    /// Like `start`, over a data folder that already holds `settings` as its `settings.json`.
    pub fn start_with_settings(size: impl Into<Vec2>, settings: &str) -> Self {
        Self::build(&[], size, &[], None, Some(settings), None, None)
    }

    /// Like `start`, with a Local provider built over the data folder by `local`: the way a test
    /// seeds models and fakes the hardware, with no network and no real server.
    pub fn start_with_local(
        files: &[(&str, &str)],
        size: impl Into<Vec2>,
        local: impl FnOnce(&Path) -> Arc<xade_local::LocalProvider> + 'static,
    ) -> Self {
        Self::build(files, size, &[], Some(Box::new(local)), None, None, None)
    }

    /// Like `start`, with a model that offers Computer Use, run by `computer`.
    pub fn start_with_computer(
        size: impl Into<Vec2>,
        computer: xade_computer::ComputerController,
    ) -> Self {
        Self::build(&[], size, &[], None, None, Some(computer), None)
    }

    /// Like `start`, with voice input recording and transcribing through `voice` instead of a
    /// real microphone and `whisper-cli`.
    pub fn start_with_voice(size: impl Into<Vec2>, voice: xade::voice::VoiceFakes) -> Self {
        Self::build(&[], size, &[], None, None, None, Some(voice))
    }

    /// Starts the app as the very first launch: a new, empty data folder (no settings, no saved
    /// windows, no Xade sessions), over the mocked Claude and Codex and a Local AI with nothing
    /// set up. Each CLI is `None` when it is not on this computer, else the sessions it already
    /// has in the project folder. `open` starts it on that folder, as `xade .` does.
    pub fn start_first_time(claude: Option<History>, codex: Option<History>, open: bool) -> Self {
        isolate();
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("xade-e2e-{}", uuid::Uuid::new_v4()));
        let workspace = dir.join("my-project");
        std::fs::create_dir_all(&workspace).unwrap();
        let workspace = std::fs::canonicalize(workspace).unwrap();
        let mut provider = FakeProvider::new(&workspace, claude.unwrap_or_default());
        provider.not_installed = claude.is_none();
        let mut other = FakeProvider::codex_with(&workspace, codex.unwrap_or_default());
        other.not_installed = codex.is_none();
        let spawned_with_computer = provider.spawned_with_computer.clone();
        let spawned_with_model = provider.spawned_with_model.clone();
        let gate = provider.gate.clone();
        let prompts = provider.prompts.clone();
        xade::i18n::assume_system_locale(xade::i18n::Locale::En);
        let models = xade_local::LocalModelStore::new(dir.join("data/local_models"));
        let local = Arc::new(xade_local::LocalProvider::new(Arc::new(models)));
        let providers: Vec<Arc<dyn AgentProvider>> =
            vec![Arc::new(provider), Arc::new(other), local.clone()];
        let (rt, mut launch) =
            xade::backend_with(&dir.join("data"), providers).expect("backend starts");
        launch.local = Some(local.clone());
        let builder = Harness::builder()
            .with_size([1280.0, 800.0])
            .with_theme(egui::Theme::Dark)
            .with_max_steps(16)
            .with_accessibility_check(false);
        let ui = builder.build_eframe(|cc| launch.into_app(cc, open.then_some(workspace)));
        Xade {
            ui,
            dir,
            gate,
            prompts,
            local: Some(local),
            spawned_with_computer,
            spawned_with_model,
            rt,
            keep_dir: false,
        }
    }

    /// Like `start`, after `prepare` has been given the workspace folder (its parent holds the
    /// data folder and is free for things outside the workspace) and before the app launches,
    /// so whatever it sets up, such as git repositories, is there for the app's own startup work.
    pub fn start_prepared(
        files: &[(&str, &str)],
        size: impl Into<Vec2>,
        prepare: impl FnOnce(&Path),
    ) -> Self {
        Self::build_prepared(
            Some(Box::new(prepare)),
            files,
            size,
            &[],
            None,
            None,
            None,
            None,
            false,
            egui::Theme::Dark,
            1.0,
        )
    }

    /// Like `start_prepared`, drawn by the GPU renderer, so `ui.render()` gives the pixels.
    pub fn start_prepared_rendered(
        files: &[(&str, &str)],
        size: impl Into<Vec2>,
        prepare: impl FnOnce(&Path),
    ) -> Self {
        Self::build_prepared(
            Some(Box::new(prepare)),
            files,
            size,
            &[],
            None,
            None,
            None,
            None,
            true,
            egui::Theme::Dark,
            1.0,
        )
    }

    /// Like `start_prepared_rendered`, over a data folder that already holds `settings` as its
    /// `settings.json`.
    pub fn start_prepared_rendered_with_settings(
        files: &[(&str, &str)],
        size: impl Into<Vec2>,
        theme: egui::Theme,
        settings: &str,
        prepare: impl FnOnce(&Path),
    ) -> Self {
        Self::build_prepared(
            Some(Box::new(prepare)),
            files,
            size,
            &[],
            None,
            Some(settings),
            None,
            None,
            true,
            theme,
            1.0,
        )
    }

    /// Like `start_prepared_rendered_with_settings`, at a HiDPI `pixels_per_point` scale.
    pub fn start_prepared_rendered_at_scale(
        files: &[(&str, &str)],
        size: impl Into<Vec2>,
        theme: egui::Theme,
        settings: &str,
        pixels_per_point: f32,
    ) -> Self {
        Self::build_prepared(
            None,
            files,
            size,
            &[],
            None,
            Some(settings),
            None,
            None,
            true,
            theme,
            pixels_per_point,
        )
    }

    /// Like `start_prepared_rendered_with_settings`, with imported session history.
    pub fn start_prepared_rendered_with_history(
        files: &[(&str, &str)],
        size: impl Into<Vec2>,
        history: &[(&str, &[(Role, &str)])],
        theme: egui::Theme,
        settings: &str,
    ) -> Self {
        Self::build_prepared(
            None,
            files,
            size,
            history,
            None,
            Some(settings),
            None,
            None,
            true,
            theme,
            1.0,
        )
    }

    /// Closes this app and starts a new one over the same data folder and workspace.
    pub fn restart(mut self, size: impl Into<Vec2>) -> Self {
        self.ui.state_mut().shut_down();
        self.keep_dir = true;
        let dir = self.dir.clone();
        let workspace = std::fs::canonicalize(dir.join("workspace")).expect("workspace");
        drop(self);
        Self::resume_existing(dir, workspace, size)
    }

    fn resume_existing(dir: PathBuf, workspace: PathBuf, size: impl Into<Vec2>) -> Self {
        Self::launch(dir, FakeProvider::new(&workspace, &[]), None, None, size)
    }

    /// Like `start`, with a second mocked model of another provider, named "Fake Codex", whose
    /// prompts and starts land in the same lists.
    pub fn start_with_codex(size: impl Into<Vec2>) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("xade-e2e-{}", uuid::Uuid::new_v4()));
        let workspace = dir.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let workspace = std::fs::canonicalize(workspace).unwrap();
        let provider = FakeProvider::new(&workspace, &[]);
        let mut codex = FakeProvider::codex(&workspace);
        codex.prompts = provider.prompts.clone();
        codex.spawned_with_model = provider.spawned_with_model.clone();
        let mut xade = Self::launch(dir, provider, Some(codex), Some(workspace), size);
        xade.wait_until_open();
        xade
    }

    fn launch(
        dir: PathBuf,
        provider: FakeProvider,
        also: Option<FakeProvider>,
        open: Option<PathBuf>,
        size: impl Into<Vec2>,
    ) -> Self {
        isolate();
        let spawned_with_computer = provider.spawned_with_computer.clone();
        let spawned_with_model = provider.spawned_with_model.clone();
        let gate = provider.gate.clone();
        let prompts = provider.prompts.clone();
        let providers: Vec<Arc<dyn AgentProvider>> = std::iter::once(provider)
            .chain(also)
            .map(|p| Arc::new(p) as Arc<dyn AgentProvider>)
            .collect();
        xade::i18n::assume_system_locale(xade::i18n::Locale::En);
        let (rt, launch) =
            xade::backend_with(&dir.join("data"), providers).expect("backend starts");
        let ui = Harness::builder()
            .with_size(size)
            .with_theme(egui::Theme::Dark)
            .with_max_steps(16)
            .with_accessibility_check(false)
            .build_eframe(|cc| launch.into_app(cc, open));
        Xade {
            ui,
            dir,
            gate,
            prompts,
            local: None,
            spawned_with_computer,
            spawned_with_model,
            rt,
            keep_dir: false,
        }
    }

    fn build(
        files: &[(&str, &str)],
        size: impl Into<Vec2>,
        history: &[(&str, &[(Role, &str)])],
        local: Option<LocalBuilder>,
        settings: Option<&str>,
        computer: Option<xade_computer::ComputerController>,
        voice: Option<xade::voice::VoiceFakes>,
    ) -> Self {
        Self::build_prepared(
            None,
            files,
            size,
            history,
            local,
            settings,
            computer,
            voice,
            false,
            egui::Theme::Dark,
            1.0,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build_prepared(
        prepare: Option<Prepare<'_>>,
        files: &[(&str, &str)],
        size: impl Into<Vec2>,
        history: &[(&str, &[(Role, &str)])],
        local: Option<LocalBuilder>,
        settings: Option<&str>,
        computer: Option<xade_computer::ComputerController>,
        voice: Option<xade::voice::VoiceFakes>,
        render: bool,
        theme: egui::Theme,
        pixels_per_point: f32,
    ) -> Self {
        isolate();
        // Under the target dir, not the system temp dir: imports skip temp dirs.
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("xade-e2e-{}", uuid::Uuid::new_v4()));
        let workspace = dir.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        // The folder as `xade <folder>` resolves it, so history lands in the same workspace.
        let workspace = std::fs::canonicalize(workspace).unwrap();
        for (name, text) in files {
            let p = workspace.join(name);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(p, text).unwrap();
        }
        if let Some(prepare) = prepare {
            prepare(&workspace);
        }
        let mut provider = FakeProvider::new(&workspace, history);
        provider.computer_use = computer.is_some();
        let spawned_with_computer = provider.spawned_with_computer.clone();
        let spawned_with_model = provider.spawned_with_model.clone();
        let gate = provider.gate.clone();
        let prompts = provider.prompts.clone();
        let mut providers: Vec<Arc<dyn AgentProvider>> = vec![Arc::new(provider)];
        let local = local.map(|build| build(&dir.join("data")));
        if let Some(local) = &local {
            providers.push(local.clone());
        }
        // Labels are matched in English whatever the machine's language (`language: "auto"`).
        xade::i18n::assume_system_locale(xade::i18n::Locale::En);
        if let Some(settings) = settings {
            let data = dir.join("data");
            std::fs::create_dir_all(&data).unwrap();
            std::fs::write(data.join("settings.json"), settings).unwrap();
            // Otherwise the first launch takes these for an older version's and shows its notes.
            let seen = r#"{"appearance": 3, "seen_version": "999.0.0"}"#;
            std::fs::write(data.join("ui_state.json"), seen).unwrap();
        }
        let (rt, mut launch) =
            xade::backend_with(&dir.join("data"), providers).expect("backend starts");
        launch.local = local.clone();
        launch.computer = computer;
        launch.voice = voice;
        let builder = Harness::builder()
            .with_size(size)
            .with_theme(theme)
            .with_pixels_per_point(pixels_per_point)
            // Background tasks (git, tree, running polls) wake the UI via `Bridge::send`, so a
            // transition can take more than kittest's default 4 frames to settle.
            .with_max_steps(16)
            // The top bar's combo box has no accessible name yet; that is not what is tested.
            .with_accessibility_check(false);
        let builder = if render { builder.wgpu() } else { builder };
        let ui = builder.build_eframe(|cc| launch.into_app(cc, Some(workspace)));
        let mut xade = Xade {
            ui,
            dir,
            gate,
            prompts,
            local,
            spawned_with_computer,
            spawned_with_model,
            rt,
            keep_dir: false,
        };
        xade.wait_until_open();
        xade
    }

    /// The workspace is added by a background task; every flow starts once its session window
    /// is up and the top bar has enabled the workspace actions.
    pub fn wait_until_open(&mut self) {
        self.wait_for("the workspace's session window", |ui| {
            ui.query_by_label(&icons::with(
                icons::AUTO,
                xade::i18n::EN.chat.composer_auto_off,
            ))
            .is_some()
                && ui
                    .query_by_label(xade::i18n::EN.windows.top_team)
                    .is_some_and(|n| !n.accesskit_node().is_disabled())
        });
    }

    /// The runtime the session manager runs on, for a test that starts background work itself.
    pub fn rt(&self) -> &tokio::runtime::Runtime {
        &self.rt
    }

    /// Frames until nothing asks for another one right away. A reply's text shows before its turn
    /// ends, and the spinners repaint until then, so this waits in real time, not only in frames.
    pub fn settle(&mut self) {
        let start = Instant::now();
        while self.ui.run_ok().is_none() {
            if start.elapsed() >= WAIT_LIMIT {
                // Fails naming what keeps repainting.
                self.ui.run();
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits for something that arrives from a background task, such as the file list behind
    /// Cmd+P. The budget is generous on purpose: every test runs its own app, each with a
    /// tokio runtime of its own, so a loaded machine can stall one of them for seconds without
    /// anything being wrong. A test that passes never spends it.
    pub fn wait_for(&mut self, what: &str, done: impl Fn(&Harness<'static, App>) -> bool) {
        self.wait_up_to(WAIT_LIMIT, what, done);
    }

    /// Like `wait_for` with its own `limit`, only for work known to be slow, such as the first
    /// SVG, which waits for a scan of the system fonts (slow in a debug build on CI).
    pub fn wait_up_to(
        &mut self,
        limit: Duration,
        what: &str,
        done: impl Fn(&Harness<'static, App>) -> bool,
    ) {
        let start = Instant::now();
        while !done(&self.ui) {
            assert!(start.elapsed() < limit, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
            // Background work may keep requesting repaints while we wait; the loop's time limit
            // bounds it, so exceeding `max_steps` on one tick is not a failure.
            self.ui.run_ok();
        }
    }

    pub fn press(&mut self, modifiers: Modifiers, key: Key) {
        self.ui.key_press_modifiers(modifiers, key);
        self.settle();
    }

    /// Like `press`, for a key that starts something which keeps repainting (a streaming
    /// turn), so the frames never settle.
    pub fn send(&mut self, modifiers: Modifiers, key: Key) {
        self.ui.key_press_modifiers(modifiers, key);
        self.ui.run_ok();
    }

    /// Lets the mocked model stream its next chunk.
    pub fn advance(&self) {
        self.gate.notify_one();
    }

    /// Writes `text` in the chat box of the session window, as a person does: click it, type.
    pub fn write(&mut self, text: &str) {
        self.ui
            .get_by_role(egui::accesskit::Role::MultilineTextInput)
            .click();
        self.settle();
        self.type_text(text);
    }

    /// Like `write`, in the window that shows `label` (when several session windows are open).
    pub fn write_where(&mut self, label: &str, text: &str) {
        let x = self.ui.get_by_label(label).rect().center().x;
        let boxes = self
            .ui
            .get_all_by_role(egui::accesskit::Role::MultilineTextInput);
        boxes
            .into_iter()
            .find(|b| b.rect().x_range().contains(x))
            .expect("a chat box in that window")
            .click();
        self.settle();
        self.type_text(text);
    }

    /// Drags the primary button from `from` to `to`, a frame per step as a hand does.
    pub fn drag(&mut self, from: Pos2, to: Pos2) {
        self.ui.event(Event::PointerMoved(from));
        self.ui.step();
        self.button(from, PointerButton::Primary, true);
        self.ui.event(Event::PointerMoved(to));
        self.ui.step();
        self.button(to, PointerButton::Primary, false);
        self.settle();
    }

    /// Switches the sidebar to its Files tab and expands its workspace tree.
    pub fn open_files(&mut self) {
        self.ui
            .get_by_label_contains(xade::i18n::EN.windows.sidebar_tab_files)
            .click();
        self.settle();
        self.ui.get_by_label_contains("workspace  (").click();
        self.settle();
    }

    /// Opens a file of the tree in a window of its own, beside the focused one, from its menu.
    pub fn open_in_new_window(&mut self, file: &str) {
        let row = self
            .ui
            .get_by_role_and_label(egui::accesskit::Role::TreeItem, file);
        let at = row.rect().center();
        self.right_click(at);
        self.ui
            .get_by_label(&xade::icons::with(
                xade::icons::EXTERNAL_LINK,
                xade::i18n::EN.windows.open_in_new_window,
            ))
            .click();
        self.settle();
    }

    pub fn click_at(&mut self, at: Pos2) {
        self.ui.event(Event::PointerMoved(at));
        self.ui.step();
        self.button(at, PointerButton::Primary, true);
        self.button(at, PointerButton::Primary, false);
        self.settle();
    }

    pub fn right_click(&mut self, at: Pos2) {
        self.ui.event(Event::PointerMoved(at));
        self.ui.step();
        self.button(at, PointerButton::Secondary, true);
        self.button(at, PointerButton::Secondary, false);
        self.settle();
    }

    fn button(&mut self, pos: Pos2, button: PointerButton, pressed: bool) {
        self.ui.event(Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        });
        self.ui.step();
    }

    /// Clicks the button `label` and returns the text it put on the clipboard.
    pub fn click_copying(&mut self, label: &str) -> Option<String> {
        self.ui.get_by_label_contains(label).click();
        for _ in 0..6 {
            self.ui.step();
            for command in &self.ui.output().platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    return Some(text.clone());
                }
            }
        }
        None
    }

    /// Clicks the control labelled `label` and returns the address it asked the system to open (the
    /// harness never opens a browser), if any.
    pub fn click_opening(&mut self, label: &str) -> Option<String> {
        self.ui.get_by_label_contains(label).click();
        for _ in 0..6 {
            self.ui.step();
            for command in &self.ui.output().platform_output.commands {
                if let egui::OutputCommand::OpenUrl(open) = command {
                    return Some(open.url.clone());
                }
            }
        }
        None
    }

    /// What the chat box holds.
    pub fn draft(&self) -> String {
        self.ui
            .get_by_role(egui::accesskit::Role::MultilineTextInput)
            .accesskit_node()
            .value()
            .unwrap_or_default()
    }

    pub fn type_text(&mut self, text: &str) {
        self.ui.event(Event::Text(text.to_string()));
        self.settle();
    }

    /// The global memory file's text; empty when there is none.
    pub fn global_memory(&self) -> String {
        std::fs::read_to_string(self.dir.join("data/memory/global.md")).unwrap_or_default()
    }

    /// The workspace memory file's text; empty when there is none.
    pub fn workspace_memory(&self) -> String {
        std::fs::read_dir(self.dir.join("data/memory"))
            .into_iter()
            .flatten()
            .map(|e| e.unwrap().path())
            .find(|p| {
                let name = p.file_name().unwrap().to_string_lossy().into_owned();
                name.starts_with("workspace-")
            })
            .map(|p| std::fs::read_to_string(p).unwrap())
            .unwrap_or_default()
    }

    /// Every prompt the mocked model received.
    /// A shared handle on the prompts, for closures that cannot borrow `self`.
    pub fn prompts_handle(&self) -> Arc<Mutex<Vec<String>>> {
        self.prompts.clone()
    }

    pub fn prompts(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }

    /// The text of the file called `name` in each saved team's folder that has one.
    pub fn team_files(&self, name: &str) -> Vec<String> {
        std::fs::read_dir(self.dir.join("data/teams"))
            .into_iter()
            .flatten()
            .filter_map(|e| std::fs::read_to_string(e.unwrap().path().join(name)).ok())
            .collect()
    }

    /// The text of each team memory file.
    pub fn team_memories(&self) -> Vec<String> {
        std::fs::read_dir(self.dir.join("data/memory"))
            .into_iter()
            .flatten()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                let name = p.file_name().unwrap().to_string_lossy().into_owned();
                name.starts_with("team-")
            })
            .map(|p| std::fs::read_to_string(p).unwrap())
            .collect()
    }

    /// Waits like `wait_for`, for something outside the window such as a file.
    pub fn wait_until(&mut self, what: &str, done: impl Fn(&Xade) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(start.elapsed() < WAIT_LIMIT, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
            self.ui.run_ok();
        }
    }

    /// Clicks the field known by `label` (its hint) and types `text`.
    pub fn fill(&mut self, label: &str, text: &str) {
        self.ui.get_by_label(label).click();
        self.settle();
        self.type_text(text);
    }

    /// Opens the new-team dialog from the top bar: the team button does it while no team is saved,
    /// and the menu beside it afterwards.
    pub fn open_new_team(&mut self) {
        let t = &xade::i18n::EN.windows;
        self.settle();
        if self.ui.query_by_label(t.top_team_menu).is_some() {
            self.ui.get_by_label(t.top_team_menu).click();
            self.settle();
            let item = icons::with(icons::PLUS, t.top_team_menu_new);
            self.ui
                .get_by_role_and_label(egui::accesskit::Role::Button, &item)
                .click();
        } else {
            self.ui.get_by_label(t.top_team).click();
        }
        self.settle();
    }

    /// Picks a starter template by name in the New Multi-Session dialog.
    pub fn pick_starter_template(&mut self, name: &str) {
        self.settle();
        self.ui
            .get_all_by_label_contains(name)
            .last()
            .unwrap_or_else(|| panic!("the {name:?} starter template"))
            .click();
        self.settle();
    }

    /// Writes a file into Xade Code's data folder, such as `settings.json`.
    pub fn write_data(&self, name: &str, text: &str) {
        let path = self.dir.join("data").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// The text of Xade Code's data folder file `name`, if it exists.
    /// A path inside the app's data folder.
    pub fn data_path(&self, rel: &str) -> PathBuf {
        self.dir.join("data").join(rel)
    }

    pub fn read_data(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.join("data").join(name)).ok()
    }

    /// Runs `git` in the workspace; false when it failed or is not installed.
    pub fn git(&self, args: &[&str]) -> bool {
        std::process::Command::new("git")
            .arg("-C")
            .arg(self.dir.join("workspace"))
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    /// The text of the workspace file called `name`, if it exists.
    pub fn read_file(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.join("workspace").join(name)).ok()
    }

    /// Writes a binary file (such as an image) into the workspace folder.
    pub fn write_file(&self, name: &str, bytes: &[u8]) {
        std::fs::write(self.dir.join("workspace").join(name), bytes).unwrap();
    }
}

impl Drop for Xade {
    fn drop(&mut self) {
        if !self.keep_dir {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// A table whose cells are long sentences, as a model writes them.
/// Nodes labeled `label`, leaving out window tabs: a tab carries its window's title, which
/// is often the very text a test looks for in the chat.
pub fn in_content<'a>(
    ui: &'a Harness<'static, App>,
    label: &'a str,
) -> Vec<egui_kittest::Node<'a>> {
    ui.query_all_by_label(label)
        .filter(|n| {
            !matches!(
                n.accesskit_node().role(),
                egui::accesskit::Role::Tab | egui::accesskit::Role::Button
            )
        })
        .collect()
}

pub fn wide_table() -> String {
    let cell = "a sentence that is long enough to need several lines in a narrow window ";
    format!(
        "Results:\n\n| Use case | Status | Evidence |\n|---|---|---|\n| {} | PASS | {} |\n| short | NOT COMPLETED | {} |",
        cell.repeat(6),
        cell.repeat(6),
        cell.repeat(3),
    )
}
