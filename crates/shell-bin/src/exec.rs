//! A replacement `exec` builtin that supports `-a`, `-c` and `-l` inside subshells.
//!
//! Brush's bundled `exec` rejects options in a subshell with exit 99. Claude's shell
//! snapshot defines `grep`/`find`/`rg` functions that run `(exec -a ugrep ...)`, so the
//! option form must run the target as a child and end the subshell with its status.

use std::io::Write as _;

use brush_core::builtins::{
    Builtin, ContentOptions, ContentType, Invocation, ParseArgs, UsageError,
};
use brush_core::commands::{self, ProgramEnvironment};
use brush_core::extensions::ProcessLauncher as _;
use brush_core::processes::ProcessWaitResult;
use brush_core::{
    ExecutionContext, ExecutionControlFlow, ExecutionExitCode, ExecutionResult, ShellExtensions,
};

#[derive(Debug, Default)]
pub struct ExecCommand {
    empty_environment: bool,
    exec_as_login: bool,
    name_for_argv0: Option<String>,
    args: Vec<String>,
}

impl ParseArgs for ExecCommand {
    fn content(
        name: &str,
        content_type: ContentType,
        _options: &ContentOptions,
    ) -> Result<String, brush_core::Error> {
        Ok(match content_type {
            ContentType::ShortUsage => format!("{name} [-cl] [-a name] [command [argument ...]]\n"),
            _ => format!("{name} - Execute a command replacing the current shell.\n"),
        })
    }

    fn parse(invocation: Invocation<'_>) -> Result<Self, UsageError> {
        let name = invocation.name();
        let args: Vec<String> = invocation
            .into_args()
            .into_iter()
            .map(String::from)
            .collect();
        let mut parsed = Self::default();
        let mut index = 0usize;
        while index < args.len() {
            let arg = &args[index];
            if arg == "--" {
                parsed.args = args[index + 1..].to_vec();
                return Ok(parsed);
            }
            if arg == "-" || !arg.starts_with('-') {
                parsed.args = args[index..].to_vec();
                return Ok(parsed);
            }
            let bytes = arg.as_bytes();
            let mut pos = 1usize;
            while pos < bytes.len() {
                match bytes[pos] {
                    b'c' => parsed.empty_environment = true,
                    b'l' => parsed.exec_as_login = true,
                    b'a' => {
                        let tail = &arg[pos + 1..];
                        if !tail.is_empty() {
                            parsed.name_for_argv0 = Some(tail.to_owned());
                        } else {
                            index += 1;
                            let Some(value) = args.get(index) else {
                                return Err(UsageError::new(format!(
                                    "{name}: -a: option requires an argument"
                                )));
                            };
                            parsed.name_for_argv0 = Some(value.clone());
                        }
                        break;
                    }
                    other => {
                        return Err(UsageError::new(format!(
                            "{name}: -{}: invalid option",
                            char::from(other)
                        )));
                    }
                }
                pos += 1;
            }
            index += 1;
        }
        Ok(parsed)
    }
}

fn exit_result(code: ExecutionExitCode) -> ExecutionResult {
    let mut result = ExecutionResult::from(code);
    result.next_control_flow = ExecutionControlFlow::ExitShell;
    result
}

impl<SE: ShellExtensions> Builtin<SE> for ExecCommand {
    type Error = brush_core::Error;

    async fn execute(
        self,
        context: ExecutionContext<'_, SE>,
    ) -> Result<ExecutionResult, Self::Error> {
        if self.args.is_empty() {
            // With no command, redirections still apply to the calling shell.
            #[allow(clippy::needless_collect)]
            let fds: Vec<_> = context.iter_fds().collect();
            context.shell.replace_open_files(fds.into_iter());
            return Ok(ExecutionResult::success());
        }

        let mut argv0 = self
            .name_for_argv0
            .clone()
            .unwrap_or_else(|| self.args[0].clone());
        if self.exec_as_login {
            argv0 = format!("-{argv0}");
        }
        let environment = if self.empty_environment {
            ProgramEnvironment::Empty
        } else {
            ProgramEnvironment::Exported
        };

        let Some(program) = context.shell.resolve_external_command(&self.args[0]) else {
            if context.shell.is_subshell() {
                let _ = writeln!(context.stderr(), "exec: {}: not found", self.args[0]);
                return Ok(exit_result(ExecutionExitCode::NotFound));
            }
            return Ok(ExecutionExitCode::NotFound.into());
        };

        let request = commands::compose_launch_request(
            &context,
            &program,
            &argv0,
            &self.args[1..],
            environment,
        );

        if context.shell.is_subshell() {
            // `exec` replaces this subshell: run the child, then end the subshell with
            // its status without running later commands in the same subshell.
            let mut child = match context.shell.process_launcher().spawn(request) {
                Ok(child) => child,
                Err(error) => {
                    if error.kind() == std::io::ErrorKind::NotFound {
                        let _ = writeln!(context.stderr(), "exec: {}: not found", self.args[0]);
                        return Ok(exit_result(ExecutionExitCode::NotFound));
                    }
                    if error.kind() == std::io::ErrorKind::PermissionDenied {
                        let _ =
                            writeln!(context.stderr(), "exec: {}: cannot execute", self.args[0]);
                        return Ok(exit_result(ExecutionExitCode::CannotExecute));
                    }
                    return Err(brush_core::ErrorKind::from(error).into());
                }
            };
            return match child.wait().await? {
                ProcessWaitResult::Completed(result) => {
                    let mut result = result;
                    result.next_control_flow = ExecutionControlFlow::ExitShell;
                    Ok(result)
                }
                ProcessWaitResult::Stopped => {
                    let mut result = ExecutionResult::stopped();
                    result.next_control_flow = ExecutionControlFlow::ExitShell;
                    Ok(result)
                }
            };
        }

        let exec_error = context.shell.process_launcher().exec(request);
        if exec_error.kind() == std::io::ErrorKind::NotFound {
            Ok(ExecutionExitCode::NotFound.into())
        } else if exec_error.kind() == std::io::ErrorKind::PermissionDenied {
            let _ = writeln!(context.stderr(), "exec: {}: cannot execute", self.args[0]);
            Ok(ExecutionExitCode::CannotExecute.into())
        } else {
            Err(brush_core::ErrorKind::from(exec_error).into())
        }
    }
}
