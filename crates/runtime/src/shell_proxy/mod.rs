//! One shared shell-proxy receiver and per-session wiring for session spawns.

mod receiver;
#[cfg(test)]
mod tests;
mod wiring;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use xade_core::{
    supports_shell_wiring, ProviderId, SessionId, ShellProxyInactiveReason, ShellProxyStatus,
    ShellRun, ShellRunWire, ShellWiring,
};

use receiver::ShellReceiver;
#[cfg(test)]
use receiver::MAX_LINE_BYTES;
#[cfg(test)]
use wiring::{cheap_proxy_status, resolve_shell_dir_with};
use wiring::{prepare_wiring, resolve_shell_dir, HostEnv};

pub(crate) struct ShellRuntime {
    receiver: Option<Arc<ShellReceiver>>,
    shell_dir: Option<PathBuf>,
    enabled: Arc<AtomicBool>,
}

impl ShellRuntime {
    pub(crate) fn new(xade_exe: Option<&Path>) -> Self {
        let shell_dir = match xade_exe {
            Some(exe) => match resolve_shell_dir(exe) {
                Some(dir) => Some(dir),
                None => {
                    tracing::warn!(
                        exe = %exe.display(),
                        "check verification inactive: bundled shell not found next to executable"
                    );
                    None
                }
            },
            None => {
                tracing::warn!("check verification inactive: could not locate the xade executable");
                None
            }
        };
        let receiver = shell_dir
            .as_ref()
            .and_then(|_| match ShellReceiver::bind() {
                Ok(receiver) => Some(Arc::new(receiver)),
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "check verification inactive: could not bind loopback receiver"
                    );
                    None
                }
            });
        let shell_dir = shell_dir.filter(|_| receiver.is_some());
        Self {
            receiver,
            shell_dir,
            enabled: Arc::new(AtomicBool::new(true)),
        }
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub(crate) fn set_enabled(&self, on: bool) -> bool {
        self.enabled.swap(on, Ordering::Relaxed) != on
    }

    /// The session's shell-wrapper status without preparing or registering anything.
    pub(crate) fn status_for(&self, provider: ProviderId) -> ShellProxyStatus {
        use ShellProxyInactiveReason as Reason;
        if !self.is_enabled() {
            return ShellProxyStatus::Inactive(Reason::Disabled);
        }
        if !supports_shell_wiring(provider) {
            return ShellProxyStatus::Inactive(Reason::UnsupportedProvider);
        }
        let (Some(shell_dir), Some(_)) = (&self.shell_dir, &self.receiver) else {
            return ShellProxyStatus::Inactive(Reason::Unavailable);
        };
        match prepare_wiring(
            provider,
            shell_dir,
            0,
            String::new(),
            String::new(),
            &HostEnv::from_process(),
        ) {
            Ok(_) => ShellProxyStatus::Active,
            Err(reason) => ShellProxyStatus::Inactive(reason),
        }
    }

    /// Registers the session and builds the wiring for a spawn. Reuses the session's token when
    /// one exists so a respawn keeps an older process's token valid; disabled or unsupported
    /// sessions get no wiring.
    pub(crate) fn prepare(
        &self,
        provider: ProviderId,
        session_id: SessionId,
    ) -> (Option<ShellWiring>, ShellProxyStatus, Option<u64>) {
        let status = self.status_for(provider);
        if let ShellProxyStatus::Inactive(reason) = status {
            if !matches!(
                reason,
                ShellProxyInactiveReason::Disabled | ShellProxyInactiveReason::UnsupportedProvider
            ) {
                tracing::warn!(
                    session = %session_id.0,
                    ?provider,
                    ?reason,
                    shell = ?std::env::var_os("SHELL"),
                    "check verification inactive for session"
                );
            }
            return (None, ShellProxyStatus::Inactive(reason), None);
        }
        let (Some(receiver), Some(shell_dir)) = (&self.receiver, &self.shell_dir) else {
            return (
                None,
                ShellProxyStatus::Inactive(ShellProxyInactiveReason::Unavailable),
                None,
            );
        };
        let session = session_id.0.to_string();
        let (token, registration) = receiver.ensure_registration(session.clone());
        match prepare_wiring(
            provider,
            shell_dir,
            receiver.port(),
            token,
            session.clone(),
            &HostEnv::from_process_with_shell_env(),
        ) {
            Ok(wiring) => match wiring.wiring_status(provider) {
                Ok(()) => (Some(wiring), ShellProxyStatus::Active, Some(registration)),
                Err(reason) => {
                    receiver.unregister_registration(&session, registration);
                    (None, ShellProxyStatus::Inactive(reason), None)
                }
            },
            Err(reason) => {
                receiver.unregister_registration(&session, registration);
                (None, ShellProxyStatus::Inactive(reason), None)
            }
        }
    }

    pub(crate) fn clear_session(&self, session_id: SessionId) {
        if let Some(receiver) = &self.receiver {
            receiver.clear_session(&session_id.0.to_string());
        }
    }

    pub(crate) fn unregister_session(&self, session_id: SessionId, registration: Option<u64>) {
        if let (Some(receiver), Some(generation)) = (&self.receiver, registration) {
            receiver.unregister_registration(&session_id.0.to_string(), generation);
        }
    }

    pub(crate) fn take_matching_run(
        &self,
        session_id: SessionId,
        command: &str,
        call_start_ms: i64,
        result_time_ms: i64,
    ) -> Option<ShellRunWire> {
        self.receiver.as_ref()?.take_matching_run(
            &session_id.0.to_string(),
            command,
            call_start_ms,
            result_time_ms,
        )
    }
}

/// Converts a matched wire run into the persisted `ShellRun`, dropping raw output and computing
/// per-stage zero-test flags from the tool output when a stage's output was not captured.
pub(crate) fn stored_shell_run(wire: ShellRunWire, output: &str) -> ShellRun {
    let test_count = wire
        .pipes
        .iter()
        .filter(|pipe| {
            pipe.stages.len() == 1
                && pipe
                    .stages
                    .first()
                    .is_some_and(|stage| xade_proof::is_test_command(&stage.cmd))
        })
        .count();
    let mut flags = Vec::new();
    for pipe in &wire.pipes {
        for stage in &pipe.stages {
            flags.push(
                test_count == 1
                    && pipe.stages.len() == 1
                    && xade_proof::is_test_command(&stage.cmd),
            );
        }
    }
    let index = std::cell::Cell::new(0usize);
    wire.into_stored(|stage| {
        let at = index.get();
        index.set(at + 1);
        let only_unpiped_test = flags.get(at).copied().unwrap_or(false);
        xade_proof::stage_ran_zero_tests(stage, Some(output), only_unpiped_test)
    })
}
