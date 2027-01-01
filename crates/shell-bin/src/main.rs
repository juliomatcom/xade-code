//! Unix `xade-shell`: transparent shell wrapper that runs flat `bash -c` commands in the
//! embedded brush shell with pipeline telemetry, falling back to the host shell otherwise.

mod brush;
mod env;
mod exec;
mod gate;
mod host;
mod signals;
mod snapshot;
mod telemetry;

use std::ffi::OsString;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use xade_core::{ShellEngine, ShellRunWire, SHELL_RUN_SCHEMA_VERSION};

use crate::env::TelemetryConfig;
use crate::gate::{Action, ShellKind};

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
        })
}

fn current_dir_string() -> String {
    std::env::current_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn run_host_path(
    shell: &Path,
    args: &[OsString],
    record_cmd: Option<String>,
    telemetry: Option<TelemetryConfig>,
) -> ! {
    let start = now_ms();
    let cwd = current_dir_string();
    let outcome = match host::run(shell, args) {
        Ok(outcome) => outcome,
        Err(error) => {
            eprintln!("xade-shell: {error}");
            std::process::exit(127);
        }
    };
    let end = now_ms();
    if let Some(telemetry) = telemetry {
        let run = ShellRunWire {
            v: SHELL_RUN_SCHEMA_VERSION,
            engine: ShellEngine::Host,
            cmd: record_cmd.unwrap_or_default(),
            cwd,
            start,
            end,
            exit: outcome.exit_code,
            pipes: Vec::new(),
        };
        telemetry::send(&telemetry, run);
    }
    if let Some(signal) = outcome.signal {
        signals::die_by_signal(signal);
    }
    std::process::exit(outcome.exit_code);
}

fn main() {
    let args_os: Vec<OsString> = std::env::args_os().collect();
    let argv0 = args_os.first().cloned().unwrap_or_default();
    let args: Vec<OsString> = args_os.iter().skip(1).cloned().collect();
    let shell_env = env::take_and_clean();
    let kind = ShellKind::from_argv0(&argv0);

    let Some(host_shell) = env::resolve_host_shell(kind, &shell_env) else {
        eprintln!("xade-shell: could not find host {}", kind.name());
        std::process::exit(127);
    };

    let Some(telemetry) = shell_env.telemetry.clone() else {
        run_host_path(&host_shell, &args, None, None);
    };

    let action = gate::classify(kind, &args);
    let action = if std::env::var_os("BASH_ENV").is_some_and(|value| !value.is_empty()) {
        match action {
            Action::BrushNormal { script } => Action::Host { record_cmd: script },
            Action::BrushEnvelope(envelope) => Action::Host {
                record_cmd: envelope.user_cmd,
            },
            host @ Action::Host { .. } => host,
        }
    } else {
        action
    };

    match action {
        Action::Host { record_cmd } => {
            run_host_path(&host_shell, &args, Some(record_cmd), Some(telemetry));
        }
        action @ (Action::BrushNormal { .. } | Action::BrushEnvelope(_)) => {
            let start = now_ms();
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    eprintln!("xade-shell: {error}");
                    std::process::exit(1);
                }
            };
            let outcome = runtime.block_on(brush::run(&action, &host_shell));
            runtime.shutdown_background();
            let Some(outcome) = outcome else {
                std::process::exit(1);
            };
            let end = now_ms();
            let run = ShellRunWire {
                v: SHELL_RUN_SCHEMA_VERSION,
                engine: ShellEngine::Brush,
                cmd: outcome.cmd,
                cwd: outcome.cwd,
                start,
                end,
                exit: outcome.exit_code,
                pipes: outcome.pipes,
            };
            telemetry::send(&telemetry, run);
            std::process::exit(outcome.exit_code);
        }
    }
}
