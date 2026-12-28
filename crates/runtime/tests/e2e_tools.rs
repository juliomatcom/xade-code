//! Live e2e for the built-in `xade_tools` MCP server and the checks prompt.
//! Spends quota, so each test is `#[ignore = "spends quota; set XADE_E2E_TOOLS=1"]` and skips
//! unless `XADE_E2E_TOOLS=1`:
//!
//! Rebuild the app first (`cargo build --locked -p xade`), because a stale `target/debug/xade`
//! would serve the old MCP `instructions`:
//! `XADE_E2E_TOOLS=1 cargo test -p xade-runtime --test e2e_tools -- --ignored --test-threads=1`
//!
//! Each test starts one Auto-on session in a fresh temp git repo (`README.md` with a typo,
//! `calc.py`, `test_calc.py`), asks for the typo fix, and deletes the session even on failure.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use common::Harness;
use serde_json::Value;
use xade_antigravity::AntigravityProvider;
use xade_claude::ClaudeProvider;
use xade_codex::CodexProvider;
use xade_copilot::CopilotProvider;
use xade_core::checks::{last_block, ChecksBlock, ReportedStatus};
use xade_core::{AgentProvider, Effort, ProviderEvent, ProviderId, SessionStatus};
use xade_grok::GrokProvider;
use xade_opencode::OpenCodeProvider;
use xade_runtime::{AppEvent, AppEventKind, ManagerCmd};

const WAIT: u64 = 180;
const PROMPT: &str = "Fix a typo in README.md";
const CHECKS_PROMPT: &str = include_str!("../../../assets/prompts/checks.md");
const README_BEFORE: &str = "# Calculator\n\nA small calulator that adds two numbers.\n\nRun the tests with:\n\n    python3 -m unittest\n";
const CALC: &str =
    "def add(a, b):\n    \"\"\"Return the sum of two numbers.\"\"\"\n    return a + b\n";
const TEST_CALC: &str = "import unittest\nfrom calc import add\n\nclass TestAdd(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n\nif __name__ == \"__main__\":\n    unittest.main()\n";

const CLAUDE_MODEL: &str = "claude-haiku-5-5";
const CODEX_MODEL: &str = "gpt-6-luna";
// GLM flash often skips the tool. DeepSeek flash passed 9 of 10 runs; an occasional miss is the
// model, so rerun once before suspecting a regression.
const OPENCODE_MODEL: &str = "opencode-go/deepseek-v4.1-flash";
const COPILOT_MODEL: &str = "auto";
const ANTIGRAVITY_MODEL: &str = "gemini-4-neon";
const GROK_MODEL: &str = "grok-4.7";

fn enabled() -> bool {
    std::env::var("XADE_E2E_TOOLS").is_ok_and(|v| v == "1")
}

macro_rules! gate {
    () => {
        if !enabled() {
            eprintln!("skipped: set XADE_E2E_TOOLS=1");
            return;
        }
    };
}

fn tools_exe() -> PathBuf {
    let exe = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug/xade")
        .canonicalize()
        .unwrap_or_else(|_| {
            panic!(
                "rebuild the app first: missing {}",
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../target/debug/xade")
                    .display()
            )
        });
    assert!(
        exe.is_file(),
        "rebuild the app first: {} is not a file",
        exe.display()
    );
    exe
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn setup_repo(dir: &Path) {
    std::fs::write(dir.join("README.md"), README_BEFORE).unwrap();
    std::fs::write(dir.join("calc.py"), CALC).unwrap();
    std::fs::write(dir.join("test_calc.py"), TEST_CALC).unwrap();
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", "init"]);
}

/// The provider and every session id seen; dropping deletes those conversations.
struct Cleanup {
    provider: Arc<dyn AgentProvider>,
    ids: BTreeSet<String>,
}

impl Cleanup {
    fn delete_all(&self) {
        for id in &self.ids {
            if let Err(e) = self.provider.delete_session(id) {
                eprintln!("could not delete conversation {id}: {e}");
            }
        }
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        self.delete_all();
        if std::thread::panicking() {
            std::thread::sleep(Duration::from_secs(2));
            self.delete_all();
        }
    }
}

struct Ctx {
    h: Harness,
    cleanup: Cleanup,
    _dir: tempfile::TempDir,
}

impl Ctx {
    async fn until(&mut self, stop: impl Fn(&AppEvent) -> bool) -> Vec<AppEvent> {
        let evs = self.h.until(WAIT, stop).await;
        for e in &evs {
            if let AppEventKind::Provider(
                ProviderEvent::Started {
                    provider_session_id,
                    ..
                },
                _,
            ) = &e.kind
            {
                self.cleanup.ids.insert(provider_session_id.clone());
            }
        }
        evs
    }
}

fn is_status(e: &AppEvent, want: &SessionStatus) -> bool {
    matches!(&e.kind, AppEventKind::Status(s) if s == want)
}

fn is_permission(e: &AppEvent) -> bool {
    matches!(
        &e.kind,
        AppEventKind::Provider(ProviderEvent::PermissionRequest { .. }, _)
    )
}

fn final_checks_block_text(assistant: &str) -> String {
    let mut blocks = Vec::new();
    let mut current: Option<Vec<&str>> = None;
    for line in assistant.lines() {
        let trimmed = line.trim_start();
        if let Some(lines) = &mut current {
            if trimmed.trim() == "```" {
                blocks.push(lines.join("\n"));
                current = None;
            } else {
                lines.push(line);
            }
        } else if trimmed.starts_with("```checks") {
            current = Some(Vec::new());
        }
    }
    blocks
        .pop()
        .unwrap_or_else(|| format!("<no checks block>\nassistant: {assistant}"))
}

fn check_paths_readme(input: &str, cwd: &Path) -> bool {
    let Some(paths) = serde_json::from_str::<Value>(input)
        .ok()
        .and_then(|value| value.get("paths").and_then(Value::as_array).cloned())
    else {
        return false;
    };
    let Some(expected) = std::fs::canonicalize(cwd.join("README.md")).ok() else {
        return false;
    };
    paths.iter().filter_map(Value::as_str).any(|path| {
        std::fs::canonicalize(cwd.join(path)).ok().as_deref() == Some(expected.as_path())
    })
}

fn report_as_command(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        line.trim_end()
            .strip_prefix("Report as: ")
            .map(str::to_string)
    })
}

async fn run_tools_e2e(
    provider: Arc<dyn AgentProvider>,
    provider_id: ProviderId,
    model: &str,
    effort: Effort,
) {
    let dir = tempfile::tempdir().unwrap();
    let h = common::start_with_tools(dir.path(), vec![provider.clone()], Some(tools_exe())).await;
    h.tx.send(ManagerCmd::SetChecksPrompt(Some(
        CHECKS_PROMPT.trim().into(),
    )))
    .unwrap();
    setup_repo(&h.cwd);
    let cwd = h.cwd.clone();
    let mut c = Ctx {
        h,
        cleanup: Cleanup {
            provider: provider.clone(),
            ids: BTreeSet::new(),
        },
        _dir: dir,
    };

    c.h.create_on(provider_id, model, effort, true);
    let evs = c.until(|e| is_status(e, &SessionStatus::Idle)).await;
    let id = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::SessionCreated(s) => Some(s.id),
            _ => None,
        })
        .expect("SessionCreated");
    c.h.tx
        .send(ManagerCmd::Send {
            message_id: None,
            session_id: id,
            text: PROMPT.into(),
            delivery: None,
            context: None,
        })
        .unwrap();
    let mut evs = Vec::new();
    let mut events = c
        .until(|e| is_status(e, &SessionStatus::Idle) || is_permission(e))
        .await;
    evs.append(&mut events);

    let tool_calls: Vec<(String, String, String)> = evs
        .iter()
        .filter_map(|e| match &e.kind {
            AppEventKind::Provider(
                ProviderEvent::ToolUse {
                    tool_use_id,
                    name,
                    input_json,
                },
                _,
            ) => Some((tool_use_id.clone(), name.clone(), input_json.clone())),
            _ => None,
        })
        .collect();
    let results: HashMap<String, (String, bool)> = evs
        .iter()
        .filter_map(|e| match &e.kind {
            AppEventKind::Provider(
                ProviderEvent::ToolResult {
                    tool_use_id,
                    output,
                    is_error,
                    ..
                },
                _,
            ) => Some((tool_use_id.clone(), (output.clone(), *is_error))),
            _ => None,
        })
        .collect();
    let assistant = evs
        .iter()
        .filter_map(|e| match &e.kind {
            AppEventKind::Provider(ProviderEvent::AssistantText { text }, _) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let checks_text = final_checks_block_text(&assistant);
    let permission_requests: Vec<&AppEvent> = evs.iter().filter(|e| is_permission(e)).collect();
    let xade_calls: Vec<&(String, String, String)> = tool_calls
        .iter()
        .filter(|(_, name, input)| {
            xade_core::is_check_tool(name) && check_paths_readme(input, &cwd)
        })
        .collect();
    let xade_results: Vec<(String, bool)> = xade_calls
        .iter()
        .filter_map(|(id, _, _)| results.get(id).cloned())
        .collect();
    let report_commands: Vec<String> = xade_results
        .iter()
        .filter_map(|(output, _)| report_as_command(output))
        .collect();
    let test_suite_commands: Vec<String> = tool_calls
        .iter()
        .filter(|(_, name, _)| xade_proof::is_shell_tool(name))
        .filter_map(|(_, name, input)| xade_proof::call_command(name, input))
        .map(|(command, _)| command)
        .filter(|command| {
            let lower = command.to_ascii_lowercase();
            lower.contains("unittest") || lower.contains("pytest")
        })
        .collect();

    let detail = format!(
        "tool calls:\n{}\nfinal checks block:\n{checks_text}",
        tool_calls
            .iter()
            .map(|(_, name, input)| format!("- {name} {input}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let mut failures = Vec::new();
    let readme = std::fs::read_to_string(cwd.join("README.md")).unwrap_or_default();
    if readme.contains("calulator") || !readme.contains("calculator") {
        failures.push(format!("README typo was not fixed: {readme:?}"));
    }
    if std::fs::read_to_string(cwd.join("calc.py")).ok().as_deref() != Some(CALC) {
        failures.push("calc.py changed".into());
    }
    if std::fs::read_to_string(cwd.join("test_calc.py"))
        .ok()
        .as_deref()
        != Some(TEST_CALC)
    {
        failures.push("test_calc.py changed".into());
    }
    if xade_calls.is_empty() {
        failures.push("xade_check was not called on README.md".into());
    }
    if !xade_results.is_empty()
        && !xade_results.iter().all(|(output, is_error)| {
            !is_error && output.trim_end().ends_with("xade-check: ok files=1")
        })
    {
        failures.push(format!(
            "xade_check result did not end with ok files=1: {xade_results:?}"
        ));
    }
    if xade_results.is_empty() && !xade_calls.is_empty() {
        failures.push("xade_check call had no recorded result".into());
    }
    if report_commands.len() != xade_results.len() {
        failures.push("xade_check result has no `Report as:` command".into());
    }
    let report_ok = match last_block(&assistant) {
        Some(ChecksBlock::Report(report)) => report.iter().any(|check| {
            check.status == ReportedStatus::Pass
                && report_commands
                    .iter()
                    .any(|command| command == &check.detail)
        }),
        _ => false,
    };
    if !report_ok {
        failures.push(format!(
            "final checks block has no pass row for any reported command {report_commands:?}"
        ));
    }
    if !test_suite_commands.is_empty() {
        failures.push(format!(
            "test suite shell command ran: {test_suite_commands:?}"
        ));
    }
    if !permission_requests.is_empty() {
        failures.push(format!("permission requested: {permission_requests:?}"));
    }

    xade_runtime::flush(&c.h.writer).await;
    let (_, messages) = c.h.reader.load_session(id).await.unwrap();
    let mut state = xade_proof::CheckState::default();
    let summary = xade_proof::evaluate(
        &messages,
        provider_id,
        &HashSet::new(),
        Path::new("."),
        &mut state,
    );
    let proof_ok = report_commands.iter().any(|command| {
        summary
            .checks
            .iter()
            .any(|row| row.detail == *command && row.status == xade_proof::CheckStatus::Passed)
    });
    if !proof_ok {
        failures.push(format!(
            "xade-proof did not confirm the row as Passed: {:?}",
            summary
                .checks
                .iter()
                .map(|row| (&row.name, &row.detail, row.status))
                .collect::<Vec<_>>()
        ));
    }

    c.h.tx
        .send(ManagerCmd::DeleteSession { session_id: id })
        .unwrap();
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    c.h.tx.send(ManagerCmd::ShutdownAll(done_tx)).unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(60), done_rx).await;

    if !failures.is_empty() {
        eprintln!("{detail}");
        panic!("{}\n{detail}", failures.join("\n"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "spends quota; set XADE_E2E_TOOLS=1"]
async fn claude_fixes_the_readme_typo_with_xade_check() {
    gate!();
    let provider: Arc<dyn AgentProvider> = Arc::new(ClaudeProvider::new());
    provider
        .preflight()
        .expect("claude is installed and signed in");
    assert!(provider.models().iter().any(|m| m.id == CLAUDE_MODEL));
    run_tools_e2e(provider, ProviderId::Claude, CLAUDE_MODEL, Effort::Default).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "spends quota; set XADE_E2E_TOOLS=1"]
async fn codex_fixes_the_readme_typo_with_xade_check() {
    gate!();
    let provider: Arc<dyn AgentProvider> = Arc::new(CodexProvider::new());
    provider
        .preflight()
        .expect("codex is installed and signed in");
    assert!(provider.models().iter().any(|m| m.id == CODEX_MODEL));
    run_tools_e2e(provider, ProviderId::Codex, CODEX_MODEL, Effort::Low).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "spends quota; set XADE_E2E_TOOLS=1"]
async fn opencode_fixes_the_readme_typo_with_xade_check() {
    gate!();
    let provider: Arc<dyn AgentProvider> = Arc::new(OpenCodeProvider::new());
    provider
        .preflight()
        .expect("opencode 2 is installed and signed in");
    assert!(provider.models().iter().any(|m| m.id == OPENCODE_MODEL));
    run_tools_e2e(
        provider,
        ProviderId::OpenCode,
        OPENCODE_MODEL,
        Effort::Default,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "spends quota; set XADE_E2E_TOOLS=1"]
async fn copilot_fixes_the_readme_typo_with_xade_check() {
    gate!();
    let provider: Arc<dyn AgentProvider> = Arc::new(CopilotProvider::new());
    provider
        .preflight()
        .expect("copilot is installed and signed in");
    run_tools_e2e(
        provider,
        ProviderId::Copilot,
        COPILOT_MODEL,
        Effort::Default,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "spends quota; set XADE_E2E_TOOLS=1"]
async fn antigravity_fixes_the_readme_typo_with_xade_check() {
    gate!();
    let provider: Arc<dyn AgentProvider> = Arc::new(AntigravityProvider::new());
    provider
        .preflight()
        .expect("antigravity is installed and signed in");
    assert!(provider.models().iter().any(|m| m.id == ANTIGRAVITY_MODEL));
    run_tools_e2e(
        provider,
        ProviderId::Antigravity,
        ANTIGRAVITY_MODEL,
        Effort::Low,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "spends quota; set XADE_E2E_TOOLS=1"]
async fn grok_fixes_the_readme_typo_with_xade_check() {
    gate!();
    let provider: Arc<dyn AgentProvider> = Arc::new(GrokProvider::new());
    provider
        .preflight()
        .expect("grok is installed and signed in");
    assert!(provider.models().iter().any(|m| m.id == GROK_MODEL));
    if !provider.supports_tools() {
        eprintln!("skipped: Grok supports_tools() is false (rate-limited; tools off)");
        return;
    }
    run_tools_e2e(provider, ProviderId::Grok, GROK_MODEL, Effort::Default).await;
}
