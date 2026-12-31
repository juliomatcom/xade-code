mod agents;
mod app;
#[cfg(test)]
mod bench;
mod chat;
mod graphics;
pub mod i18n;
mod logging;
mod metrics;
pub mod remote;
mod settings;
pub mod sound;
mod ui;
pub mod voice;
mod windows;
mod workspace;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use xade_antigravity::AntigravityProvider;
use xade_claude::ClaudeProvider;
use xade_codex::CodexProvider;
use xade_copilot::CopilotProvider;
use xade_core::AgentProvider;
use xade_grok::GrokProvider;
use xade_local::{LocalModelStore, LocalProvider};
use xade_opencode::OpenCodeProvider;
use xade_runtime::SessionManager;
use xade_store::{StoreReader, StoreWriter};

pub use crate::app::{set_snapshot_wait, App};
/// For tests, whose computers may have no real graphics card: shows theme effects however slow.
#[doc(hidden)]
pub use crate::ui::effects::allow_slow as allow_slow_effects;
/// For tests: what theme effects are told about the computer and the providers.
#[doc(hidden)]
pub use crate::ui::effects::pretend as pretend_effect_data;
pub use crate::ui::icons;

/// Smallest main window that still fits the top bar without overlap.
pub const MIN_WINDOW_SIZE: [f32; 2] = [1280.0, 760.0];

/// `XADE_DATA_DIR` overrides the platform data dir (tests, throwaway runs).
fn data_dir() -> PathBuf {
    std::env::var_os("XADE_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::data_dir().map(|d| d.join("xade")))
        .unwrap_or_else(|| PathBuf::from("."))
}

const USAGE: &str = "Usage: xade [PATH]
       xade check [--] <paths...>
       xade fmt [--check] [--] <paths...>

Opens PATH (a folder, or a file's folder) as a workspace in a new Xade Code window.
With no PATH, opens Xade Code as usual.

Commands:
  check            Check Markdown, GitHub Actions, YAML, JSON, TOML and shell files
  fmt [--check]    Format Markdown files; --check only lists files that need it

A folder named check or fmt opens with ./check or ./fmt.

Options:
  -h, --help       Print this help
  -V, --version    Print the version";

#[derive(Debug, PartialEq)]
enum Cli {
    Help,
    Version,
    /// `detached` is the hidden marker of the re-spawned copy: it must not re-spawn again.
    Run {
        path: Option<PathBuf>,
        detached: bool,
    },
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Cli, String> {
    let (mut path, mut detached) = (None, false);
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Cli::Help),
            "-V" | "--version" => return Ok(Cli::Version),
            "--detached" => detached = true,
            a if a.starts_with('-') => return Err(format!("unknown option '{a}'")),
            _ if path.is_some() => return Err("only one PATH is accepted".into()),
            _ => path = Some(PathBuf::from(arg)),
        }
    }
    Ok(Cli::Run { path, detached })
}

/// The absolute folder to open: a file resolves to its parent; it must exist and be listable.
fn resolve_folder(path: &Path) -> Result<PathBuf, String> {
    let fail = |e: std::io::Error| format!("cannot open '{}': {e}", path.display());
    let mut dir = std::fs::canonicalize(path).map_err(fail)?;
    if dir.is_file() {
        dir.pop();
    }
    std::fs::read_dir(&dir).map_err(fail)?;
    Ok(dir)
}

/// Starts a detached copy of this binary on `dir` in its own process group with no stdio, so
/// the shell gets its prompt back.
fn respawn(dir: &Path) -> std::io::Result<()> {
    let mut cmd = std::process::Command::new(std::env::current_exe()?);
    cmd.arg("--detached")
        .arg(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    cmd.spawn().map(drop)
}

/// A Windows GUI app has no console of its own; share the shell that launched it so `--help`,
/// `--version` and errors print there.
#[cfg(windows)]
fn attach_parent_console() {
    use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    // SAFETY: no preconditions; it fails harmlessly when there is no parent console.
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

/// Runs the Computer Use stdio server when the command line asks for it; its exit code.
pub fn run_tool_server() -> Option<i32> {
    let first = std::env::args_os().nth(1)?;
    (first == xade_computer::BRIDGE_FLAG).then(xade_computer::run_bridge)
}

/// Runs the read-only `xade_tools` stdio MCP server when invoked with `--mcp-tools`; its exit code.
pub fn run_tools_server() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next()?;
    if first != xade_core::MCP_TOOLS_FLAG {
        return None;
    }
    let rest: Vec<std::ffi::OsString> = args.collect();
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let stderr = std::io::stderr();
    let mut input = stdin.lock();
    let mut output = stdout.lock();
    let mut errors = stderr.lock();
    Some(xade_tools::mcp::run_cli(
        &rest,
        &mut input,
        &mut output,
        &mut errors,
        xade_tools::mcp::DEFAULT_DEADLINE,
    ))
}

/// Runs the sandbox shader child when invoked with `--sandbox`; its exit code.
pub fn run_sandbox_child() -> Option<i32> {
    let first = std::env::args_os().nth(1)?;
    if first != "--sandbox" {
        return None;
    }
    Some(match xade_sandbox::run_shader_child() {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("xade --sandbox: {error}");
            1
        }
    })
}

/// Runs `xade check <paths...>` headlessly; its exit code.
pub fn run_check_cli() -> Option<i32> {
    let first = std::env::args_os().nth(1)?;
    if first != "check" {
        return None;
    }
    #[cfg(windows)]
    attach_parent_console();
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(2).collect();
    let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let result = xade_tools::cli::check(&root, &args);
    result.print();
    Some(result.code)
}

/// Runs `xade fmt [--check] <paths...>` headlessly; its exit code.
pub fn run_fmt_cli() -> Option<i32> {
    let first = std::env::args_os().nth(1)?;
    if first != "fmt" {
        return None;
    }
    #[cfg(windows)]
    attach_parent_console();
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(2).collect();
    let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let result = xade_tools::cli::fmt(&root, &args);
    result.print();
    Some(result.code)
}

/// Starts Xade Code: the command line, the data folder, logging, the backend and the window.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    attach_parent_console();
    let (path, detached) = match parse_args(std::env::args().skip(1)) {
        Ok(Cli::Help) => {
            println!("{USAGE}");
            return Ok(());
        }
        Ok(Cli::Version) => {
            println!("xade {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Ok(Cli::Run { path, detached }) => (path, detached),
        Err(e) => {
            eprintln!("xade: {e}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    let initial_workspace = match path.as_deref().map(resolve_folder).transpose() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("xade: {e}");
            std::process::exit(1);
        }
    };
    // Only Unix re-spawns: a Windows GUI app already gives the shell its prompt back.
    if let (Some(dir), false, true) = (&initial_workspace, detached, cfg!(unix)) {
        if let Err(e) = respawn(dir) {
            eprintln!("xade: cannot start a new window: {e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    let dir = data_dir();
    std::fs::create_dir_all(&dir)?;
    let logs = logging::log_dir(&dir);
    logging::init(&logs);
    logging::install_panic_hook(logs.clone());
    let logs_shown = logs.display().to_string();
    logging::log_startup(&dir);
    let (rt, launch) = backend(&dir)?;
    // The runtime must outlive the window: the session manager and its processes run on it.
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Xade Code")
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size(MIN_WINDOW_SIZE);
    match eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/xade-icon-app.png")) {
        Ok(icon) => viewport = viewport.with_icon(icon),
        Err(e) => tracing::warn!("app icon not loaded: {e}"),
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let started = std::time::Instant::now();
    let reopened = graphics::was_reopened(&dir);
    let health = graphics::Health::default();
    let opened = graphics::Opened::default();
    let mut events =
        winit::event_loop::EventLoop::<eframe::UserEvent>::with_user_event().build()?;
    let (watch, open) = (health.clone(), std::rc::Rc::clone(&opened));
    let window = eframe::create_native(
        "Xade",
        options,
        Box::new(move |cc| {
            // First, as anything after it may use the device.
            if let Some(rs) = cc.wgpu_render_state.as_ref() {
                watch.watch(&rs.device, &cc.egui_ctx);
            }
            let mut app = launch.into_app(cc, initial_workspace);
            app.graphics = watch;
            if let Some(kept) = reopened {
                app.report_reopened(kept);
            }
            app.check_for_updates();
            #[cfg(target_os = "linux")]
            {
                use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
                if let Ok(handle) = cc.window_handle() {
                    if let RawWindowHandle::Wayland(wayland) = handle.as_raw() {
                        let main_surface = wayland.surface.as_ptr() as usize;
                        tracing::debug!(main_surface, "wayland dnd installed");
                        app.wayland_dnd = Some(crate::workspace::wayland_dnd::install(
                            main_surface,
                            cc.egui_ctx.clone(),
                        ));
                    }
                }
            }
            open.replace(Some(cc.egui_ctx.clone()));
            Ok(Box::new(app))
        }),
        &events,
    );
    let mut window = graphics::Guarded {
        window,
        health: health.clone(),
        opened: std::rc::Rc::clone(&opened),
    };
    let ended = winit::platform::run_on_demand::EventLoopExtRunOnDemand::run_app_on_demand(
        &mut events,
        &mut window,
    );
    // Bounded: a blocking import or quota call on a hung CLI must not stall quit.
    rt.shutdown_timeout(std::time::Duration::from_secs(2));
    // Also when the window loop ended without `on_exit`, such as on an error: nothing this
    // process started may be left behind for launchd to adopt.
    xade_core::proc::kill_descendants();
    if health.is_gone() {
        if graphics::may_reopen(reopened.is_some(), started.elapsed()) {
            graphics::leave_note(&dir, health.kept());
            settings::update::spawn_same_copy()?;
        } else {
            tracing::error!("the window failed again right after reopening; giving up");
            let t = &i18n::t().app;
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title(t.gave_up_title)
                .set_description((t.gave_up_body)(&logs_shown))
                .show();
        }
    }
    ended?;
    if opened.borrow().is_none() {
        return Err("the window could not be opened; the log says why".into());
    }
    Ok(())
}

/// What the window needs from the backend: the store, the providers and the session manager's
/// channels.
pub struct Launch {
    handle: tokio::runtime::Handle,
    cmd_tx: tokio::sync::mpsc::UnboundedSender<xade_runtime::ManagerCmd>,
    event_rx: tokio::sync::mpsc::UnboundedReceiver<xade_runtime::AppEvent>,
    providers: Vec<Arc<dyn AgentProvider>>,
    /// The Local provider, for the screens that manage it; `None` when the app runs without one
    /// (the e2e tests, which may set it).
    pub local: Option<Arc<LocalProvider>>,
    /// Replaces the app's Computer Use controller, with no system-wide stop shortcut: for the
    /// e2e tests, which must not touch this machine's desktop.
    pub computer: Option<xade_computer::ComputerController>,
    /// Replaces the microphone and the transcriber of voice input: for the e2e tests, which have
    /// neither a microphone nor `whisper-cli`.
    pub voice: Option<voice::VoiceFakes>,
    /// Plays the app's sounds; `None` keeps it silent, as the tests are.
    pub sound: Option<sound::Play>,
    writer: xade_store::WriterHandle,
    reader: StoreReader,
    config_path: PathBuf,
    logs: PathBuf,
}

impl Launch {
    /// The app, over the window's creation context, opening `initial_workspace` if given.
    pub fn into_app(
        self,
        cc: &eframe::CreationContext<'_>,
        initial_workspace: Option<PathBuf>,
    ) -> App {
        let mut app = App::new(
            cc,
            self.handle,
            self.cmd_tx,
            self.event_rx,
            self.providers,
            self.writer,
            self.reader,
            self.config_path,
            self.logs,
            initial_workspace,
        );
        app.local = self.local;
        if let Some(controller) = self.computer {
            app.computer = agents::computer::Computer::with(controller, false);
            app.watch_computer(&cc.egui_ctx);
        }
        if let Some(fakes) = self.voice {
            app.voice.with_fakes(fakes);
            app.publish_voice_state();
        }
        app.sound = self.sound;
        // `App::new` applied the settings before the provider was attached.
        if let Some(local) = &app.local {
            local.set_disabled_tools(app.config.local_ai_disabled_tools.clone());
        }
        app
    }
}

/// Opens the store in `dir`, starts the runtime, the real providers and the session manager.
pub fn backend(
    dir: &Path,
) -> Result<(tokio::runtime::Runtime, Launch), Box<dyn std::error::Error>> {
    let store = Arc::new(LocalModelStore::new(dir.join("local")));
    // A llama-server left behind by a crash would still hold gigabytes of memory.
    let stopped = xade_local::server::cleanup_stale_pids(&store);
    if stopped > 0 {
        tracing::info!(stopped, "stopped llama-server processes left by a crash");
    }
    let local = Arc::new(LocalProvider::new(store));
    // Capture once at startup, before a self-update can unlink the running executable.
    let tools_exe = std::env::current_exe().ok();
    let (rt, mut launch) = backend_with_exe(
        dir,
        vec![
            Arc::new(ClaudeProvider::new()),
            Arc::new(AntigravityProvider::new()),
            Arc::new(CodexProvider::new()),
            Arc::new(OpenCodeProvider::new()),
            Arc::new(GrokProvider::new()),
            Arc::new(CopilotProvider::new()),
            local.clone(),
        ],
        tools_exe,
    )?;
    launch.local = Some(local);
    launch.sound = Some(sound::speaker());
    Ok((rt, launch))
}

/// Like `backend`, over the given providers: the one place a model can be swapped, which the
/// e2e tests use to run the whole app against a scripted provider. Tests pass no tools executable.
pub fn backend_with(
    dir: &Path,
    providers: Vec<Arc<dyn AgentProvider>>,
) -> Result<(tokio::runtime::Runtime, Launch), Box<dyn std::error::Error>> {
    backend_with_exe(dir, providers, None)
}

fn backend_with_exe(
    dir: &Path,
    providers: Vec<Arc<dyn AgentProvider>>,
    tools_exe: Option<PathBuf>,
) -> Result<(tokio::runtime::Runtime, Launch), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(dir)?;
    let db = dir.join("workspace.db");
    tracing::info!(path = %db.display(), "opening store");
    let writer = StoreWriter::spawn(&db)?;
    let reader = StoreReader::open(&db)?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    // One cleanup per app start, off the UI thread; it logs failures and never blocks startup.
    drop(rt.spawn_blocking(xade_core::instructions::cleanup_old));
    let (cmd_tx, event_rx) = {
        let _guard = rt.enter();
        SessionManager::start_with_memory(
            providers.clone(),
            writer.clone(),
            reader.clone(),
            dir.join("memory"),
            Some(dir.join("schedules.json")),
            tools_exe,
        )
    };
    let launch = Launch {
        handle: rt.handle().clone(),
        cmd_tx,
        event_rx,
        providers,
        local: None,
        computer: None,
        voice: None,
        sound: None,
        writer,
        reader,
        config_path: settings::config::path(dir),
        logs: logging::log_dir(dir),
    };
    Ok((rt, launch))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, String> {
        parse_args(args.iter().map(|a| a.to_string()))
    }

    fn run(path: Option<&str>, detached: bool) -> Result<Cli, String> {
        Ok(Cli::Run {
            path: path.map(PathBuf::from),
            detached,
        })
    }

    #[test]
    fn no_args_runs_as_usual() {
        assert_eq!(parse(&[]), run(None, false));
    }

    #[test]
    fn help_and_version_flags() {
        for f in ["-h", "--help"] {
            assert_eq!(parse(&[f]), Ok(Cli::Help));
        }
        for f in ["-V", "--version"] {
            assert_eq!(parse(&[f]), Ok(Cli::Version));
        }
    }

    #[test]
    fn a_path_runs_with_it() {
        assert_eq!(parse(&["."]), run(Some("."), false));
        assert_eq!(parse(&["--detached", "/tmp"]), run(Some("/tmp"), true));
    }

    #[test]
    fn unknown_flags_and_extra_paths_are_errors() {
        assert!(parse(&["--nope"]).is_err());
        assert!(parse(&["a", "b"]).is_err());
    }

    #[test]
    fn usage_lists_check_and_fmt() {
        assert!(USAGE.contains("xade check"));
        assert!(USAGE.contains("xade fmt"));
        assert!(USAGE.contains("./check"));
        assert!(USAGE.contains("./fmt"));
    }

    #[test]
    fn startup_does_not_block_on_any_provider_preflight() {
        use crate::app::StubProvider;
        use std::time::{Duration, Instant};
        let slow = Duration::from_secs(30);
        let dir = std::env::temp_dir().join(format!("xade-startup-{}", uuid::Uuid::new_v4()));
        let providers: Vec<Arc<dyn AgentProvider>> = vec![
            Arc::new(StubProvider::claude().preflighting(slow, Ok(()))),
            Arc::new(StubProvider::opencode().preflighting(slow, Ok(()))),
        ];
        let started = Instant::now();
        let (rt, _launch) = backend_with(&dir, providers).unwrap();
        assert!(started.elapsed() < slow, "startup waited for a preflight");
        drop(rt);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolves_folders_files_and_missing_paths() {
        let dir = std::env::temp_dir().join(format!("xade-cli-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "").unwrap();
        let canonical = std::fs::canonicalize(&dir).unwrap();
        assert_eq!(resolve_folder(&dir), Ok(canonical.clone()));
        assert_eq!(resolve_folder(&file), Ok(canonical));
        assert!(resolve_folder(&dir.join("missing")).is_err());
    }
}
