//! Thin Unix wrapper around `xade_core::proc::shell_signal`, with no-op fallbacks.

#[cfg(unix)]
pub struct SignalGuard {
    _inner: xade_core::proc::shell_signal::SignalGuard,
}

#[cfg(not(unix))]
pub struct SignalGuard;

#[cfg(unix)]
pub fn install() -> std::io::Result<SignalGuard> {
    xade_core::proc::shell_signal::install().map(|inner| SignalGuard { _inner: inner })
}

#[cfg(not(unix))]
pub fn install() -> std::io::Result<SignalGuard> {
    Ok(SignalGuard)
}

#[cfg(unix)]
pub fn register_child_pid(pid: i32) {
    xade_core::proc::shell_signal::register_child_pid(pid);
}

#[cfg(not(unix))]
pub fn register_child_pid(_pid: i32) {}

#[cfg(unix)]
pub fn clear_child_pid() {
    xade_core::proc::shell_signal::clear_child_pid();
}

#[cfg(not(unix))]
pub fn clear_child_pid() {}

#[cfg(unix)]
pub fn die_by_signal(signal: i32) -> ! {
    xade_core::proc::shell_signal::die_by_signal(signal)
}

#[cfg(not(unix))]
pub fn die_by_signal(signal: i32) -> ! {
    std::process::exit(128 + signal)
}
