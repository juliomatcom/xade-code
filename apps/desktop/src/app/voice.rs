//! Voice input, app side: the one microphone, the transcription queue and the speech engine.
//!
//! A composer only shows what the shared `VoiceHub` says and leaves `Request`s in it (see
//! `chat/composer/voice.rs`); `poll_voice` takes them each frame. Nothing here blocks the frame:
//! the microphone opens, stops and cancels on blocking tasks, the transcription runs on the
//! `VoiceWorker`'s thread, and each outcome comes back as a `UiMsg` tagged with the recording's
//! generation, so an answer that arrives after a cancel is dropped.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::*;
use crate::chat::composer::voice::{Phase, Request, VoiceHub, HISTORY};
use crate::voice::capture::{
    cpal_factory, default_input_name, AudioSource, CaptureDiag, SourceFactory,
};
use crate::voice::models::{self, ModelPreset};
use crate::voice::runtime;
use crate::voice::{
    Transcriber, VoiceError, VoiceFakes, VoiceJob, VoiceWorker, WhisperCliTranscriber,
};

/// The worker owner of every job the desktop window submits (a phone has its own).
const OWNER: &str = "desktop";
/// How often the wave takes a new sample, and the screen redraws while recording.
const SAMPLE_EVERY: Duration = Duration::from_millis(33);
/// How often a download reports its progress.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);

/// What the speech engine has on this computer; `None` in `VoiceApp::engine` while it is checked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EngineStatus {
    /// The `whisper-cli` that will run.
    pub cli: Option<PathBuf>,
    /// The model file `voice.model` names, when it is there.
    pub model: Option<PathBuf>,
    /// The presets whose file is downloaded.
    pub downloaded: Vec<&'static str>,
}

impl EngineStatus {
    pub fn ready(&self) -> bool {
        self.cli.is_some() && self.model.is_some()
    }
}

/// What `Download::preset` says when the download is the speech engine, not a model.
pub const ENGINE_DOWNLOAD: &str = "whisper-cli";

/// A model download (or the engine's install) in progress; only one runs at a time.
pub struct Download {
    pub preset: &'static str,
    pub done: u64,
    pub total: u64,
    pub cancel: Arc<AtomicBool>,
}

/// A download's news.
pub enum DownloadMsg {
    Progress {
        preset: &'static str,
        done: u64,
        total: u64,
    },
    Finished {
        preset: &'static str,
        result: Result<(), VoiceError>,
    },
}

/// The setup dialog's live microphone test: what the open microphone reports, read each frame.
#[derive(Default)]
pub struct MicTest {
    /// Opening or listening: the test holds the microphone.
    pub running: bool,
    /// The microphone is still opening.
    pub opening: bool,
    pub level: f32,
    pub elapsed: Duration,
    pub diag: Option<CaptureDiag>,
    /// Why the test could not start.
    pub error: Option<String>,
}

/// Everything the app keeps for voice input.
pub struct VoiceApp {
    pub hub: VoiceHub,
    /// The queue every transcription goes through (the desktop's and, later, a phone's).
    pub worker: Arc<VoiceWorker>,
    source_factory: SourceFactory,
    /// A test put fakes in: the engine is always ready and never rechecked.
    fake: bool,
    pub engine: Option<EngineStatus>,
    engine_gen: u64,
    /// Counts recordings; a message of an older one is stale.
    gen: u64,
    source: Option<Box<dyn AudioSource>>,
    /// The transcription running for the app: its window and recording.
    job: Option<(WindowKind, u64)>,
    /// The last recording, kept in memory while a failed transcription may be retried.
    pub(crate) last: Option<(WindowKind, Arc<Vec<u8>>)>,
    /// What the phone is told about voice input; follows the engine and the language setting.
    ready: tokio::sync::watch::Sender<crate::remote::voice::VoiceState>,
    sampled: Instant,
    pub setup_open: bool,
    /// The microphone test of the setup dialog.
    pub test: MicTest,
    test_source: Option<Box<dyn AudioSource>>,
    /// Counts tests; the answer of an older one is stale.
    test_gen: u64,
    /// The system's default input device, asked when the setup dialog opens.
    pub default_input: Option<String>,
    pub download: Option<Download>,
    pub download_error: Option<String>,
    /// Why installing the speech engine failed.
    pub engine_error: Option<String>,
    /// A model the user asked for while the engine was missing: it follows the engine's install.
    pending_model: Option<&'static ModelPreset>,
    data_dir: PathBuf,
}

impl VoiceApp {
    pub fn new(ctx: &egui::Context, data_dir: PathBuf) -> Self {
        Self {
            hub: VoiceHub::install(ctx),
            worker: Arc::new(VoiceWorker::unconfigured()),
            source_factory: cpal_factory(),
            fake: false,
            engine: None,
            engine_gen: 0,
            gen: 0,
            ready: tokio::sync::watch::channel(Default::default()).0,
            source: None,
            job: None,
            last: None,
            sampled: Instant::now(),
            setup_open: false,
            test: MicTest::default(),
            test_source: None,
            test_gen: 0,
            default_input: None,
            download: None,
            download_error: None,
            engine_error: None,
            pending_model: None,
            data_dir,
        }
    }

    /// Swaps the microphone and the transcriber for `fakes`: a test's way in.
    pub fn with_fakes(&mut self, fakes: VoiceFakes) {
        self.source_factory = fakes.source;
        self.worker.set_transcriber(fakes.transcriber);
        self.fake = true;
        self.default_input = Some("Fake Microphone".into());
        self.engine = Some(EngineStatus {
            cli: Some(PathBuf::from("fake-whisper-cli")),
            model: Some(PathBuf::from("fake-model.bin")),
            downloaded: Vec::new(),
        });
    }

    /// The worker and readiness the Remote Relay hands the phone's recordings to.
    pub fn link(&self) -> crate::remote::voice::VoiceLink {
        crate::remote::voice::VoiceLink {
            worker: self.worker.clone(),
            state: self.ready.subscribe(),
        }
    }

    pub fn engine_ready(&self) -> bool {
        self.engine.as_ref().is_some_and(EngineStatus::ready)
    }

    /// Whether the microphone is free.
    pub fn idle(&self) -> bool {
        matches!(self.hub.lock().phase, Phase::Idle)
    }

    fn recording(&self) -> bool {
        matches!(self.hub.lock().phase, Phase::Recording { .. })
    }
}

/// Whether a model download must install the engine first: the check found no program and there
/// is a build to download for this system. An engine not checked yet is not assumed missing.
fn engine_first(engine: Option<&EngineStatus>, can_install: bool) -> bool {
    can_install && engine.is_some_and(|e| e.cli.is_none())
}

/// `existing` and the dictated `text` as one input: a space between them unless one is there.
pub fn join_text(existing: &str, text: &str) -> String {
    let text = text.trim();
    if existing.is_empty() {
        text.to_string()
    } else if existing.ends_with(char::is_whitespace) {
        format!("{existing}{text}")
    } else {
        format!("{existing} {text}")
    }
}

impl App {
    // ----- the engine -----

    /// Looks for `whisper-cli` and the model off the UI thread; the answer is `UiMsg::VoiceEngine`.
    pub(crate) fn check_voice_engine(&mut self) {
        if self.voice.fake {
            return;
        }
        self.voice.engine_gen += 1;
        let gen = self.voice.engine_gen;
        let (cli, model, dir) = (
            self.config.voice_cli_path.clone(),
            self.config.voice_model.clone(),
            self.voice.data_dir.clone(),
        );
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            models::sweep_partial(&dir);
            let status = EngineStatus {
                cli: models::detect_cli(cli.as_deref(), &dir),
                model: models::resolve_model(&dir, &model),
                downloaded: models::PRESETS
                    .iter()
                    .filter(|p| models::resolve_model(&dir, p.id).is_some())
                    .map(|p| p.id)
                    .collect(),
            };
            // Built here: it sweeps the temp folder, which is disk work.
            let transcriber = match (&status.cli, &status.model) {
                (Some(cli), Some(model)) => Some(Arc::new(WhisperCliTranscriber::new(
                    cli.clone(),
                    model.clone(),
                    &dir,
                )) as Arc<dyn Transcriber>),
                _ => None,
            };
            bridge.send(UiMsg::VoiceEngine {
                gen,
                status,
                transcriber,
            });
        });
    }

    pub(crate) fn on_voice_engine(
        &mut self,
        gen: u64,
        status: EngineStatus,
        transcriber: Option<Arc<dyn Transcriber>>,
    ) {
        if gen != self.voice.engine_gen || self.voice.fake {
            return;
        }
        match transcriber {
            Some(transcriber) => self.voice.worker.set_transcriber(transcriber),
            None if status.cli.is_some() => self.voice.worker.set_unavailable(VoiceError::NoModel),
            None => self.voice.worker.set_unavailable(VoiceError::NoBinary),
        }
        self.voice.engine = Some(status);
        self.publish_voice_state();
    }

    /// Tells a connected phone whether voice input works, and in which language (it follows the
    /// engine check and `voice.language`).
    pub(crate) fn publish_voice_state(&self) {
        let state = crate::remote::voice::VoiceState {
            ready: self.voice.engine_ready(),
            lang: (self.config.voice_language != "auto")
                .then(|| self.config.voice_language.clone()),
        };
        self.voice.ready.send_if_modified(|cur| {
            let changed = *cur != state;
            if changed {
                *cur = state;
            }
            changed
        });
    }

    /// Ends voice input as the app exits: a recording is let go and a running `whisper-cli` is
    /// killed, so nothing outlives the window.
    pub(crate) fn shutdown_voice(&mut self) {
        if let Some(source) = self.voice.source.take() {
            source.cancel();
        }
        if let Some(source) = self.voice.test_source.take() {
            source.cancel();
        }
        self.voice.test = MicTest::default();
        self.voice.hub.lock().testing = false;
        self.voice.worker.shutdown();
    }

    // ----- the setup dialog -----

    /// Opens the Voice input dialog and looks at the engine and the default microphone again.
    pub(crate) fn open_voice_setup(&mut self) {
        self.voice.setup_open = true;
        self.prepare_voice_ui();
    }

    /// Looks at the engine and the default microphone again, as a Voice setup on screen needs
    /// (the dialog, or the Voice category of the Settings window).
    pub(crate) fn prepare_voice_ui(&mut self) {
        self.check_voice_engine();
        if !self.voice.fake {
            let bridge = self.bridge.clone();
            self.rt.spawn_blocking(move || {
                bridge.send(UiMsg::VoiceDefaultInput(default_input_name()))
            });
        }
    }

    /// Opens the microphone for the dialog's test, unless it is in use.
    pub(crate) fn start_mic_test(&mut self) {
        if self.voice.test.running || !self.voice.idle() {
            return;
        }
        self.voice.test_gen += 1;
        let gen = self.voice.test_gen;
        self.voice.test = MicTest {
            running: true,
            opening: true,
            ..MicTest::default()
        };
        self.voice.hub.lock().testing = true;
        let (factory, bridge) = (self.voice.source_factory.clone(), self.bridge.clone());
        self.rt.spawn_blocking(move || {
            bridge.send(UiMsg::VoiceTestStarted {
                gen,
                result: factory(),
            });
        });
    }

    pub(crate) fn on_voice_test_started(
        &mut self,
        gen: u64,
        result: Result<Box<dyn AudioSource>, VoiceError>,
    ) {
        let current = gen == self.voice.test_gen && self.voice.test.running;
        match result {
            Ok(source) if current => {
                self.voice.test.opening = false;
                self.voice.test_source = Some(source);
            }
            // Ended while the microphone opened: let it go again.
            Ok(source) => {
                self.rt.spawn_blocking(move || source.cancel());
            }
            Err(e) if current => {
                self.voice.test = MicTest {
                    error: voice_message(&e),
                    ..MicTest::default()
                };
                self.voice.hub.lock().testing = false;
            }
            Err(_) => {}
        }
    }

    /// Whether a Voice setup is on screen: the dialog, or the Settings window on its Voice part.
    fn voice_ui_open(&self) -> bool {
        self.voice.setup_open
            || self
                .settings_modal
                .as_ref()
                .is_some_and(|s| s.voice_prepared())
    }

    /// Ends the test and lets the microphone go.
    pub(crate) fn stop_mic_test(&mut self) {
        self.voice.test_gen += 1;
        self.voice.test = MicTest::default();
        self.voice.hub.lock().testing = false;
        if let Some(source) = self.voice.test_source.take() {
            self.rt.spawn_blocking(move || source.cancel());
        }
    }

    /// Reads what the testing microphone reports; a test ends with its dialog.
    fn follow_mic_test(&mut self, ctx: &egui::Context) {
        if self.voice.test.running && !self.voice_ui_open() {
            self.stop_mic_test();
        }
        let Some(source) = self.voice.test_source.as_ref() else {
            return;
        };
        self.voice.test.level = source.level();
        self.voice.test.elapsed = source.elapsed();
        self.voice.test.diag = Some(source.diagnostics());
        ctx.request_repaint_after(SAMPLE_EVERY);
    }

    // ----- settings -----

    pub fn set_voice_model(&mut self, model: String) {
        self.set_voice_setting("model", Some(model));
    }

    pub fn set_voice_language(&mut self, language: String) {
        self.set_voice_setting("language", Some(language));
    }

    /// Records one `voice` setting in the live config and in `settings.json`, off the UI thread.
    fn set_voice_setting(&mut self, key: &'static str, value: Option<String>) {
        let latest = self
            .pending_theme
            .as_ref()
            .map_or(&self.config, |p| &p.config);
        let mut next = latest.clone();
        match (key, &value) {
            ("model", Some(v)) => next.voice_model = v.clone(),
            ("language", Some(v)) => next.voice_language = v.clone(),
            ("cli_path", v) => next.voice_cli_path = v.clone(),
            _ => return,
        }
        if &next == latest {
            return;
        }
        match (key, &value) {
            ("model", Some(v)) => self.disk_config.voice_model = v.clone(),
            ("language", Some(v)) => self.disk_config.voice_language = v.clone(),
            ("cli_path", v) => self.disk_config.voice_cli_path = v.clone(),
            _ => {}
        }
        self.change_config(next);
        let Some(path) = self.config_watch.as_ref().map(|w| w.path().to_path_buf()) else {
            return;
        };
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            if let Err(e) = config::save_voice_key(&path, key, value.as_deref()) {
                bridge.send(UiMsg::Warn(e));
            }
        });
    }

    /// The model file picker of the setup dialog; the pick arrives as `UiMsg::VoiceModelPicked`.
    pub(crate) fn pick_voice_model(&self) {
        let bridge = self.bridge.clone();
        self.rt.spawn(async move {
            if let Some(file) = rfd::AsyncFileDialog::new().pick_file().await {
                bridge.send(UiMsg::VoiceModelPicked(file.path().to_path_buf()));
            }
        });
    }

    // ----- downloads -----

    /// Downloads `preset` and then uses it. Never starts by itself.
    pub(crate) fn download_voice_model(&mut self, preset: &'static ModelPreset) {
        if self.voice.download.is_some() {
            return;
        }
        // No engine to run it: install one first (where there is a build to download), then
        // this model, as one step.
        if engine_first(self.voice.engine.as_ref(), runtime::asset().is_some()) {
            self.voice.pending_model = Some(preset);
            self.install_voice_engine();
            return;
        }
        self.start_model_download(preset);
    }

    /// Downloads `preset` without asking whether the engine is there.
    fn start_model_download(&mut self, preset: &'static ModelPreset) {
        if self.voice.download.is_some() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.voice.download_error = None;
        self.voice.download = Some(Download {
            preset: preset.id,
            done: 0,
            total: preset.size_bytes,
            cancel: cancel.clone(),
        });
        let (bridge, dir) = (self.bridge.clone(), self.voice.data_dir.clone());
        self.rt.spawn_blocking(move || {
            let mut sent = Instant::now();
            let result = models::download_model(preset, &dir, &cancel, |done, total| {
                if sent.elapsed() >= PROGRESS_EVERY {
                    sent = Instant::now();
                    bridge.send(UiMsg::VoiceDownload(DownloadMsg::Progress {
                        preset: preset.id,
                        done,
                        total,
                    }));
                }
            });
            bridge.send(UiMsg::VoiceDownload(DownloadMsg::Finished {
                preset: preset.id,
                result: result.map(|_| ()),
            }));
        });
    }

    /// Downloads and installs Xade's own `whisper-cli` (Linux and Windows). Never starts by itself.
    pub(crate) fn install_voice_engine(&mut self) {
        let Some((spec, _)) = runtime::asset() else {
            return;
        };
        if self.voice.download.is_some() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.voice.engine_error = None;
        self.voice.download = Some(Download {
            preset: ENGINE_DOWNLOAD,
            done: 0,
            total: spec.size_bytes,
            cancel: cancel.clone(),
        });
        let (bridge, dir) = (self.bridge.clone(), self.voice.data_dir.clone());
        self.rt.spawn_blocking(move || {
            let progress = bridge.clone();
            let result = runtime::install(&dir, &cancel, move |done, total| {
                progress.send(UiMsg::VoiceDownload(DownloadMsg::Progress {
                    preset: ENGINE_DOWNLOAD,
                    done,
                    total,
                }));
            });
            bridge.send(UiMsg::VoiceDownload(DownloadMsg::Finished {
                preset: ENGINE_DOWNLOAD,
                result: result.map(|_| ()),
            }));
        });
    }

    pub(crate) fn cancel_voice_download(&mut self) {
        self.voice.pending_model = None;
        if let Some(d) = &self.voice.download {
            d.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub(crate) fn on_voice_download(&mut self, msg: DownloadMsg) {
        match msg {
            DownloadMsg::Progress {
                preset,
                done,
                total,
            } => {
                if let Some(d) = self.voice.download.as_mut().filter(|d| d.preset == preset) {
                    (d.done, d.total) = (done, total);
                }
            }
            DownloadMsg::Finished { preset, result } if preset == ENGINE_DOWNLOAD => {
                self.voice.download = None;
                let pending = self.voice.pending_model.take();
                match result {
                    Ok(()) => {
                        self.check_voice_engine();
                        if let Some(model) = pending {
                            self.start_model_download(model);
                        }
                    }
                    Err(VoiceError::Cancelled) => {}
                    Err(e) => {
                        let reason = reason_of(&e);
                        self.warn((crate::i18n::t().voice.engine_install_failed)(&reason));
                        self.voice.engine_error = Some(reason);
                    }
                }
            }
            DownloadMsg::Finished { preset, result } => {
                self.voice.download = None;
                match result {
                    Ok(()) => {
                        self.set_voice_model(preset.to_string());
                        self.check_voice_engine();
                    }
                    Err(VoiceError::Cancelled) => {}
                    Err(e) => {
                        let reason = reason_of(&e);
                        self.warn((crate::i18n::t().voice.download_failed)(&reason));
                        self.voice.download_error = Some(reason);
                    }
                }
            }
        }
    }

    // ----- the composer's requests -----

    /// Runs once a frame: takes what the composers asked for and follows the recording.
    pub(crate) fn poll_voice(&mut self, ctx: &egui::Context) {
        if self.voice.engine.is_none() && self.voice.engine_gen == 0 {
            self.check_voice_engine();
        }
        let requests = self.voice.hub.lock().take_requests();
        for request in requests {
            match request {
                Request::Start(owner) => self.start_voice(owner),
                Request::Stop => self.stop_voice(),
                Request::Cancel => self.cancel_voice(),
                Request::Retry(owner) => self.retry_voice(owner),
                Request::Forget(owner) => self.forget_voice(owner),
            }
        }
        // A window that went away takes its recording, transcription and kept audio with it.
        let phase_owner = self.voice.hub.lock().phase.owner();
        if phase_owner.is_some_and(|w| !self.window_exists(w)) {
            self.cancel_voice();
        }
        if self
            .voice
            .last
            .as_ref()
            .is_some_and(|(w, _)| !self.window_exists(*w))
        {
            self.voice.last = None;
            self.voice.hub.lock().retry = None;
        }
        self.follow_recording(ctx);
        self.follow_mic_test(ctx);
    }

    /// Reads the meter while recording and ends the recording at the length cap.
    fn follow_recording(&mut self, ctx: &egui::Context) {
        let Some(source) = self.voice.source.as_ref() else {
            return;
        };
        let (level, elapsed, capped) = (source.level(), source.elapsed(), source.capped());
        let sample = self.voice.sampled.elapsed() >= SAMPLE_EVERY;
        if sample {
            self.voice.sampled = Instant::now();
        }
        if let Phase::Recording {
            level: l,
            elapsed: e,
            history,
            ..
        } = &mut self.voice.hub.lock().phase
        {
            (*l, *e) = (level, elapsed);
            if sample {
                if history.len() >= HISTORY {
                    history.pop_front();
                }
                history.push_back(level);
            }
        }
        if capped {
            self.stop_voice();
        } else {
            ctx.request_repaint_after(SAMPLE_EVERY);
        }
    }

    /// Opens the microphone for `owner`, or the setup dialog when the engine is not there.
    pub(crate) fn start_voice(&mut self, owner: WindowKind) {
        if !self.voice.idle() || self.voice.test.running || !self.window_exists(owner) {
            return;
        }
        if !self.voice.engine_ready() {
            self.open_voice_setup();
            return;
        }
        self.voice.gen += 1;
        let gen = self.voice.gen;
        self.voice.last = None;
        {
            let mut hub = self.voice.hub.lock();
            hub.retry = None;
            hub.phase = Phase::Starting(owner);
        }
        let (factory, bridge) = (self.voice.source_factory.clone(), self.bridge.clone());
        self.rt.spawn_blocking(move || {
            let result = factory();
            bridge.send(UiMsg::VoiceStarted { owner, gen, result });
        });
    }

    pub(crate) fn on_voice_started(
        &mut self,
        owner: WindowKind,
        gen: u64,
        result: Result<Box<dyn AudioSource>, VoiceError>,
    ) {
        let current = gen == self.voice.gen
            && matches!(self.voice.hub.lock().phase, Phase::Starting(w) if w == owner);
        match result {
            Ok(source) if current => {
                self.voice.source = Some(source);
                self.voice.sampled = Instant::now();
                self.voice.hub.lock().phase = Phase::Recording {
                    owner,
                    level: 0.0,
                    elapsed: Duration::ZERO,
                    history: Default::default(),
                };
            }
            // Cancelled while the microphone opened: let it go again.
            Ok(source) => {
                self.rt.spawn_blocking(move || source.cancel());
            }
            Err(e) if current => {
                self.voice.hub.lock().phase = Phase::Idle;
                self.voice_error(&e);
            }
            Err(_) => {}
        }
    }

    /// Ends the recording and turns it into text.
    pub(crate) fn stop_voice(&mut self) {
        let owner = match self.voice.hub.lock().phase {
            Phase::Recording { owner, .. } => owner,
            _ => return,
        };
        let Some(source) = self.voice.source.take() else {
            return;
        };
        self.voice.hub.lock().phase = Phase::Converting(owner);
        let (gen, bridge) = (self.voice.gen, self.bridge.clone());
        self.rt.spawn_blocking(move || {
            let result = source.stop();
            bridge.send(UiMsg::VoiceRecorded { owner, gen, result });
        });
    }

    pub(crate) fn on_voice_recorded(
        &mut self,
        owner: WindowKind,
        gen: u64,
        result: Result<Vec<u8>, VoiceError>,
    ) {
        let current = gen == self.voice.gen
            && matches!(self.voice.hub.lock().phase, Phase::Converting(w) if w == owner)
            && self.voice.job.is_none();
        if !current {
            return;
        }
        match result {
            Ok(wav) => self.submit_voice(owner, Arc::new(wav)),
            Err(e) => {
                self.voice.hub.lock().phase = Phase::Idle;
                self.voice_error(&e);
            }
        }
    }

    /// Queues `wav` for the worker; the text comes back as `UiMsg::VoiceTranscribed`.
    fn submit_voice(&mut self, owner: WindowKind, wav: Arc<Vec<u8>>) {
        let gen = self.voice.gen;
        let lang =
            (self.config.voice_language != "auto").then(|| self.config.voice_language.clone());
        let bridge = self.bridge.clone();
        let job = VoiceJob {
            id: gen.to_string(),
            owner: OWNER.into(),
            wav: wav.to_vec(),
            lang,
        };
        let reply = Box::new(move |result| {
            bridge.send(UiMsg::VoiceTranscribed { owner, gen, result });
        });
        self.voice.last = Some((owner, wav));
        match self.voice.worker.submit(job, reply) {
            Ok(()) => {
                self.voice.job = Some((owner, gen));
                self.voice.hub.lock().phase = Phase::Converting(owner);
            }
            Err(e) => {
                {
                    let mut hub = self.voice.hub.lock();
                    hub.phase = Phase::Idle;
                    hub.retry = Some(owner);
                }
                self.voice_error(&e);
            }
        }
    }

    pub(crate) fn on_voice_transcribed(
        &mut self,
        owner: WindowKind,
        gen: u64,
        result: Result<String, VoiceError>,
    ) {
        if self.voice.job != Some((owner, gen)) {
            return;
        }
        self.voice.job = None;
        self.voice.hub.lock().phase = Phase::Idle;
        match result {
            Ok(text) if text.trim().is_empty() => {
                self.forget_voice(owner);
                self.warn(crate::i18n::t().voice.nothing_heard);
            }
            Ok(text) => {
                self.forget_voice(owner);
                if !self.insert_dictation(owner, &text) {
                    self.warn(crate::i18n::t().voice.target_gone);
                }
            }
            Err(VoiceError::Cancelled) => {}
            Err(VoiceError::SilentAudio) => {
                self.forget_voice(owner);
                self.warn(crate::i18n::t().voice.nothing_heard);
            }
            Err(e) => {
                self.voice.hub.lock().retry = Some(owner);
                self.voice_error(&e);
            }
        }
    }

    /// Puts `text` after what `owner`'s composer holds and focuses it. Nothing is ever sent.
    fn insert_dictation(&mut self, owner: WindowKind, text: &str) -> bool {
        let (input, focus) = match owner {
            WindowKind::Session(id) => match self.sessions.get_mut(&id) {
                Some(vm) => (&mut vm.input, &mut vm.focus_input),
                None => return false,
            },
            WindowKind::MultiSession(id) => match self.multi_sessions.get_mut(&id) {
                Some(vm) => (&mut vm.input, &mut vm.focus_input),
                None => return false,
            },
            _ => return false,
        };
        *input = join_text(input, text);
        *focus = true;
        true
    }

    /// Throws the recording away, or gives up on the transcription (its audio is kept for Retry).
    pub(crate) fn cancel_voice(&mut self) {
        let phase = std::mem::take(&mut self.voice.hub.lock().phase);
        tracing::debug!(?phase, "voice: cancel requested");
        match phase {
            Phase::Idle => {}
            Phase::Starting(_) => self.voice.gen += 1,
            Phase::Recording { .. } => {
                self.voice.gen += 1;
                if let Some(source) = self.voice.source.take() {
                    self.rt.spawn_blocking(move || source.cancel());
                }
            }
            Phase::Converting(owner) => {
                if let Some((_, gen)) = self.voice.job.take() {
                    self.voice.worker.cancel(OWNER, &gen.to_string());
                    if self.voice.last.as_ref().is_some_and(|(w, _)| *w == owner) {
                        self.voice.hub.lock().retry = Some(owner);
                    }
                }
                self.voice.gen += 1;
            }
        }
    }

    /// Transcribes `owner`'s kept recording again.
    pub(crate) fn retry_voice(&mut self, owner: WindowKind) {
        let Some((w, wav)) = self.voice.last.clone() else {
            return;
        };
        if w != owner || !self.voice.idle() || !self.window_exists(owner) {
            return;
        }
        self.voice.gen += 1;
        {
            let mut hub = self.voice.hub.lock();
            hub.retry = None;
            hub.phase = Phase::Converting(owner);
        }
        self.submit_voice(owner, wav);
    }

    /// `owner` sent its message or got its text: the kept recording is not wanted any more.
    pub(crate) fn forget_voice(&mut self, owner: WindowKind) {
        if self.voice.last.as_ref().is_some_and(|(w, _)| *w == owner) {
            self.voice.last = None;
        }
        let mut hub = self.voice.hub.lock();
        if hub.retry == Some(owner) {
            hub.retry = None;
        }
    }

    // ----- the shortcut -----

    /// The window Dictate acts on: the focused session or multi-session, when no turn runs in it
    /// (the composer offers the microphone in the same cases).
    pub(crate) fn voice_target(&self) -> Option<WindowKind> {
        let busy = |id: &SessionId| {
            self.sessions.get(id).is_some_and(|vm| {
                matches!(
                    vm.status,
                    xade_core::SessionStatus::Streaming | xade_core::SessionStatus::NeedsApproval
                )
            })
        };
        if let Some(id) = self.focused_session() {
            return (!busy(&id)).then_some(WindowKind::Session(id));
        }
        let id = self.focused_multi_session()?;
        let any_busy = self.multi_sessions.get(&id)?.member_ids.iter().any(busy);
        (!any_busy).then_some(WindowKind::MultiSession(id))
    }

    pub(crate) fn voice_toggle_enabled(&self) -> bool {
        self.voice.recording()
            || (self.voice.idle() && !self.voice.test.running && self.voice_target().is_some())
    }

    /// Dictate: stops a recording, or starts one in the focused window.
    pub(crate) fn toggle_voice(&mut self) {
        if self.voice.recording() {
            self.stop_voice();
        } else if let Some(target) = self.voice_target() {
            self.start_voice(target);
        }
    }

    // ----- toasts -----

    /// Tells the user why voice input stopped, in the interface language. Only a technical reason
    /// (the program's own error line) is shown as it came.
    pub(crate) fn voice_error(&mut self, error: &VoiceError) {
        match voice_message(error) {
            Some(message) => self.warn(message),
            None if !matches!(error, VoiceError::Cancelled) => self.open_voice_setup(),
            None => {}
        }
    }
}

/// What to tell the user about `error`; `None` when there is nothing to say (a cancel) or the
/// fix is the setup dialog (no engine, no model).
pub(crate) fn voice_message(error: &VoiceError) -> Option<String> {
    let v = &crate::i18n::t().voice;
    Some(match error {
        VoiceError::SilentAudio => v.nothing_heard.to_string(),
        VoiceError::NoSignal(device) => (v.no_signal)(device),
        VoiceError::NoMicrophone => v.no_microphone.to_string(),
        VoiceError::MicDenied if cfg!(target_os = "macos") => mac_denied_hint().to_string(),
        VoiceError::MicDenied => v.mic_denied.to_string(),
        VoiceError::Busy => v.busy.to_string(),
        VoiceError::NoBinary | VoiceError::NoModel | VoiceError::Cancelled => return None,
        VoiceError::Capture(reason) => (v.capture_failed)(reason),
        VoiceError::Download(reason) => (v.download_failed)(reason),
        VoiceError::InvalidWav(reason) | VoiceError::Transcribe(reason) => {
            (v.transcribe_failed)(reason)
        }
    })
}

/// Whether `exe` is the program of an app bundle (`Xade.app/Contents/MacOS/xade`).
pub(crate) fn inside_app_bundle(exe: &Path) -> bool {
    exe.parent().is_some_and(|dir| {
        dir.ends_with("Contents/MacOS")
            && dir
                .ancestors()
                .nth(2)
                .is_some_and(|app| app.extension().is_some_and(|e| e == "app"))
    })
}

/// How to fix a denied microphone on macOS: the permission belongs to the app that launched
/// Xade, which is the terminal when Xade is not run from its own bundle.
pub(crate) fn mac_denied_hint() -> &'static str {
    let v = &crate::i18n::t().voice;
    let bundled = std::env::current_exe().is_ok_and(|exe| inside_app_bundle(&exe));
    if bundled {
        v.mic_denied_mac
    } else {
        v.mic_denied_mac_terminal
    }
}

/// The technical reason inside `error`, without its English wrapper.
fn reason_of(error: &VoiceError) -> String {
    match error {
        VoiceError::Capture(r)
        | VoiceError::Download(r)
        | VoiceError::InvalidWav(r)
        | VoiceError::Transcribe(r) => r.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn dictation_is_joined_with_one_space() {
        assert_eq!(join_text("", "  hello there "), "hello there");
        assert_eq!(join_text("fix", "the bug"), "fix the bug");
        assert_eq!(join_text("fix ", "the bug"), "fix the bug");
        assert_eq!(join_text("fix\n", "the bug"), "fix\nthe bug");
    }

    #[test]
    fn a_model_download_installs_a_missing_engine_first_where_there_is_a_build() {
        let missing = EngineStatus::default();
        let found = EngineStatus {
            cli: Some(PathBuf::from("whisper-cli")),
            ..EngineStatus::default()
        };
        assert!(engine_first(Some(&missing), true));
        // macOS and other systems have no build to download; a found or unchecked engine is left be.
        assert!(!engine_first(Some(&missing), false));
        assert!(!engine_first(Some(&found), true));
        assert!(!engine_first(None, true));
    }

    #[test]
    fn an_engine_is_ready_only_with_both_a_program_and_a_model() {
        let mut status = EngineStatus::default();
        assert!(!status.ready());
        status.cli = Some(PathBuf::from("whisper-cli"));
        assert!(!status.ready());
        status.model = Some(PathBuf::from("ggml.bin"));
        assert!(status.ready());
    }
}
