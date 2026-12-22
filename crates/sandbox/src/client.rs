//! Parent-side child lifecycle and request/response watchdog.

use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

use xade_core::proc::{self, LeadGroup};

use crate::protocol::{self, FrameReq, Hello};
use crate::SandboxError;

/// Watchdog for one frame response.
pub const FRAME_TIMEOUT: Duration = Duration::from_secs(2);
/// Startup allowance for GPU initialization and shader compilation.
pub const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);

pub struct SandboxClient {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    cmd_tx: Option<Sender<FrameReq>>,
    reply_rx: Receiver<Result<Vec<u8>, SandboxError>>,
    reader: Option<JoinHandle<()>>,
    hello: Hello,
    frame_timeout: Duration,
}

impl SandboxClient {
    /// Spawns the child and negotiates the adapter handshake.
    ///
    /// The child tries its default adapter, then `force_fallback_adapter`. If that fails on Linux,
    /// this respawns once with `LIBGL_ALWAYS_SOFTWARE=1`.
    pub fn spawn(program: &OsStr, args: &[OsString]) -> Result<Self, SandboxError> {
        match Self::spawn_once(program, args, false) {
            Ok(client) => Ok(client),
            Err(first) => {
                #[cfg(target_os = "linux")]
                {
                    if !matches!(first, SandboxError::Spawn(_)) {
                        return match Self::spawn_once(program, args, true) {
                            Ok(client) => Ok(client),
                            Err(second) => Err(SandboxError::StartupFallbackFailed {
                                first: first.to_string(),
                                second: second.to_string(),
                            }),
                        };
                    }
                }
                Err(first)
            }
        }
    }

    /// Spawns once with or without a forced `LIBGL_ALWAYS_SOFTWARE=1` environment.
    pub fn spawn_with_software(
        program: &OsStr,
        args: &[OsString],
        software: bool,
    ) -> Result<Self, SandboxError> {
        Self::spawn_once(program, args, software)
    }

    pub fn hello(&self) -> &Hello {
        &self.hello
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    pub fn is_alive(&mut self) -> bool {
        match self.child.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        }
    }

    /// Sends one frame request and waits at most [`FRAME_TIMEOUT`] for its RGBA reply.
    ///
    /// Any protocol error, EOF or timeout kills the child and leaves the client closed.
    pub fn request_frame(&mut self, req: FrameReq) -> Result<Vec<u8>, SandboxError> {
        req.expected_len()?;
        let result = {
            let stdin = self.stdin.as_mut().ok_or(SandboxError::Closed)?;
            let cmd_tx = self.cmd_tx.as_ref().ok_or(SandboxError::Closed)?;
            if cmd_tx.send(req).is_err() {
                Err(SandboxError::Closed)
            } else if let Err(e) = stdin
                .write_all(&req.to_bytes())
                .and_then(|()| stdin.flush())
            {
                Err(SandboxError::Io(e))
            } else {
                match self.reply_rx.recv_timeout(self.frame_timeout) {
                    Ok(Ok(rgba)) => Ok(rgba),
                    Ok(Err(e)) => Err(e),
                    Err(RecvTimeoutError::Timeout) => {
                        Err(SandboxError::FrameTimeout(self.frame_timeout))
                    }
                    Err(RecvTimeoutError::Disconnected) => Err(SandboxError::ReplyClosed),
                }
            }
        };
        if result.is_err() {
            self.terminate();
        }
        result
    }

    /// Kills the child and its process group, then reaps it and joins the reader thread.
    pub fn terminate(&mut self) {
        drop(self.cmd_tx.take());
        drop(self.stdin.take());
        if let Some(mut child) = self.child.take() {
            kill_child(&mut child);
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }

    fn spawn_once(
        program: &OsStr,
        args: &[OsString],
        software: bool,
    ) -> Result<Self, SandboxError> {
        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .lead_group()
            .die_with_parent();
        if software {
            command.env("LIBGL_ALWAYS_SOFTWARE", "1");
        }
        let mut child = {
            let _guard = proc::spawn_guard();
            command.spawn().map_err(SandboxError::Spawn)?
        };
        proc::kill_on_exit(&child);
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            kill_child(&mut child);
            return Err(SandboxError::Io(std::io::Error::other(
                "sandbox child stdio unavailable",
            )));
        };

        let (hello_tx, hello_rx) = mpsc::sync_channel(1);
        let (cmd_tx, cmd_rx) = mpsc::channel::<FrameReq>();
        let (reply_tx, reply_rx) = mpsc::channel::<Result<Vec<u8>, SandboxError>>();
        let reader = std::thread::Builder::new()
            .name("xade-sandbox-reader".into())
            .spawn(move || {
                let mut stdout = stdout;
                let hello = match Hello::read_from(&mut stdout) {
                    Ok(hello) => hello,
                    Err(e) => {
                        let _ = hello_tx.send(Err(SandboxError::Protocol(e)));
                        return;
                    }
                };
                if hello_tx.send(Ok(hello)).is_err() {
                    return;
                }
                while let Ok(req) = cmd_rx.recv() {
                    let result = protocol::read_frame(&mut stdout, req).map_err(SandboxError::from);
                    let failed = result.is_err();
                    if reply_tx.send(result).is_err() {
                        break;
                    }
                    if failed {
                        break;
                    }
                }
            });
        let reader = match reader {
            Ok(reader) => reader,
            Err(e) => {
                // Drop the command sender and pipes, then kill the child before returning.
                drop(cmd_tx);
                drop(stdin);
                kill_child(&mut child);
                return Err(SandboxError::Io(e));
            }
        };

        let hello = match hello_rx.recv_timeout(STARTUP_TIMEOUT) {
            Ok(Ok(hello)) => hello,
            Ok(Err(e)) => {
                fail_startup(cmd_tx, stdin, &mut child, reader);
                return Err(e);
            }
            Err(RecvTimeoutError::Timeout) => {
                fail_startup(cmd_tx, stdin, &mut child, reader);
                return Err(SandboxError::StartupTimeout(STARTUP_TIMEOUT));
            }
            Err(RecvTimeoutError::Disconnected) => {
                fail_startup(cmd_tx, stdin, &mut child, reader);
                return Err(SandboxError::ReplyClosed);
            }
        };

        Ok(Self {
            child: Some(child),
            stdin: Some(stdin),
            cmd_tx: Some(cmd_tx),
            reply_rx,
            reader: Some(reader),
            hello,
            frame_timeout: FRAME_TIMEOUT,
        })
    }
}

impl Drop for SandboxClient {
    fn drop(&mut self) {
        self.terminate();
    }
}

fn fail_startup(
    cmd_tx: Sender<FrameReq>,
    stdin: ChildStdin,
    child: &mut Child,
    reader: JoinHandle<()>,
) {
    drop(cmd_tx);
    drop(stdin);
    kill_child(child);
    let _ = reader.join();
}

fn kill_child(child: &mut Child) {
    let pid = child.id();
    proc::kill_group(pid, true);
    let _ = child.kill();
    let _ = child.wait();
}
