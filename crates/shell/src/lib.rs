//! Xade shell integration: loopback telemetry receiver and fixed shell wiring.

mod receiver;
#[cfg(test)]
mod tests;
mod wiring;

pub use receiver::{ShellReceiver, MATCH_WINDOW_MS, MAX_LINE_BYTES, MAX_RECORDS_PER_SESSION};
pub use wiring::{
    cheap_proxy_status, prepare_wiring, resolve_shell_dir, resolve_shell_dir_with, HostEnv,
};
