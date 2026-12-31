//! Host shell fallback: run the resolved real shell with the original arguments.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

use crate::signals;

pub struct HostOutcome {
    pub exit_code: i32,
    pub signal: Option<i32>,
}

pub fn run(shell: &Path, args: &[OsString]) -> Result<HostOutcome, std::io::Error> {
    let guard = signals::install().ok();
    let mut command = Command::new(shell);
    command.args(args);
    let mut child = command.spawn()?;
    let pid = i32::try_from(child.id()).unwrap_or(0);
    signals::register_child_pid(pid);

    let status = child.wait()?;
    signals::clear_child_pid();
    drop(guard);

    let child_signal = xade_core::proc::signal_of_status(&status);
    let exit_code = xade_core::proc::shell_exit_code(&status);
    Ok(HostOutcome {
        exit_code,
        signal: child_signal,
    })
}
