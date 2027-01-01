//! Shared by `fake.rs` and `approval_env.rs`: a fake `copilot` (tests/fake_copilot.py) that replays a
//! recorded fixture (`fixtures/`) or a small synthetic one (`tests/fake/`), and event helpers.
#![cfg(unix)] // the fake CLI is a Python script reached through a symlink
#![allow(dead_code, clippy::expect_used)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::time::timeout;
use xade_copilot::CopilotProvider;
use xade_core::{
    AgentProvider, Effort, McpSpec, ProviderEvent, SessionCommand, SessionHandle, SpawnConfig,
};

pub const WAIT: Duration = Duration::from_secs(20);

pub struct Fake {
    pub dir: tempfile::TempDir,
    pub log: PathBuf,
    pub provider: CopilotProvider,
}

/// `fixture` is a recorded one (`fixtures/<name>`) or, with a `fake/` prefix, a synthetic one.
pub fn fake(fixture: &str) -> Fake {
    let root = env!("CARGO_MANIFEST_DIR");
    let path = match fixture.strip_prefix("fake/") {
        Some(name) => format!("{root}/tests/fake/{name}.ndjson"),
        None => format!("{root}/fixtures/{fixture}.ndjson"),
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("in.log");
    let bin = dir.path().join("copilot");
    // Never write an executable here: another test thread may fork while its file is open for
    // writing, and exec then fails with "text file busy". Link the committed stub instead.
    std::fs::write(dir.path().join("fixture"), path).expect("fixture path");
    std::os::unix::fs::symlink(format!("{root}/tests/fake_copilot.py"), &bin).expect("symlink");
    Fake {
        dir,
        log,
        provider: CopilotProvider::with_binary(bin),
    }
}

impl Fake {
    pub fn spawn(&self, model: &str, auto: bool, resume: Option<&str>) -> SessionHandle {
        self.spawn_effort(model, Effort::Default, auto, resume)
    }

    pub fn spawn_effort(
        &self,
        model: &str,
        effort: Effort,
        auto: bool,
        resume: Option<&str>,
    ) -> SessionHandle {
        self.spawn_effort_tools(model, effort, auto, resume, None)
    }

    pub fn spawn_effort_tools(
        &self,
        model: &str,
        effort: Effort,
        auto: bool,
        resume: Option<&str>,
        tools: Option<McpSpec>,
    ) -> SessionHandle {
        self.provider
            .spawn(SpawnConfig {
                shell_wiring: None,
                cwd: std::env::temp_dir(),
                model_id: model.into(),
                effort,
                auto_mode: auto,
                resume: resume.map(String::from),
                computer_use: None,
                tools,
                instructions: None,
            })
            .expect("spawn")
    }

    /// Frames the client sent, in order.
    pub fn sent(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).expect("logged line"))
            .collect()
    }

    pub fn methods(&self) -> Vec<String> {
        self.sent()
            .iter()
            .filter_map(|f| f["method"].as_str().map(String::from))
            .collect()
    }

    /// The reply the client sent to a request of Copilot's (a frame with `id` and no `method`).
    pub fn reply_to(&self, id: impl Into<Value>) -> Value {
        let id = id.into();
        self.sent()
            .into_iter()
            .find(|f| f["id"] == id && f.get("method").is_none())
            .unwrap_or_else(|| panic!("no reply to {id}"))
    }

    /// The frame the client sent with JSON-RPC `id` `id` (a request or a reply).
    pub fn frame_with_id(&self, id: impl Into<Value>) -> Value {
        let id = id.into();
        self.sent()
            .into_iter()
            .find(|f| f["id"] == id)
            .unwrap_or_else(|| panic!("no frame with id {id}"))
    }
}

/// Events up to and including the first that satisfies `stop`.
pub async fn until(
    h: &mut SessionHandle,
    stop: impl Fn(&ProviderEvent) -> bool,
) -> Vec<ProviderEvent> {
    let mut out = Vec::new();
    timeout(WAIT, async {
        while let Some(ev) = h.events.recv().await {
            let done = stop(&ev);
            out.push(ev);
            if done {
                return;
            }
        }
        panic!("event channel closed; got {out:?}");
    })
    .await
    .unwrap_or_else(|_| panic!("timed out; got {out:?}"));
    out
}

pub fn is_turn(e: &ProviderEvent) -> bool {
    matches!(e, ProviderEvent::TurnComplete { .. })
}

pub fn is_exit(e: &ProviderEvent) -> bool {
    matches!(e, ProviderEvent::Exited { .. })
}

pub fn is_permission(e: &ProviderEvent) -> bool {
    matches!(e, ProviderEvent::PermissionRequest { .. })
}

pub fn send(h: &SessionHandle, c: SessionCommand) {
    h.commands.send(c).expect("send");
}

pub fn prompt(h: &SessionHandle, text: &str) {
    send(h, SessionCommand::SendPrompt(text.into()));
}

/// Shuts down and returns the events up to `Exited`.
pub async fn shutdown(h: &mut SessionHandle) -> Vec<ProviderEvent> {
    send(h, SessionCommand::Shutdown);
    until(h, is_exit).await
}

pub fn errors(evs: &[ProviderEvent]) -> Vec<&str> {
    evs.iter()
        .filter_map(|e| match e {
            ProviderEvent::Error(m) => Some(m.as_str()),
            _ => None,
        })
        .collect()
}

pub fn turns(evs: &[ProviderEvent]) -> Vec<(bool, bool)> {
    evs.iter()
        .filter_map(|e| match e {
            ProviderEvent::TurnComplete {
                is_error,
                interrupted,
                ..
            } => Some((*is_error, *interrupted)),
            _ => None,
        })
        .collect()
}

pub async fn wait_for_log(f: &Fake, method: &str) {
    let start = Instant::now();
    while !f.methods().iter().any(|m| m == method) {
        assert!(start.elapsed() < WAIT, "{method} never sent");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}
