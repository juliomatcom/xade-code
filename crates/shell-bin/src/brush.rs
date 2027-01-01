//! Brush execution for flat bash commands and Claude's known envelope.

use std::path::Path;

use brush_builtins::{BuiltinSet, ShellBuilderExt as _};
use brush_core::builtins::Registration;
use brush_core::openfiles::{null, OpenFiles};
use brush_core::{ExecutionResult, ProfileLoadBehavior, RcLoadBehavior, Shell, SourceInfo};
use xade_core::{ShellPipeWire, ShellStageWire};

use crate::gate::{Action, Envelope};

pub struct BrushOutcome {
    pub cmd: String,
    pub exit_code: i32,
    pub cwd: String,
    pub pipes: Vec<ShellPipeWire>,
}

pub async fn run(action: &Action, host_shell: &Path) -> Option<BrushOutcome> {
    match run_inner(action, host_shell).await {
        Ok(outcome) => Some(outcome),
        Err(error) => {
            eprintln!("xade-shell: {error}");
            None
        }
    }
}

async fn build_shell(host_shell: &Path) -> Result<Shell, brush_core::Error> {
    Shell::builder()
        .default_builtins(BuiltinSet::BashMode)
        .builtin(
            "exec",
            Registration::of::<crate::exec::ExecCommand>().special(),
        )
        .profile(ProfileLoadBehavior::Skip)
        .rc(RcLoadBehavior::Skip)
        .shell_name(host_shell.to_string_lossy().into_owned())
        .build()
        .await
}

fn collect_pipes(recorded: Vec<brush_core::RecordedPipeline>) -> Vec<ShellPipeWire> {
    recorded
        .into_iter()
        .map(|pipeline| ShellPipeWire {
            cwd: pipeline.cwd,
            stages: pipeline
                .stages
                .into_iter()
                .map(|stage| ShellStageWire {
                    cmd: stage.cmd,
                    exit: stage.exit,
                    out: stage.out,
                    cut: stage.cut,
                })
                .collect(),
        })
        .collect()
}

fn exit_code(result: &ExecutionResult) -> i32 {
    let code: u8 = result.exit_code.into();
    i32::from(code)
}

async fn finish_exit(shell: &mut Shell, code: i32) -> Result<i32, brush_core::Error> {
    let status = u8::try_from(code).unwrap_or(if code < 0 { 0 } else { 255 });
    shell.set_last_exit_status(status);
    shell.on_exit().await?;
    Ok(i32::from(shell.last_exit_status()))
}

async fn run_inner(action: &Action, host_shell: &Path) -> Result<BrushOutcome, brush_core::Error> {
    let mut shell = build_shell(host_shell).await?;
    let params = shell.default_exec_params();
    let info = SourceInfo::from("-c");

    match action {
        Action::BrushNormal { script } => {
            shell.start_recording(script.as_str());
            let result = shell.run_string(script.clone(), &info, &params).await?;
            shell.stop_recording();
            let recorded = shell.take_recorded_pipelines();
            let final_exit = finish_exit(&mut shell, exit_code(&result)).await?;
            let cwd = shell.working_dir().to_string_lossy().into_owned();
            Ok(BrushOutcome {
                cmd: script.clone(),
                exit_code: final_exit,
                cwd,
                pipes: collect_pipes(recorded),
            })
        }
        Action::BrushEnvelope(envelope) => run_envelope(&mut shell, envelope, &params, &info).await,
        Action::Host { record_cmd } => Ok(BrushOutcome {
            cmd: record_cmd.clone(),
            exit_code: 1,
            cwd: shell.working_dir().to_string_lossy().into_owned(),
            pipes: Vec::new(),
        }),
    }
}

async fn run_envelope(
    shell: &mut Shell,
    envelope: &Envelope,
    params: &brush_core::ExecutionParameters,
    info: &SourceInfo,
) -> Result<BrushOutcome, brush_core::Error> {
    let mut prefix_params = params.clone();
    prefix_params.suppress_errexit = true;
    let prefix_result = if let Some(prefix) = &envelope.prefix_stage {
        Some(
            shell
                .run_string(prefix.clone(), info, &prefix_params)
                .await?,
        )
    } else {
        None
    };
    let prefix_ok = prefix_result
        .as_ref()
        .is_none_or(|result| result.is_success() && result.is_normal_flow());
    let mut final_exit = prefix_result.as_ref().map_or(0, exit_code);
    let mut recorded = Vec::new();
    if prefix_ok {
        let mut user_params = params.clone();
        user_params.suppress_errexit = true;
        if envelope.eval_stdin_null {
            if let Ok(null_file) = null() {
                user_params.set_fd(OpenFiles::STDIN_FD, null_file);
            }
        }
        shell.start_recording(envelope.user_cmd.as_str());
        let user_result = shell
            .run_string(envelope.user_cmd.clone(), info, &user_params)
            .await?;
        shell.stop_recording();
        recorded = shell.take_recorded_pipelines();
        final_exit = exit_code(&user_result);
        if user_result.is_success() && user_result.is_normal_flow() {
            let tail = shell
                .run_string(envelope.pwd_stage.clone(), info, params)
                .await?;
            final_exit = exit_code(&tail);
        }
    }
    let final_exit = finish_exit(shell, final_exit).await?;
    let cwd = shell.working_dir().to_string_lossy().into_owned();
    Ok(BrushOutcome {
        cmd: envelope.user_cmd.clone(),
        exit_code: final_exit,
        cwd,
        pipes: collect_pipes(recorded),
    })
}
