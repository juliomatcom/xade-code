#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use xade_core::{ShellEngine, ShellWireMessage};

static NEXT_SANDBOX: AtomicU64 = AtomicU64::new(0);

fn find_in_path(name: &str) -> PathBuf {
    for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap()) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("missing {name}");
}

struct Sandbox {
    dir: PathBuf,
    shell_dir: PathBuf,
    bash: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Self {
        let id = NEXT_SANDBOX.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "xade-shell-test-{}-{name}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shell_dir = dir.join("shell");
        std::fs::create_dir_all(&shell_dir).unwrap();
        Self {
            dir,
            shell_dir,
            bash: find_in_path("bash"),
        }
    }

    fn command(&self, port: Option<u16>, token: Option<&str>) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_xade-shell"));
        cmd.current_dir(&self.dir);
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("XADE_SHELL_") {
                cmd.env_remove(key);
            }
        }
        cmd.env("XADE_SHELL_DIR", &self.shell_dir);
        cmd.env("XADE_SHELL_SESSION", "test-session");
        cmd.env("XADE_SHELL_ORIG_SHELL", &self.bash);
        if let Some(port) = port {
            cmd.env("XADE_SHELL_PORT", port.to_string());
        }
        if let Some(token) = token {
            cmd.env("XADE_SHELL_TOKEN", token);
        }
        cmd
    }

    fn bash(&self, script: &str) -> Output {
        Command::new(&self.bash)
            .args(["-c", script])
            .current_dir(&self.dir)
            .output()
            .unwrap()
    }

    fn run_xade(&self, port: Option<u16>, token: Option<&str>, script: &str) -> Output {
        self.command(port, token)
            .args(["-c", script])
            .output()
            .unwrap()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

enum Mode {
    Ok,
    Reject,
    Slow,
}

struct Server {
    port: u16,
    messages: Arc<Mutex<Vec<ShellWireMessage>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Server {
    fn start(mode: Mode) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let messages = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_messages = Arc::clone(&messages);
        let thread_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !thread_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        handle_connection(&mut stream, &mode, &thread_messages, &thread_stop);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            port,
            messages,
            stop,
            handle: Some(handle),
        }
    }

    fn wait_message(&self) -> ShellWireMessage {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(message) = self.messages.lock().unwrap().first().cloned() {
                return message;
            }
            if Instant::now() > deadline {
                panic!("no telemetry message received");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_connection(
    stream: &mut TcpStream,
    mode: &Mode,
    messages: &Arc<Mutex<Vec<ShellWireMessage>>>,
    stop: &Arc<AtomicBool>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
        return;
    }
    if let Ok(message) = serde_json::from_str::<ShellWireMessage>(line.trim()) {
        messages.lock().unwrap().push(message);
    }
    match mode {
        Mode::Ok => {
            let _ = stream.write_all(b"{\"ok\":true}\n");
        }
        Mode::Reject => {
            let _ = stream.write_all(b"{\"ok\":false}\n");
        }
        Mode::Slow => {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(20));
            }
            let _ = stream.write_all(b"{\"ok\":true}\n");
        }
    }
}

fn closed_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

#[test]
fn output_exit_and_cwd_match_bash() {
    let sandbox = Sandbox::new("basic");
    let server = Server::start(Mode::Ok);
    let script = "printf 'a\\nb\\n' | tr a-z A-Z; exit 7";
    let actual = sandbox.run_xade(Some(server.port), Some("secret"), script);
    let expected = sandbox.bash(script);
    assert_eq!(actual.status.code(), expected.status.code());
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stderr, expected.stderr);
    assert_eq!(actual.status.code(), Some(7));
    assert_eq!(actual.stdout, b"A\nB\n");

    let message = server.wait_message();
    assert_eq!(message.auth, "secret");
    assert_eq!(message.session_id, "test-session");
    let run = message.run;
    assert_eq!(run.engine, ShellEngine::Brush);
    assert_eq!(run.cmd, script);
    assert_eq!(run.exit, 7);
    let expected_cwd = std::fs::canonicalize(&sandbox.dir).unwrap();
    assert_eq!(
        std::fs::canonicalize(Path::new(&run.cwd)).unwrap(),
        expected_cwd
    );
    assert_eq!(run.pipes.len(), 2);
    assert_eq!(run.pipes[0].stages.len(), 2);
    assert_eq!(run.pipes[0].stages[0].cmd, "printf 'a\\nb\\n'");
    assert_eq!(run.pipes[0].stages[1].cmd, "tr a-z A-Z");
    assert_eq!(run.pipes[0].stages[1].exit, Some(0));
    assert_eq!(run.pipes[1].stages[0].cmd, "exit 7");
    assert_eq!(run.pipes[1].stages[0].exit, Some(7));
}

#[test]
fn background_job_falls_back_to_host_and_survives() {
    let sandbox = Sandbox::new("background");
    let server = Server::start(Mode::Ok);
    let script = "sh -c 'sleep 0.4; echo done > marker' >/dev/null 2>&1 & echo started";
    let started = Instant::now();
    let actual = sandbox.run_xade(Some(server.port), Some("secret"), script);
    let elapsed = started.elapsed();
    assert_eq!(actual.status.code(), Some(0));
    assert_eq!(actual.stdout, b"started\n");
    assert!(
        elapsed < Duration::from_millis(350),
        "background waited: {elapsed:?}"
    );

    let marker = sandbox.dir.join("marker");
    let deadline = Instant::now() + Duration::from_secs(3);
    while !marker.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "done\n");

    let message = server.wait_message();
    assert_eq!(message.run.engine, ShellEngine::Host);
    assert!(message.run.pipes.is_empty());
    assert_eq!(message.run.cmd, script);
}

#[test]
fn yes_head_returns_fast_with_stage_exit_141() {
    let sandbox = Sandbox::new("yes");
    let server = Server::start(Mode::Ok);
    let script = "yes | head -1";
    let started = Instant::now();
    let actual = sandbox.run_xade(Some(server.port), Some("secret"), script);
    let elapsed = started.elapsed();
    let expected = sandbox.bash(script);
    assert_eq!(actual.status.code(), expected.status.code());
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stdout, b"y\n");
    assert!(
        elapsed < Duration::from_secs(2),
        "yes | head -1 hung: {elapsed:?}"
    );

    let message = server.wait_message();
    let stages = &message.run.pipes[0].stages;
    assert_eq!(stages.len(), 2);
    assert_eq!(stages[0].exit, Some(141));
    assert_eq!(stages[1].exit, Some(0));
    assert_eq!(stages[1].out, None);
}

#[test]
fn binary_pipe_is_byte_identical() {
    let sandbox = Sandbox::new("binary");
    let server = Server::start(Mode::Ok);
    let bytes: Vec<u8> = (0..=255_u8).cycle().take(4096).collect();
    std::fs::write(sandbox.dir.join("binary.bin"), &bytes).unwrap();
    let script = "cat binary.bin | cat";
    let actual = sandbox.run_xade(Some(server.port), Some("secret"), script);
    let expected = sandbox.bash(script);
    assert_eq!(actual.status.code(), Some(0));
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stdout, bytes);

    let message = server.wait_message();
    let stage = &message.run.pipes[0].stages[0];
    assert!(stage.out.is_some());
    assert!(!stage.cut);
}

#[test]
fn claude_envelope_records_only_the_user_command() {
    let sandbox = Sandbox::new("envelope");
    let server = Server::start(Mode::Ok);
    let snapshot = sandbox.dir.join("snapshot.sh");
    std::fs::write(
        &snapshot,
        "export SNAP=hello_from_snapshot\necho snapshot-ran | cat > /dev/null\n",
    )
    .unwrap();
    let cwd_file = sandbox.dir.join("claude-cwd");
    let user_cmd = "echo \"$SNAP\" | tr a-z A-Z";
    let escaped = format!("'{}'", user_cmd.replace('\'', "'\\''"));
    let script = format!(
        "source {} && eval {} < /dev/null && pwd -P >| {}",
        snapshot.display(),
        escaped,
        cwd_file.display()
    );

    let actual = sandbox.run_xade(Some(server.port), Some("secret"), &script);
    let expected = sandbox.bash(&script);
    assert_eq!(actual.status.code(), expected.status.code());
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stdout, b"HELLO_FROM_SNAPSHOT\n");
    assert_eq!(
        std::fs::read_to_string(&cwd_file).unwrap().trim(),
        std::fs::canonicalize(&sandbox.dir)
            .unwrap()
            .to_string_lossy()
    );

    let message = server.wait_message();
    let run = message.run;
    assert_eq!(run.engine, ShellEngine::Brush);
    assert_eq!(run.cmd, user_cmd);
    assert_eq!(run.pipes.len(), 1);
    assert_eq!(run.pipes[0].stages.len(), 2);
    assert_eq!(run.pipes[0].stages[0].cmd, "echo \"$SNAP\"");
    assert_eq!(run.pipes[0].stages[1].cmd, "tr a-z A-Z");
    for pipe in &run.pipes {
        for stage in &pipe.stages {
            assert!(!stage.cmd.contains("snapshot"));
            assert!(!stage.cmd.contains("pwd -P"));
        }
    }
}

fn escape_single(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn wait_for_file(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !path.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(path.exists(), "missing {}", path.display());
}

fn kill_pid(pid: u32, signal: &str) {
    let _ = Command::new("kill")
        .args([signal, &pid.to_string()])
        .status();
}

#[test]
fn sigterm_forwarded_to_child_pid_matches_bash() {
    let sandbox = Sandbox::new("signal");
    let server = Server::start(Mode::Ok);
    let script = "trap 'exit 7' TERM; while :; do sleep 0.05; done";

    let mut xade = sandbox
        .command(Some(server.port), Some("secret"))
        .args(["-c", script])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut bash = Command::new(&sandbox.bash)
        .args(["-c", script])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    thread::sleep(Duration::from_millis(300));
    assert!(Command::new("kill")
        .args(["-TERM", &xade.id().to_string()])
        .status()
        .unwrap()
        .success());
    assert!(Command::new("kill")
        .args(["-TERM", &bash.id().to_string()])
        .status()
        .unwrap()
        .success());

    let xade_status = wait_child(&mut xade);
    let bash_status = wait_child(&mut bash);
    assert_eq!(xade_status.code(), bash_status.code());
    assert_eq!(xade_status.code(), Some(7));
    assert_eq!(xade_core::proc::signal_of_status(&xade_status), None);
    assert_eq!(xade_core::proc::signal_of_status(&bash_status), None);

    let message = server.wait_message();
    assert_eq!(message.run.engine, ShellEngine::Host);
    assert_eq!(message.run.cmd, script);
    assert_eq!(message.run.exit, 7);
}

fn wait_child(child: &mut std::process::Child) -> std::process::ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("child did not exit in time");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn host_child_stays_in_the_provider_process_group() {
    let sandbox = Sandbox::new("pgid");
    let server = Server::start(Mode::Ok);
    let script = "echo $$ > bash.pid; sleep 30 & wait";
    let mut child = sandbox
        .command(Some(server.port), Some("secret"))
        .args(["-c", script])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid_file = sandbox.dir.join("bash.pid");
    wait_for_file(&pid_file);
    let bash_pid: u32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let pgid = |pid: u32| -> String {
        let output = Command::new("ps")
            .args(["-o", "pgid=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    };
    assert_eq!(pgid(child.id()), pgid(bash_pid));
    kill_pid(child.id(), "-KILL");
    kill_pid(bash_pid, "-KILL");
    let _ = child.wait();
}

#[test]
fn real_claude_envelope_prefix_is_opaque_and_runs_in_brush() {
    let sandbox = Sandbox::new("real-envelope");
    let server = Server::start(Mode::Ok);
    let snapshot = sandbox.dir.join("snapshot.sh");
    std::fs::write(&snapshot, "export SNAP=from_snapshot\n").unwrap();
    let cwd_file = sandbox.dir.join("claude-cwd");
    let user_cmd = "echo \"$SNAP\" | tr a-z A-Z";
    let prefix = format!(
        "source {} 2>/dev/null || true && \\builtin shopt -u extglob failglob 2>/dev/null || true && {{ \\builtin unalias -- 'which'; \\builtin unset -f -- 'which'; }} >/dev/null 2>&1 || true && {{ 'eval' 'echo prefix >/dev/null || :' 2>/dev/null || :; }}",
        snapshot.display()
    );
    let script = format!(
        "{prefix} && eval {} < /dev/null && pwd -P >| {}",
        escape_single(user_cmd),
        cwd_file.display()
    );
    let actual = sandbox.run_xade(Some(server.port), Some("secret"), &script);
    let expected = sandbox.bash(&script);
    assert_eq!(actual.status.code(), expected.status.code());
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stdout, b"FROM_SNAPSHOT\n");

    let message = server.wait_message();
    let run = message.run;
    assert_eq!(run.engine, ShellEngine::Brush);
    assert_eq!(run.cmd, user_cmd);
    assert_eq!(run.pipes.len(), 1);
    assert_eq!(run.pipes[0].stages.len(), 2);
    assert_eq!(run.pipes[0].stages[0].cmd, "echo \"$SNAP\"");
    assert_eq!(run.pipes[0].stages[1].cmd, "tr a-z A-Z");
}

#[test]
fn envelope_suppresses_errexit_on_the_left_of_and() {
    let sandbox = Sandbox::new("envelope-sete");
    let server = Server::start(Mode::Ok);
    let snapshot = sandbox.dir.join("snapshot.sh");
    std::fs::write(&snapshot, "export SNAP=1\n").unwrap();
    let cwd_file = sandbox.dir.join("claude-cwd");
    let user_cmd = "set -e; false; echo x";
    let script = format!(
        "source {} && eval {} && pwd -P >| {}",
        snapshot.display(),
        escape_single(user_cmd),
        cwd_file.display()
    );
    let actual = sandbox.run_xade(Some(server.port), Some("secret"), &script);
    assert_eq!(actual.status.code(), Some(0));
    assert_eq!(actual.stdout, b"x\n");
    // macOS ships bash 3.2, which predates bash 4.1's POSIX fix for `set -e` inside `eval` on the left of `&&`.
    let bash_ver = sandbox.bash("printf '%s' \"${BASH_VERSINFO[0]}\"");
    if String::from_utf8_lossy(&bash_ver.stdout)
        .trim()
        .parse::<u32>()
        .is_ok_and(|major| major >= 4)
    {
        let expected = sandbox.bash(&script);
        assert_eq!(actual.status.code(), expected.status.code());
        assert_eq!(actual.stdout, expected.stdout);
    }
    let message = server.wait_message();
    assert_eq!(message.run.engine, ShellEngine::Brush);
    assert_eq!(message.run.cmd, user_cmd);
}

#[test]
fn dollar_zero_is_the_resolved_host_bash_path() {
    let sandbox = Sandbox::new("dollar-zero");
    let server = Server::start(Mode::Ok);
    let script = "printf '%s\\n' \"$0\"";
    let actual = sandbox.run_xade(Some(server.port), Some("secret"), script);
    assert_eq!(actual.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&actual.stdout).trim(),
        sandbox.bash.to_string_lossy()
    );
    let _ = server.wait_message();
}

#[test]
fn bash_env_routes_to_the_host_shell() {
    let sandbox = Sandbox::new("bash-env");
    let server = Server::start(Mode::Ok);
    let bash_env = sandbox.dir.join("bash_env.sh");
    std::fs::write(&bash_env, "echo from-bash-env\n").unwrap();
    let script = "echo hi";
    let mut command = sandbox.command(Some(server.port), Some("secret"));
    command.env("BASH_ENV", &bash_env);
    command.args(["-c", script]);
    let actual = command.output().unwrap();
    let expected = Command::new(&sandbox.bash)
        .args(["-c", script])
        .env("BASH_ENV", &bash_env)
        .current_dir(&sandbox.dir)
        .output()
        .unwrap();
    assert_eq!(actual.status.code(), expected.status.code());
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stdout, b"from-bash-env\nhi\n");
    let message = server.wait_message();
    assert_eq!(message.run.engine, ShellEngine::Host);
    assert!(message.run.pipes.is_empty());
}

#[test]
fn exit_traps_run_at_the_end_of_brush_runs() {
    let sandbox = Sandbox::new("exit-trap");
    let server = Server::start(Mode::Ok);
    let script = "builtin trap 'echo bye' EXIT; echo hi";
    let actual = sandbox.run_xade(Some(server.port), Some("secret"), script);
    let expected = sandbox.bash(script);
    assert_eq!(actual.status.code(), expected.status.code());
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stdout, b"hi\nbye\n");
    let message = server.wait_message();
    assert_eq!(message.run.engine, ShellEngine::Brush);

    let server = Server::start(Mode::Ok);
    let snapshot = sandbox.dir.join("snapshot.sh");
    std::fs::write(&snapshot, "export SNAP=1\n").unwrap();
    let cwd_file = sandbox.dir.join("claude-cwd");
    let envelope = format!(
        "trap 'echo bye' EXIT && source {} && eval {} && pwd -P >| {}",
        snapshot.display(),
        escape_single("echo hi"),
        cwd_file.display()
    );
    let actual = sandbox.run_xade(Some(server.port), Some("secret"), &envelope);
    let expected = sandbox.bash(&envelope);
    assert_eq!(actual.status.code(), expected.status.code());
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stdout, b"hi\nbye\n");
    let message = server.wait_message();
    assert_eq!(message.run.engine, ShellEngine::Brush);
}

#[test]
fn path_without_bash_falls_back_to_bin_bash() {
    let sandbox = Sandbox::new("path-fallback");
    let server = Server::start(Mode::Ok);
    let empty_path = sandbox.dir.join("empty-path");
    std::fs::create_dir_all(&empty_path).unwrap();
    let script = "if true; then echo hi; echo bye; fi";
    let mut command = sandbox.command(Some(server.port), Some("secret"));
    command
        .env_remove("XADE_SHELL_ORIG_SHELL")
        .env_remove("XADE_SHELL_ORIG_OVERRIDE")
        .env("PATH", &empty_path);
    command.args(["-c", script]);
    let actual = command.output().unwrap();
    assert_eq!(actual.status.code(), Some(0));
    assert_eq!(actual.stdout, b"hi\nbye\n");
    let message = server.wait_message();
    assert_eq!(message.run.engine, ShellEngine::Host);
}

#[test]
fn set_e_stops_after_failure() {
    let sandbox = Sandbox::new("sete");
    let server = Server::start(Mode::Ok);
    let script = "set -e; false; echo should-not-print";
    let actual = sandbox.run_xade(Some(server.port), Some("secret"), script);
    let expected = sandbox.bash(script);
    assert_eq!(actual.status.code(), expected.status.code());
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stdout, b"");
    assert_eq!(actual.status.code(), Some(1));
    let message = server.wait_message();
    assert_eq!(message.run.exit, 1);
}

#[test]
fn hidden_failure_before_tail_records_exit_and_output() {
    let sandbox = Sandbox::new("hidden");
    let server = Server::start(Mode::Ok);
    let script =
        "sh -c 'i=0; while [ $i -lt 12 ]; do echo FAILED-$i; i=$((i+1)); done; exit 101' | tail -5";
    let actual = sandbox.run_xade(Some(server.port), Some("secret"), script);
    let expected = sandbox.bash(script);
    assert_eq!(actual.status.code(), expected.status.code());
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(
        actual.stdout,
        b"FAILED-7\nFAILED-8\nFAILED-9\nFAILED-10\nFAILED-11\n"
    );

    let message = server.wait_message();
    let stages = &message.run.pipes[0].stages;
    assert_eq!(stages.len(), 2);
    assert_eq!(stages[0].exit, Some(101));
    assert_eq!(stages[1].exit, Some(0));
    let hidden = stages[0].out.as_deref().unwrap();
    assert!(hidden.contains("FAILED-0\n"), "{hidden:?}");
    assert!(hidden.contains("FAILED-6\n"), "{hidden:?}");
    assert_eq!(stages[1].out, None);
}

#[test]
fn missing_slow_and_rejecting_servers_are_silent_and_fast() {
    let sandbox = Sandbox::new("servers");
    let script = "printf 'hello\\n' | tr a-z A-Z";
    let expected = sandbox.bash(script);

    let missing_port = closed_port();
    let started = Instant::now();
    let missing = sandbox.run_xade(Some(missing_port), Some("secret"), script);
    let missing_elapsed = started.elapsed();
    assert_eq!(missing.status.code(), expected.status.code());
    assert_eq!(missing.stdout, expected.stdout);
    assert_eq!(missing.stderr, expected.stderr);
    assert!(missing_elapsed < Duration::from_secs(2));

    let reject = Server::start(Mode::Reject);
    let started = Instant::now();
    let rejected = sandbox.run_xade(Some(reject.port), Some("secret"), script);
    let reject_elapsed = started.elapsed();
    assert_eq!(rejected.status.code(), expected.status.code());
    assert_eq!(rejected.stdout, expected.stdout);
    assert_eq!(rejected.stderr, expected.stderr);
    assert!(reject_elapsed < Duration::from_millis(800));
    let _ = reject.wait_message();

    let slow = Server::start(Mode::Slow);
    let started = Instant::now();
    let slowed = sandbox.run_xade(Some(slow.port), Some("secret"), script);
    let slow_elapsed = started.elapsed();
    assert_eq!(slowed.status.code(), expected.status.code());
    assert_eq!(slowed.stdout, expected.stdout);
    assert_eq!(slowed.stderr, expected.stderr);
    assert!(
        slow_elapsed <= missing_elapsed + Duration::from_millis(400),
        "slow server added too much: missing={missing_elapsed:?}, slow={slow_elapsed:?}"
    );
    assert!(slow_elapsed < Duration::from_secs(2));
    let _ = slow.wait_message();
}

#[test]
fn missing_token_acts_as_plain_shell() {
    let sandbox = Sandbox::new("plain");
    let script = "echo plain";
    let actual = sandbox.run_xade(None, None, script);
    let expected = sandbox.bash(script);
    assert_eq!(actual.status.code(), expected.status.code());
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stderr, expected.stderr);
}

#[test]
fn environment_is_cleaned_and_overrides_restored() {
    let sandbox = Sandbox::new("env");
    let server = Server::start(Mode::Ok);
    let user_claude_shell = sandbox.dir.join("user-bash");
    std::fs::write(&user_claude_shell, "#!/bin/sh\n").unwrap();
    let original_path = std::env::var_os("PATH").unwrap();
    let mut path_with_dir = std::env::split_paths(&original_path).collect::<Vec<_>>();
    path_with_dir.insert(0, sandbox.shell_dir.clone());
    let path_with_dir = std::env::join_paths(path_with_dir).unwrap();

    let script = "printf '%s\\n%s\\n%s\\n' \"$SHELL\" \"$CLAUDE_CODE_SHELL\" \"$PATH\"; env | grep '^XADE_SHELL_' || true";
    let actual = sandbox
        .command(Some(server.port), Some("secret"))
        .env("PATH", &path_with_dir)
        .env("SHELL", sandbox.shell_dir.join("bash"))
        .env("CLAUDE_CODE_SHELL", sandbox.shell_dir.join("bash"))
        .env("XADE_SHELL_OVERRIDE", "CLAUDE_CODE_SHELL")
        .env("XADE_SHELL_ORIG_OVERRIDE", &user_claude_shell)
        .args(["-c", script])
        .output()
        .unwrap();
    assert_eq!(actual.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&actual.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines[0], sandbox.bash.to_string_lossy());
    assert_eq!(lines[1], user_claude_shell.to_string_lossy());
    assert!(!lines[2]
        .split(':')
        .any(|entry| Path::new(entry) == sandbox.shell_dir));
    assert!(!stdout.contains("XADE_SHELL_"), "{stdout}");
    let _ = server.wait_message();
}
