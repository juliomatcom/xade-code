#![allow(clippy::unwrap_used)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use xade_core::{
    ProviderId, ShellEngine, ShellPipeWire, ShellPlatform, ShellProxyInactiveReason,
    ShellProxyStatus, ShellRunWire, ShellStageWire, ShellWireMessage, SHELL_RUN_SCHEMA_VERSION,
};

use super::*;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

fn make_run(cmd: &str, start: i64, end: i64, exit: i32) -> ShellRunWire {
    ShellRunWire {
        v: SHELL_RUN_SCHEMA_VERSION,
        engine: ShellEngine::Brush,
        cmd: cmd.to_owned(),
        cwd: "/repo".into(),
        start,
        end,
        exit,
        pipes: vec![ShellPipeWire {
            cwd: "/repo".into(),
            stages: vec![ShellStageWire {
                cmd: cmd.to_owned(),
                exit: Some(exit),
                out: Some("tail".into()),
                cut: false,
            }],
        }],
    }
}

fn message(session: &str, token: &str, run: ShellRunWire) -> ShellWireMessage {
    ShellWireMessage {
        auth: token.to_owned(),
        session_id: session.to_owned(),
        run,
    }
}

fn connect_with_timeout(port: u16, timeout: Duration) -> TcpStream {
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(timeout)).unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    stream
}

fn connect(port: u16) -> TcpStream {
    connect_with_timeout(port, Duration::from_secs(3))
}

fn send_message(stream: &mut TcpStream, message: &ShellWireMessage) {
    let mut line = serde_json::to_string(message).unwrap();
    line.push('\n');
    stream.write_all(line.as_bytes()).unwrap();
}

fn read_response(stream: &mut TcpStream) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 128];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                buf.extend_from_slice(&chunk[..count]);
                if buf.contains(&b'\n') {
                    break;
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                if buf.is_empty() {
                    continue;
                }
                break;
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&buf).trim().to_owned()
}

fn request(port: u16, message: &ShellWireMessage) -> String {
    let mut stream = connect(port);
    send_message(&mut stream, message);
    read_response(&mut stream)
}

#[test]
fn valid_token_acknowledges_only_after_storing() {
    let receiver = ShellReceiver::bind().unwrap();
    let token = receiver.register_session("session-1".into());
    let run = make_run("echo hi", 1000, 1100, 0);
    assert_eq!(
        request(receiver.port(), &message("session-1", &token, run.clone())),
        r#"{"ok":true}"#
    );
    let stored = receiver
        .take_matching_run("session-1", "echo hi", 0, 1100)
        .unwrap();
    assert!(stored == run);
}

#[test]
fn bad_token_and_unknown_session_are_rejected_without_storing() {
    let receiver = ShellReceiver::bind().unwrap();
    let token = receiver.register_session("session-1".into());

    assert_eq!(
        request(
            receiver.port(),
            &message("session-1", "wrong-token", make_run("bad", 1000, 1100, 0))
        ),
        r#"{"ok":false}"#
    );
    assert!(receiver
        .take_matching_run("session-1", "bad", 0, i64::MAX)
        .is_none());

    assert_eq!(
        request(
            receiver.port(),
            &message("missing-session", &token, make_run("bad", 1000, 1100, 0))
        ),
        r#"{"ok":false}"#
    );
    assert!(receiver
        .take_matching_run("missing-session", "bad", 0, i64::MAX)
        .is_none());

    assert_eq!(
        request(
            receiver.port(),
            &message("session-1", &token, make_run("good", 1000, 1100, 0))
        ),
        r#"{"ok":true}"#
    );
    assert!(receiver
        .take_matching_run("session-1", "good", 0, 1100)
        .is_some());
}

#[test]
fn oversized_line_is_rejected_and_server_stays_healthy() {
    let receiver = ShellReceiver::bind().unwrap();
    let token = receiver.register_session("session-1".into());
    let mut stream = connect(receiver.port());
    let oversized = vec![b'a'; MAX_LINE_BYTES + 1024];
    let _ = stream.write_all(&oversized);
    let _ = stream.write_all(b"\n");
    let response = read_response(&mut stream);
    assert!(response.is_empty() || response == r#"{"ok":false}"#);

    assert_eq!(
        request(
            receiver.port(),
            &message("session-1", &token, make_run("after", 1000, 1100, 0))
        ),
        r#"{"ok":true}"#
    );
    assert!(receiver
        .take_matching_run("session-1", "after", 0, 1100)
        .is_some());
}

#[test]
fn session_queue_caps_at_64_and_clear_empties_it() {
    let receiver = ShellReceiver::bind().unwrap();
    let token = receiver.register_session("session-1".into());
    for index in 0..65 {
        let cmd = format!("cmd-{index}");
        assert_eq!(
            request(
                receiver.port(),
                &message("session-1", &token, make_run(&cmd, 1000, 1100, 0))
            ),
            r#"{"ok":true}"#
        );
    }
    assert!(receiver
        .take_matching_run("session-1", "cmd-0", 0, i64::MAX)
        .is_none());
    assert!(receiver
        .take_matching_run("session-1", "cmd-1", 0, i64::MAX)
        .is_some());
    assert!(receiver
        .take_matching_run("session-1", "cmd-64", 0, i64::MAX)
        .is_some());

    assert_eq!(
        request(
            receiver.port(),
            &message("session-1", &token, make_run("keep", 1000, 1100, 0))
        ),
        r#"{"ok":true}"#
    );
    receiver.clear_session("session-1");
    assert!(receiver
        .take_matching_run("session-1", "keep", 0, i64::MAX)
        .is_none());

    assert_eq!(
        request(
            receiver.port(),
            &message("session-1", &token, make_run("after-clear", 1000, 1100, 0))
        ),
        r#"{"ok":true}"#
    );
    assert!(receiver
        .take_matching_run("session-1", "after-clear", 0, i64::MAX)
        .is_some());
}

#[test]
fn take_matching_run_matches_command_window_and_removes() {
    let receiver = ShellReceiver::bind().unwrap();
    let token = receiver.register_session("session-1".into());
    assert_eq!(
        request(
            receiver.port(),
            &message("session-1", &token, make_run("target", 1000, 1100, 0))
        ),
        r#"{"ok":true}"#
    );

    assert!(receiver
        .take_matching_run("session-1", "other", 0, i64::MAX)
        .is_none());
    assert!(receiver
        .take_matching_run("session-1", "target", 0, 1099)
        .is_none());
    assert!(receiver
        .take_matching_run("session-1", "target", 3001, 1100)
        .is_none());

    assert!(receiver
        .take_matching_run("session-1", "target", 3000, 1100)
        .is_some());
    assert!(receiver
        .take_matching_run("session-1", "target", 0, i64::MAX)
        .is_none());

    assert_eq!(
        request(
            receiver.port(),
            &message("session-1", &token, make_run("backwards", 2000, 1000, 0))
        ),
        r#"{"ok":true}"#
    );
    assert!(receiver
        .take_matching_run("session-1", "backwards", 0, i64::MAX)
        .is_none());
}

#[test]
fn disagreeing_duplicate_runs_are_removed_and_return_none() {
    let receiver = ShellReceiver::bind().unwrap();
    let token = receiver.register_session("session-1".into());

    assert_eq!(
        request(
            receiver.port(),
            &message("session-1", &token, make_run("dup", 1000, 1100, 0))
        ),
        r#"{"ok":true}"#
    );
    assert_eq!(
        request(
            receiver.port(),
            &message("session-1", &token, make_run("dup", 1000, 1100, 1))
        ),
        r#"{"ok":true}"#
    );
    assert!(receiver
        .take_matching_run("session-1", "dup", 0, i64::MAX)
        .is_none());
    assert!(receiver
        .take_matching_run("session-1", "dup", 0, i64::MAX)
        .is_none());

    assert_eq!(
        request(
            receiver.port(),
            &message("session-1", &token, make_run("same", 1000, 1100, 0))
        ),
        r#"{"ok":true}"#
    );
    assert_eq!(
        request(
            receiver.port(),
            &message("session-1", &token, make_run("same", 1000, 1100, 0))
        ),
        r#"{"ok":true}"#
    );
    assert!(receiver
        .take_matching_run("session-1", "same", 0, i64::MAX)
        .is_some());
    assert!(receiver
        .take_matching_run("session-1", "same", 0, i64::MAX)
        .is_none());
}

#[test]
fn silent_connection_is_closed_by_the_deadline() {
    let receiver = ShellReceiver::bind().unwrap();
    let mut stream = connect_with_timeout(receiver.port(), Duration::from_secs(4));
    let started = std::time::Instant::now();
    let mut byte = [0_u8; 1];
    let count = stream.read(&mut byte).unwrap_or(0);
    let elapsed = started.elapsed();
    assert_eq!(count, 0);
    assert!(
        elapsed >= Duration::from_millis(1500) && elapsed < Duration::from_secs(3),
        "{elapsed:?}"
    );
}

#[test]
fn shutdown_returns_promptly_with_a_silent_connection_open() {
    let receiver = ShellReceiver::bind().unwrap();
    let _stream = connect_with_timeout(receiver.port(), Duration::from_secs(4));
    std::thread::sleep(Duration::from_millis(50));
    let started = std::time::Instant::now();
    receiver.shutdown();
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "{:?}",
        started.elapsed()
    );
}

fn temp_dir(name: &str) -> PathBuf {
    let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "xade-shell-crate-{}-{name}-{id}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_executable(path: &Path) {
    std::fs::write(path, b"#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        let status = std::process::Command::new("chmod")
            .arg("+x")
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success());
    }
}

fn make_shell_dir(with_zsh: bool) -> (PathBuf, PathBuf) {
    let root = temp_dir("wiring");
    let shell_dir = root.join("shell");
    std::fs::create_dir_all(&shell_dir).unwrap();
    write_executable(&shell_dir.join(if cfg!(windows) { "bash.exe" } else { "bash" }));
    if with_zsh {
        write_executable(&shell_dir.join("zsh"));
    }
    (root, shell_dir)
}

#[test]
fn resolve_shell_dir_finds_next_to_exe_and_accepts_injection() {
    let (root, shell_dir) = make_shell_dir(false);
    let exe = root.join("xade");
    std::fs::write(&exe, b"").unwrap();
    assert_eq!(resolve_shell_dir(&exe), Some(shell_dir.clone()));

    let other = root.join("injected");
    std::fs::create_dir_all(&other).unwrap();
    write_executable(&other.join(if cfg!(windows) { "bash.exe" } else { "bash" }));
    assert_eq!(
        resolve_shell_dir_with(&exe, Some(&other)),
        Some(other.clone())
    );

    let missing = root.join("missing");
    assert_eq!(resolve_shell_dir_with(&exe, Some(&missing)), None);
    let broken_exe = root.join("nested").join("xade");
    assert_eq!(resolve_shell_dir(&broken_exe), None);
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn resolve_shell_dir_follows_a_symlinked_executable() {
    let (root, shell_dir) = make_shell_dir(false);
    let real = root.join("xade");
    std::fs::write(&real, b"").unwrap();
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let link = bin.join("xade");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert_eq!(
        resolve_shell_dir(&link),
        Some(std::fs::canonicalize(&shell_dir).unwrap())
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn prepare_wiring_builds_provider_originals_and_checks_status() {
    let (root, shell_dir) = make_shell_dir(false);
    let original_path =
        std::env::join_paths([PathBuf::from("/usr/bin"), PathBuf::from("/bin")]).unwrap();
    let env = HostEnv {
        shell: Some("/bin/bash".into()),
        claude_shell: Some("/bin/claude-bash".into()),
        claude_git_bash_path: Some("C:\\Program Files\\Git\\bin\\bash.exe".into()),
        copilot_bash_path: Some("/bin/copilot-bash".into()),
        path: Some(original_path.clone()),
        extra_env: Vec::new(),
    };
    for provider in [
        ProviderId::Claude,
        ProviderId::OpenCode,
        ProviderId::Local,
        ProviderId::Antigravity,
        ProviderId::Copilot,
    ] {
        let wiring = prepare_wiring(
            provider,
            &shell_dir,
            4242,
            "token".into(),
            "session".into(),
            &env,
        )
        .unwrap();
        assert_eq!(wiring.shell_dir, shell_dir);
        assert_eq!(wiring.port, 4242);
        assert_eq!(wiring.token, "token");
        assert_eq!(wiring.session, "session");
        assert_eq!(wiring.orig_shell, env.shell);
        assert_eq!(wiring.orig_claude_shell, env.claude_shell);
        assert_eq!(wiring.orig_claude_git_bash_path, env.claude_git_bash_path);
        assert_eq!(wiring.orig_copilot_bash_path, env.copilot_bash_path);
        assert_eq!(wiring.orig_path, env.path);
        assert_eq!(wiring.platform, ShellPlatform::HOST);
        assert_eq!(
            wiring.host_shell_name,
            if cfg!(windows) { "bash.exe" } else { "bash" }
        );
        assert_eq!(wiring.wiring_status(provider), Ok(()));
    }
    for provider in [ProviderId::Codex, ProviderId::Grok] {
        assert_eq!(
            prepare_wiring(
                provider,
                &shell_dir,
                1,
                "token".into(),
                "session".into(),
                &env
            ),
            Err(ShellProxyInactiveReason::UnsupportedProvider)
        );
    }
    let no_path = HostEnv { path: None, ..env };
    assert_eq!(
        prepare_wiring(
            ProviderId::Antigravity,
            &shell_dir,
            1,
            "token".into(),
            "session".into(),
            &no_path,
        ),
        Err(ShellProxyInactiveReason::Unavailable)
    );
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn prepare_wiring_handles_zsh_per_provider() {
    let (root, shell_dir) = make_shell_dir(true);
    let zsh_env = HostEnv {
        shell: Some("/bin/zsh".into()),
        claude_shell: None,
        path: Some("/usr/bin".into()),
        ..HostEnv::default()
    };
    for provider in [
        ProviderId::Claude,
        ProviderId::OpenCode,
        ProviderId::Local,
        ProviderId::Copilot,
        ProviderId::Antigravity,
    ] {
        let wiring =
            prepare_wiring(provider, &shell_dir, 1, "t".into(), "s".into(), &zsh_env).unwrap();
        assert_eq!(wiring.host_shell_name, "bash", "{provider:?}");
    }
    for provider in [ProviderId::Codex, ProviderId::Grok] {
        assert_eq!(
            prepare_wiring(provider, &shell_dir, 1, "t".into(), "s".into(), &zsh_env),
            Err(ShellProxyInactiveReason::UnsupportedProvider),
            "{provider:?}"
        );
    }

    let plain_bash_env = HostEnv {
        shell: Some("/bin/bash".into()),
        ..HostEnv::default()
    };
    let bash = prepare_wiring(
        ProviderId::Claude,
        &shell_dir,
        1,
        "t".into(),
        "s".into(),
        &plain_bash_env,
    )
    .unwrap();
    assert_eq!(bash.host_shell_name, "bash");
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn probed_env_parses_markers_merges_path_and_preserves_existing_vars() {
    let raw = b"welcome banner\n__XADE_ENV_START__\0\
        PATH=/opt/homebrew/bin:/usr/bin\0\
        HOMEBREW_PREFIX=/opt/homebrew\0\
        EXISTING=from-zsh\0\
        PWD=/tmp\0\
        SHLVL=2\0\
        SHELL=/bin/zsh\0\
        XADE_SHELL_TOKEN=bad\0\
        __XADE_ENV_END__\0trailing";
    let parsed = wiring::parse_probed_env(raw);
    let existing = vec![
        (
            std::ffi::OsString::from("PATH"),
            std::ffi::OsString::from("/usr/bin:/custom/bin"),
        ),
        (
            std::ffi::OsString::from("EXISTING"),
            std::ffi::OsString::from("from-terminal"),
        ),
    ];
    let merged = wiring::filter_and_merge_probed_env(&parsed, &existing);
    let map: std::collections::HashMap<_, _> = merged.into_iter().collect();
    assert_eq!(
        map.get(std::ffi::OsStr::new("HOMEBREW_PREFIX")),
        Some(&std::ffi::OsString::from("/opt/homebrew"))
    );
    assert_eq!(
        map.get(std::ffi::OsStr::new("PATH")),
        Some(&std::ffi::OsString::from(
            "/opt/homebrew/bin:/usr/bin:/custom/bin"
        ))
    );
    assert!(!map.contains_key(std::ffi::OsStr::new("EXISTING")));
    assert!(!map.contains_key(std::ffi::OsStr::new("PWD")));
    assert!(!map.contains_key(std::ffi::OsStr::new("SHLVL")));
    assert!(!map.contains_key(std::ffi::OsStr::new("SHELL")));
    assert!(!map.contains_key(std::ffi::OsStr::new("XADE_SHELL_TOKEN")));
}
#[test]
fn cheap_proxy_status_covers_provider_platform_and_availability() {
    assert_eq!(
        cheap_proxy_status(ProviderId::Claude, false, true),
        ShellProxyStatus::Inactive(ShellProxyInactiveReason::Disabled)
    );
    assert_eq!(
        cheap_proxy_status(ProviderId::Codex, true, true),
        ShellProxyStatus::Inactive(ShellProxyInactiveReason::UnsupportedProvider)
    );
    assert_eq!(
        cheap_proxy_status(ProviderId::Grok, true, true),
        ShellProxyStatus::Inactive(ShellProxyInactiveReason::UnsupportedProvider)
    );
    assert_eq!(
        cheap_proxy_status(ProviderId::Claude, true, false),
        ShellProxyStatus::Inactive(ShellProxyInactiveReason::Unavailable)
    );
    assert_eq!(
        cheap_proxy_status(ProviderId::Claude, true, true),
        ShellProxyStatus::Active
    );
}
