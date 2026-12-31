//! One `claude` child process per session: spawn, three tasks, shutdown.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::Path;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::time::timeout;
use tracing::{debug, warn};
use xade_core::proc::LeadGroup;
use xade_core::{
    McpSpec, ProviderError, ProviderEvent, SessionCommand, SessionHandle, SpawnConfig,
};

use crate::frames::{parse_line, ControlRequest, InFrame, OutFrame};
use crate::translate::Translator;

const STDERR_LINES: usize = 50;
const STDIN_CLOSE_WAIT: Duration = Duration::from_secs(3);
const SIGTERM_WAIT: Duration = Duration::from_secs(2);
const DENY_MESSAGE: &str = "Denied by user";

type Stdin = Arc<tokio::sync::Mutex<Option<ChildStdin>>>;
/// `request_id` -> original tool input, echoed as `updatedInput` on a manual allow.
type Pending = Arc<Mutex<HashMap<String, Value>>>;
type StderrTail = Arc<Mutex<VecDeque<String>>>;
type Events = UnboundedSender<ProviderEvent>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn build_args(cfg: &SpawnConfig) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--permission-prompt-tool",
        "stdio",
        "--model",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.push(cfg.model_id.clone());
    if let Some(e) = cfg.effort.cli_value() {
        args.extend(["--effort".to_string(), e.to_string()]);
    }
    if let Some(id) = &cfg.resume {
        args.extend(["--resume".to_string(), id.clone()]);
    }
    if let Some(text) = &cfg.instructions {
        match xade_core::instructions::write_file(xade_core::instructions::INSTRUCTIONS_FILE, text)
        {
            Ok(path) => args.extend([
                "--append-system-prompt-file".to_string(),
                path.to_string_lossy().into_owned(),
            ]),
            Err(e) => {
                warn!(error = %e, "could not write Claude instructions; starting without them")
            }
        }
    }
    // Last: the flag takes every value after it.
    let specs: Vec<&McpSpec> = [cfg.computer_use.as_ref(), cfg.tools.as_ref()]
        .into_iter()
        .flatten()
        .collect();
    if !specs.is_empty() {
        args.extend(["--mcp-config".to_string(), mcp_config(&specs)]);
    }
    args
}

/// Adds Xade Code's servers beside the user's own (no `--strict-mcp-config`). The environment
/// values are references the CLI expands, so tokens are never on a command line.
fn mcp_config(specs: &[&McpSpec]) -> String {
    let mut servers = serde_json::Map::new();
    for spec in specs {
        let env: serde_json::Map<String, Value> = spec
            .env
            .iter()
            .map(|(name, _)| (name.clone(), Value::String(format!("${{{name}}}"))))
            .collect();
        servers.insert(
            spec.name.clone(),
            json!({
                "type": "stdio",
                "command": spec.command.to_string_lossy(),
                "args": spec.args,
                "env": env,
            }),
        );
    }
    json!({ "mcpServers": servers }).to_string()
}

const ENTRYPOINT_VAR: &str = "CLAUDE_CODE_ENTRYPOINT";
/// Entrypoint label the child reports. Left unset, `-p` traffic is labelled `sdk-cli`, which drains
/// the plan's 5-hour meter about twice as fast as an interactive client's label (`claude-vscode`,
/// measured A/B); Xade Code is a hands-on client and names itself rather than posing as another one.
const ENTRYPOINT: &str = "xade-code";
/// Identity a Claude Code or Claude Desktop session sets for itself. A child that inherits it looks
/// nested in that session and shares its messaging socket and token.
const HOST_SESSION_VARS: [&str; 9] = [
    "CLAUDECODE",
    "CLAUDE_PID",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_HOST_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_CHILD_NOTES_DIR",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_DESKTOP_APP_VERSION",
];

#[derive(Debug, PartialEq, Eq)]
enum Entrypoint {
    Set,
    /// The user chose one in their own shell.
    Keep,
    /// API-key billing: an unknown label may be refused, so the CLI default applies.
    Unset,
}

/// A label inherited from a host session (`CLAUDECODE` set) is a leak, not the user's choice.
fn entrypoint_choice(inherited: bool, host_session: bool, api_key: bool) -> Entrypoint {
    if inherited && !host_session {
        Entrypoint::Keep
    } else if api_key {
        Entrypoint::Unset
    } else {
        Entrypoint::Set
    }
}

#[cfg(test)]
fn command_in(
    binary: &Path,
    cfg: &SpawnConfig,
    var: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Command {
    command_with_args(binary, cfg, build_args(cfg), var)
}

fn command_with_args(
    binary: &Path,
    cfg: &SpawnConfig,
    args: Vec<String>,
    var: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Command {
    let mut cmd = Command::new(binary);
    cmd.args(args).current_dir(&cfg.cwd);
    if let Some(wiring) = &cfg.shell_wiring {
        cmd.envs(wiring.env_for(xade_core::ProviderId::Claude));
    }
    for spec in [cfg.computer_use.as_ref(), cfg.tools.as_ref()]
        .into_iter()
        .flatten()
    {
        cmd.envs(spec.env.iter().map(|(k, v)| (k, v)));
    }
    let host_session = var("CLAUDECODE").is_some();
    for name in HOST_SESSION_VARS {
        cmd.env_remove(name);
    }
    let api_key = var("ANTHROPIC_API_KEY").is_some_and(|v| !v.is_empty());
    match entrypoint_choice(var(ENTRYPOINT_VAR).is_some(), host_session, api_key) {
        Entrypoint::Set => cmd.env(ENTRYPOINT_VAR, ENTRYPOINT),
        Entrypoint::Keep => &mut cmd,
        Entrypoint::Unset => cmd.env_remove(ENTRYPOINT_VAR),
    };
    cmd
}

/// Spawns the child and its tasks. Must be called inside a tokio runtime.
pub fn spawn_session(binary: &Path, cfg: SpawnConfig) -> Result<SessionHandle, ProviderError> {
    let args = build_args(&cfg);
    let instructions_delivered =
        cfg.instructions.is_some() && args.iter().any(|a| a == "--append-system-prompt-file");
    let mut child = command_with_args(binary, &cfg, args, |k| std::env::var_os(k))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .lead_group()
        .spawn()
        .map_err(|e| ProviderError::Spawn(e.to_string()))?;
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(ProviderError::Spawn("child stdio unavailable".into()));
    };
    let pid = child.id();

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let stdin: Stdin = Arc::new(tokio::sync::Mutex::new(Some(stdin)));
    let auto = Arc::new(AtomicBool::new(cfg.auto_mode));
    let interrupted = Arc::new(AtomicBool::new(false));
    let pending: Pending = Arc::default();
    let stderr_tail: StderrTail = Arc::default();

    let translator = Translator::new(interrupted.clone());
    let tools_attached = cfg.tools.is_some();
    let reader = tokio::spawn(read_stdout(
        stdout,
        translator,
        ev_tx.clone(),
        stdin.clone(),
        auto.clone(),
        pending.clone(),
        tools_attached,
    ));
    let err_reader = tokio::spawn(read_stderr(stderr, stderr_tail.clone()));
    tokio::spawn(run(Session {
        child,
        pid,
        cmd_rx,
        events: ev_tx,
        stdin,
        auto,
        interrupted,
        pending,
        stderr_tail,
        reader,
        err_reader,
    }));

    Ok(SessionHandle {
        commands: cmd_tx,
        events: ev_rx,
        instructions_delivered,
    })
}

/// A tool only the user can answer: auto mode leaves it to them.
fn asks_the_user(tool_name: &str) -> bool {
    tool_name == xade_core::question::TOOL
}

/// The exact read-only check tool Claude names for our `xade_tools` server.
fn is_read_only_check_tool(tool_name: &str) -> bool {
    tool_name
        == format!(
            "mcp__{}__{}",
            xade_core::TOOLS_MCP_SERVER_NAME,
            xade_core::CHECK_TOOL_NAME
        )
}

/// Whether a `CanUseTool` request for `tool_name` is answered without asking the user. The
/// read-only check is auto-allowed only when `xade_tools` is attached to this process.
fn auto_allows(auto: bool, tools_attached: bool, tool_name: &str) -> bool {
    auto && !asks_the_user(tool_name) || tools_attached && is_read_only_check_tool(tool_name)
}

async fn send(stdin: &Stdin, frame: &OutFrame) -> io::Result<()> {
    let mut line = frame.0.to_string();
    line.push('\n');
    let mut guard = stdin.lock().await;
    let Some(w) = guard.as_mut() else {
        return Err(io::Error::from(io::ErrorKind::BrokenPipe));
    };
    w.write_all(line.as_bytes()).await?;
    w.flush().await
}

async fn read_stdout(
    stdout: ChildStdout,
    mut translator: Translator,
    events: Events,
    stdin: Stdin,
    auto: Arc<AtomicBool>,
    pending: Pending,
    tools_attached: bool,
) {
    let mut lines = BufReader::new(stdout).lines();
    loop {
        let line = match lines.next_line().await {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(e) => {
                tracing::warn!(error = %e, "reading claude stdout failed");
                break;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let frame = match parse_line(&line) {
            Ok(f) => f,
            Err(e) => {
                debug!("skipping unparsable frame: {e}");
                continue;
            }
        };
        if let InFrame::ControlRequest {
            request_id,
            request: ControlRequest::CanUseTool {
                tool_name, input, ..
            },
        } = &frame
        {
            if auto_allows(auto.load(Ordering::SeqCst), tools_attached, tool_name) {
                if let Err(e) = send(&stdin, &OutFrame::allow(request_id, input.clone())).await {
                    debug!("auto-allow write failed: {e}");
                }
                continue;
            }
            lock(&pending).insert(request_id.clone(), input.clone());
        }
        for ev in translator.on_frame(frame) {
            let _ = events.send(ev);
        }
    }
}

async fn read_stderr(stderr: ChildStderr, tail: StderrTail) {
    let mut lines = BufReader::new(stderr).lines();
    loop {
        let line = match lines.next_line().await {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(e) => {
                tracing::warn!(error = %e, "reading claude stderr failed");
                break;
            }
        };
        let mut t = lock(&tail);
        if t.len() == STDERR_LINES {
            t.pop_front();
        }
        t.push_back(line);
    }
}

struct Session {
    child: Child,
    pid: Option<u32>,
    cmd_rx: UnboundedReceiver<SessionCommand>,
    events: Events,
    stdin: Stdin,
    auto: Arc<AtomicBool>,
    interrupted: Arc<AtomicBool>,
    pending: Pending,
    stderr_tail: StderrTail,
    reader: tokio::task::JoinHandle<()>,
    err_reader: tokio::task::JoinHandle<()>,
}

/// Command loop; owns the child until `Exited` is emitted.
async fn run(mut s: Session) {
    let mut requested = false;
    let status = loop {
        tokio::select! {
            cmd = s.cmd_rx.recv() => match cmd {
                None | Some(SessionCommand::Shutdown) => {
                    requested = true;
                    break shutdown(&mut s.child, &s.stdin, s.pid).await;
                }
                Some(c) => handle_command(&s, c).await,
            },
            st = s.child.wait() => break st.ok(),
        }
    };

    // Let the readers drain what the child wrote before we report the exit.
    for reader in [&mut s.reader, &mut s.err_reader] {
        match timeout(SIGTERM_WAIT, reader).await {
            Ok(Err(e)) => tracing::warn!(error = %e, "claude reader task failed"),
            Err(_) => tracing::warn!("claude reader task did not finish"),
            Ok(Ok(())) => {}
        }
    }

    let code = status.and_then(|st| st.code());
    if !requested && code != Some(0) {
        let tail: Vec<String> = lock(&s.stderr_tail).iter().cloned().collect();
        let _ = s
            .events
            .send(ProviderEvent::Error(xade_core::unexpected_exit_message(
                "claude", status, &tail,
            )));
    }
    let _ = s.events.send(ProviderEvent::Exited { code });
}

async fn handle_command(s: &Session, cmd: SessionCommand) {
    let frame = match cmd {
        SessionCommand::SendPrompt(text) => {
            s.interrupted.store(false, Ordering::SeqCst);
            OutFrame::user_message(&text)
        }
        SessionCommand::Interrupt => {
            s.interrupted.store(true, Ordering::SeqCst);
            OutFrame::interrupt(&uuid::Uuid::new_v4().to_string())
        }
        SessionCommand::RespondPermission {
            request_id,
            allow,
            updated_input,
        } => {
            let input = lock(&s.pending).remove(&request_id);
            if allow {
                let updated = updated_input.and_then(|json| serde_json::from_str(&json).ok());
                OutFrame::allow(&request_id, updated.or(input).unwrap_or_else(|| json!({})))
            } else {
                OutFrame::deny(&request_id, DENY_MESSAGE)
            }
        }
        SessionCommand::SetAutoMode(on) => {
            s.auto.store(on, Ordering::SeqCst);
            return;
        }
        SessionCommand::Shutdown => return,
    };
    if let Err(e) = send(&s.stdin, &frame).await {
        let _ = s
            .events
            .send(ProviderEvent::Error(format!("write to claude failed: {e}")));
    }
}

/// Close stdin, wait 3 s, terminate the group, wait 2 s, kill it.
async fn shutdown(child: &mut Child, stdin: &Stdin, pid: Option<u32>) -> Option<ExitStatus> {
    if let Ok(mut g) = timeout(Duration::from_secs(1), stdin.lock()).await {
        g.take();
    }
    if let Ok(st) = timeout(STDIN_CLOSE_WAIT, child.wait()).await {
        return st.ok();
    }
    killpg(pid, false);
    if let Ok(st) = timeout(SIGTERM_WAIT, child.wait()).await {
        return st.ok();
    }
    killpg(pid, true);
    child.wait().await.ok()
}

fn killpg(pid: Option<u32>, force: bool) {
    if let Some(pid) = pid {
        xade_core::proc::kill_group(pid, force);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xade_core::Effort;

    fn cfg(effort: Effort, resume: Option<&str>) -> SpawnConfig {
        SpawnConfig {
            shell_wiring: None,
            cwd: ".".into(),
            model_id: "haiku".into(),
            effort,
            auto_mode: false,
            resume: resume.map(String::from),
            computer_use: None,
            tools: None,
            instructions: None,
        }
    }

    #[test]
    fn args_default() {
        let a = build_args(&cfg(Effort::Default, None));
        assert!(a.ends_with(&["--model".into(), "haiku".into()]));
        assert!(!a.contains(&"--effort".to_string()));
        assert!(!a.contains(&"--setting-sources".to_string()));
    }

    /// `Some(None)` is a removed variable, `None` one the command does not touch.
    fn env_of(cmd: &Command, name: &str) -> Option<Option<String>> {
        cmd.as_std()
            .get_envs()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
    }

    fn spawn_env(vars: &[(&str, &str)]) -> Command {
        let vars: Vec<(String, std::ffi::OsString)> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), (*v).into()))
            .collect();
        command_in(Path::new("claude"), &cfg(Effort::Default, None), |k| {
            vars.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
        })
    }

    #[test]
    fn child_reports_its_own_entrypoint() {
        let cmd = spawn_env(&[]);
        assert_eq!(
            env_of(&cmd, "CLAUDE_CODE_ENTRYPOINT"),
            Some(Some("xade-code".into()))
        );
    }

    #[test]
    fn a_host_sessions_entrypoint_is_replaced_not_inherited() {
        let cmd = spawn_env(&[
            ("CLAUDECODE", "1"),
            ("CLAUDE_CODE_ENTRYPOINT", "claude-desktop"),
        ]);
        assert_eq!(
            env_of(&cmd, "CLAUDE_CODE_ENTRYPOINT"),
            Some(Some("xade-code".into()))
        );
        for name in HOST_SESSION_VARS {
            assert_eq!(env_of(&cmd, name), Some(None), "{name} must be removed");
        }
    }

    #[test]
    fn an_entrypoint_the_user_set_is_kept() {
        let cmd = spawn_env(&[("CLAUDE_CODE_ENTRYPOINT", "mine")]);
        assert_eq!(env_of(&cmd, "CLAUDE_CODE_ENTRYPOINT"), None);
    }

    #[test]
    fn api_key_billing_leaves_the_entrypoint_to_the_cli() {
        let cmd = spawn_env(&[("ANTHROPIC_API_KEY", "k")]);
        assert_eq!(env_of(&cmd, "CLAUDE_CODE_ENTRYPOINT"), Some(None));
        let empty = spawn_env(&[("ANTHROPIC_API_KEY", "")]);
        assert_eq!(
            env_of(&empty, "CLAUDE_CODE_ENTRYPOINT"),
            Some(Some("xade-code".into())),
            "an empty key is no key"
        );
    }

    #[test]
    fn computer_use_adds_the_mcp_server_without_secrets_in_the_arguments() {
        let mut with = cfg(Effort::Default, Some("abc"));
        with.computer_use = Some(McpSpec {
            name: xade_core::computer::SERVER_NAME.to_string(),
            command: "/apps/xade".into(),
            args: vec!["--mcp-computer".into()],
            env: vec![("XADE_COMPUTER_TOKEN".into(), "secret".into())],
        });
        let args = build_args(&with);
        assert_eq!(args[args.len() - 2], "--mcp-config");
        assert!(!args.contains(&"--strict-mcp-config".to_string()));
        assert!(args.iter().all(|a| !a.contains("secret")), "{args:?}");
        let config: Value = serde_json::from_str(&args[args.len() - 1]).expect("json");
        assert_eq!(
            config["mcpServers"]["xade_computer"],
            json!({
                "type": "stdio",
                "command": "/apps/xade",
                "args": ["--mcp-computer"],
                "env": {"XADE_COMPUTER_TOKEN": "${XADE_COMPUTER_TOKEN}"},
            })
        );
        let cmd = command_in(Path::new("claude"), &with, |_| None);
        assert_eq!(
            env_of(&cmd, "XADE_COMPUTER_TOKEN"),
            Some(Some("secret".into()))
        );
        assert!(!build_args(&cfg(Effort::Default, None)).contains(&"--mcp-config".to_string()));
    }

    #[test]
    fn args_effort_and_resume() {
        let a = build_args(&cfg(Effort::XHigh, Some("abc")));
        assert!(a.ends_with(&[
            "--effort".into(),
            "xhigh".into(),
            "--resume".into(),
            "abc".into()
        ]));
    }

    #[test]
    fn instructions_go_to_append_system_prompt_file_for_new_and_resumed_sessions() {
        let root = std::env::temp_dir().join(format!("xade-claude-instr-{}", uuid::Uuid::new_v4()));
        xade_core::instructions::with_root(&root, || {
            for resume in [None, Some("abc")] {
                let mut with = cfg(Effort::Default, resume);
                with.instructions = Some("[Xade Checks]\ncheck".into());
                let args = build_args(&with);
                let at = args
                    .iter()
                    .position(|a| a == "--append-system-prompt-file")
                    .expect("flag");
                let path = &args[at + 1];
                assert!(!path.contains("[Xade Checks]"), "text stays out of argv");
                assert_eq!(
                    std::fs::read_to_string(path).expect("instruction file"),
                    "[Xade Checks]\ncheck"
                );
                assert!(!args.iter().any(|a| a == "[Xade Checks]\ncheck"));
                assert!(!args.contains(&"--append-system-prompt".to_string()));
            }
            let mut with = cfg(Effort::Default, Some("abc"));
            with.instructions = Some("[Xade Checks]".into());
            with.computer_use = Some(McpSpec {
                name: xade_core::computer::SERVER_NAME.to_string(),
                command: "/apps/xade".into(),
                args: vec!["--mcp-computer".into()],
                env: Vec::new(),
            });
            let args = build_args(&with);
            assert_eq!(args[args.len() - 2], "--mcp-config");
            let at = args
                .iter()
                .position(|a| a == "--append-system-prompt-file")
                .expect("flag");
            assert!(at < args.len() - 2);
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    fn tool_spec() -> McpSpec {
        McpSpec {
            name: xade_core::TOOLS_MCP_SERVER_NAME.to_string(),
            command: "/apps/xade".into(),
            args: vec!["--mcp-tools".into(), "/w".into()],
            env: vec![("XADE_TOOLS_TEST".into(), "t".into())],
        }
    }

    #[test]
    fn mcp_config_combines_zero_one_or_both_servers() {
        let base = build_args(&cfg(Effort::Default, None));
        assert!(!base.contains(&"--mcp-config".to_string()));

        let mut tools = cfg(Effort::Default, None);
        tools.tools = Some(tool_spec());
        let args = build_args(&tools);
        assert_eq!(args[args.len() - 2], "--mcp-config");
        let config: Value = serde_json::from_str(&args[args.len() - 1]).expect("json");
        assert_eq!(
            config["mcpServers"]["xade_tools"],
            json!({
                "type": "stdio",
                "command": "/apps/xade",
                "args": ["--mcp-tools", "/w"],
                "env": {"XADE_TOOLS_TEST": "${XADE_TOOLS_TEST}"},
            })
        );
        assert_eq!(config["mcpServers"].as_object().map(|m| m.len()), Some(1));

        let mut both = tools;
        both.computer_use = Some(McpSpec {
            name: xade_core::computer::SERVER_NAME.to_string(),
            command: "/apps/xade".into(),
            args: vec!["--mcp-computer".into()],
            env: vec![("XADE_COMPUTER_TOKEN".into(), "secret".into())],
        });
        let args = build_args(&both);
        assert_eq!(
            args.iter().filter(|a| *a == "--mcp-config").count(),
            1,
            "one combined config"
        );
        assert_eq!(args[args.len() - 2], "--mcp-config");
        assert!(args.iter().all(|a| !a.contains("secret")));
        let config: Value = serde_json::from_str(&args[args.len() - 1]).expect("json");
        let servers = config["mcpServers"].as_object().expect("servers");
        assert_eq!(servers.len(), 2);
        assert!(servers.contains_key("xade_tools"));
        assert!(servers.contains_key("xade_computer"));
        let cmd = command_in(Path::new("claude"), &both, |_| None);
        assert_eq!(
            env_of(&cmd, "XADE_TOOLS_TEST"),
            Some(Some("t".into())),
            "tools env reaches the child"
        );
        assert_eq!(
            env_of(&cmd, "XADE_COMPUTER_TOKEN"),
            Some(Some("secret".into()))
        );
    }

    #[test]
    fn auto_off_allows_only_the_exact_xade_check_tool_without_asking() {
        let check = "mcp__xade_tools__xade_check";
        assert!(auto_allows(false, true, check));
        assert!(
            !auto_allows(false, false, check),
            "no tools server, no exemption"
        );
        assert!(auto_allows(true, false, check));
        assert!(!auto_allows(false, true, "mcp__xade_computer__computer"));
        assert!(!auto_allows(false, true, "Bash"));
        assert!(!auto_allows(false, true, xade_core::question::TOOL));
        assert!(!auto_allows(
            false,
            true,
            "mcp__xade_tools__xade_check_extra"
        ));
        assert!(!auto_allows(false, true, "mcp__other__xade_check"));
        assert!(auto_allows(true, true, "mcp__xade_computer__computer"));
        assert!(auto_allows(true, true, "Bash"));
        assert!(
            !auto_allows(true, true, xade_core::question::TOOL),
            "questions always ask the user"
        );
    }
}
