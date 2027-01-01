//! End-to-end tests against the real `copilot`. Each turn test spends a premium request of the
//! user's monthly quota (the probe test spends none), so each is `#[ignore]` and also skips unless
//! `XADE_E2E_COPILOT=1`:
//!
//! `XADE_E2E_COPILOT=1 cargo test -p xade-copilot --test e2e -- --ignored --test-threads=1`
//!
//! Every test runs in a fresh temp dir with model `auto`. Copilot has no command to delete a
//! session, so each run leaves its conversation in `~/.copilot/session-state`.

#![allow(clippy::expect_used)]

use std::time::Duration;

use tokio::time::timeout;
use xade_copilot::CopilotProvider;
use xade_core::{AgentProvider, Effort, ProviderEvent, SessionCommand, SessionHandle, SpawnConfig};

const WAIT: Duration = Duration::from_secs(180);

fn enabled() -> bool {
    std::env::var("XADE_E2E_COPILOT").is_ok_and(|v| v == "1")
}

macro_rules! e2e {
    () => {
        if !enabled() {
            eprintln!("skipped: set XADE_E2E_COPILOT=1");
            return;
        }
    };
}

fn spawn(provider: &CopilotProvider, dir: &std::path::Path, auto: bool) -> SessionHandle {
    provider
        .spawn(SpawnConfig {
            shell_wiring: None,
            cwd: dir.to_path_buf(),
            model_id: "auto".into(),
            effort: Effort::Default,
            auto_mode: auto,
            resume: None,
            computer_use: None,
            tools: None,
            instructions: None,
        })
        .expect("spawn")
}

async fn until(h: &mut SessionHandle, stop: impl Fn(&ProviderEvent) -> bool) -> Vec<ProviderEvent> {
    let mut out = Vec::new();
    let res = timeout(WAIT, async {
        while let Some(ev) = h.events.recv().await {
            let done = stop(&ev);
            out.push(ev);
            if done {
                return true;
            }
        }
        false
    })
    .await;
    assert!(res == Ok(true), "no matching event ({res:?}); got {out:?}");
    out
}

fn is_turn(e: &ProviderEvent) -> bool {
    matches!(e, ProviderEvent::TurnComplete { .. })
}

fn send(h: &SessionHandle, c: SessionCommand) {
    h.commands.send(c).expect("send");
}

async fn shutdown(h: &mut SessionHandle) {
    send(h, SessionCommand::Shutdown);
    let evs = until(h, |e| matches!(e, ProviderEvent::Exited { .. })).await;
    assert!(
        matches!(evs.last(), Some(ProviderEvent::Exited { code: Some(0) })),
        "{evs:?}"
    );
}

#[tokio::test]
#[ignore = "spends Copilot quota; set XADE_E2E_COPILOT=1"]
async fn a_prompt_streams_an_answer_and_completes() {
    e2e!();
    let provider = CopilotProvider::new();
    provider.preflight().expect("copilot is installed");
    assert!(provider.cli_version().is_some());
    let dir = tempfile::tempdir().expect("tempdir");
    let mut h = spawn(&provider, dir.path(), false);
    send(
        &h,
        SessionCommand::SendPrompt("Reply with exactly: ok".into()),
    );
    let evs = until(&mut h, is_turn).await;
    assert!(
        matches!(&evs[0], ProviderEvent::Started { provider_session_id, .. } if !provider_session_id.is_empty()),
        "{evs:?}"
    );
    assert!(evs
        .iter()
        .any(|e| matches!(e, ProviderEvent::AssistantText { text } if !text.is_empty())));
    assert!(matches!(
        evs.last(),
        Some(ProviderEvent::TurnComplete {
            is_error: false,
            interrupted: false,
            ..
        })
    ));
    shutdown(&mut h).await;
}

/// The permission gate holds even with `COPILOT_ALLOW_ALL=1` in the app's environment: Xade Code
/// removes it from the child, and pins `allow_all=off`. With it, `touch` would run unasked.
#[tokio::test]
#[ignore = "spends Copilot quota; set XADE_E2E_COPILOT=1"]
async fn manual_mode_asks_before_a_shell_command_even_with_allow_all_in_the_environment() {
    e2e!();
    std::env::set_var("COPILOT_ALLOW_ALL", "1");
    let provider = CopilotProvider::new();
    provider.preflight().expect("copilot is installed");
    let dir = tempfile::tempdir().expect("tempdir");
    let mut h = spawn(&provider, dir.path(), false);
    send(
        &h,
        SessionCommand::SendPrompt(
            "Use your shell tool to run `touch denied.txt`. If it is denied, reply DENIED.".into(),
        ),
    );
    let evs = until(&mut h, |e| {
        matches!(e, ProviderEvent::PermissionRequest { .. })
    })
    .await;
    assert!(
        matches!(evs.last(), Some(ProviderEvent::PermissionRequest { tool_name, .. }) if tool_name == "Bash"),
        "{evs:?}"
    );
    let Some(ProviderEvent::PermissionRequest { request_id, .. }) = evs.last() else {
        unreachable!("asserted above");
    };
    send(
        &h,
        SessionCommand::RespondPermission {
            request_id: request_id.clone(),
            allow: false,
            updated_input: None,
        },
    );
    until(&mut h, is_turn).await;
    assert!(
        !dir.path().join("denied.txt").exists(),
        "the rejected command ran"
    );
    shutdown(&mut h).await;
}

/// The preflight catalog probe against the real CLI. It sends no prompt, so it spends no premium
/// request, and it runs under a temp `COPILOT_HOME`, so `~/.copilot/session-state` must not grow.
/// A Free account reads as `NoModels`; a paid one must list models.
#[test]
#[ignore = "runs the real copilot (no quota); set XADE_E2E_COPILOT=1"]
fn the_probe_reads_the_real_catalog_and_leaves_no_session_behind() {
    e2e!();
    let provider = CopilotProvider::new();
    let binary = provider.binary().expect("copilot installed").to_path_buf();
    let state = xade_core::proc::home_dir()
        .expect("home")
        .join(".copilot/session-state");
    let count = || std::fs::read_dir(&state).map_or(0, |d| d.count());
    let before = count();
    let got = xade_copilot::probe::probe(&binary, Duration::from_secs(60));
    eprintln!("probe: {got:?}");
    assert_eq!(count(), before, "no session folder in the user's home");
    match got {
        xade_copilot::probe::Probe::Catalog(c) => {
            assert!(!c.models.is_empty());
            assert!(c
                .models
                .iter()
                .all(|m| !m.id.is_empty() && !m.label.is_empty()));
        }
        xade_copilot::probe::Probe::NoModels => {
            eprintln!("signed in without a model option (Free)")
        }
        other => panic!("probe failed: {other:?}"),
    }
    // Preflight runs the same probe and still succeeds.
    assert_eq!(provider.preflight(), Ok(()));
    assert!(!provider.models().is_empty());
}

/// A chosen model and effort are applied before the prompt, and the session teaches the provider
/// the catalog even without a preflight. Spends one premium request on a paid plan.
#[tokio::test]
#[ignore = "spends Copilot quota; set XADE_E2E_COPILOT=1"]
async fn a_chosen_model_and_effort_are_set_before_the_prompt() {
    e2e!();
    let provider = CopilotProvider::new();
    let dir = tempfile::tempdir().expect("tempdir");
    let mut h = provider
        .spawn(SpawnConfig {
            shell_wiring: None,
            cwd: dir.path().to_path_buf(),
            model_id: "claude-haiku-5.5".into(),
            effort: Effort::High,
            auto_mode: false,
            resume: None,
            computer_use: None,
            tools: None,
            instructions: None,
        })
        .expect("spawn");
    send(
        &h,
        SessionCommand::SendPrompt("Reply with exactly: ok".into()),
    );
    let evs = until(&mut h, is_turn).await;
    eprintln!("events: {evs:?}");
    let errors: Vec<_> = evs
        .iter()
        .filter(|e| matches!(e, ProviderEvent::Error(_)))
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    assert!(matches!(
        &evs[0],
        ProviderEvent::Started { model_id, .. } if model_id == "claude-haiku-5.5"
    ));
    assert!(matches!(
        evs.last(),
        Some(ProviderEvent::TurnComplete {
            is_error: false,
            ..
        })
    ));
    shutdown(&mut h).await;
    let models = provider.models();
    eprintln!("catalog after the session: {} models", models.len());
    let haiku = models
        .iter()
        .find(|m| m.id == "claude-haiku-5.5")
        .expect("learned from the live session");
    assert!(haiku.effort_levels.contains(&Effort::High), "{haiku:?}");
}
