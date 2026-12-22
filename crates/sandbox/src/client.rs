//! Parent-side child lifecycle and request/response watchdog.

use std::ffi::{OsStr, OsString};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

use xade_core::proc::{self, LeadGroup};

use crate::protocol::{
    self, FrameReq, FrameResponse, Hello, InitResult, InitShader, ProtocolError,
};
use crate::{SandboxError, SandboxTimeouts};

/// Default watchdog for later frame responses.
pub const FRAME_TIMEOUT: Duration = Duration::from_secs(2);
/// Default parent wait for GPU startup and shader initialization.
pub const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);

enum Expect {
    Init,
    Frame { width: u32, height: u32 },
}

enum Reply {
    Init(InitResult),
    Frame(FrameResponse),
}

pub struct SandboxClient {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    cmd_tx: Option<Sender<Expect>>,
    reply_rx: Receiver<Result<Reply, SandboxError>>,
    reader: Option<JoinHandle<()>>,
    hello: Hello,
    timeouts: SandboxTimeouts,
    initialized: bool,
    first_frame: bool,
}

impl SandboxClient {
    /// Spawns the child and negotiates the adapter handshake using default timeouts.
    ///
    /// The child tries its default adapter, then `force_fallback_adapter`. If that fails on Linux,
    /// this respawns once with `LIBGL_ALWAYS_SOFTWARE=1`.
    pub fn spawn(program: &OsStr, args: &[OsString]) -> Result<Self, SandboxError> {
        Self::spawn_with_timeouts(program, args, SandboxTimeouts::default())
    }

    /// Like [`Self::spawn`], with explicit parent and child timeout values.
    pub fn spawn_with_timeouts(
        program: &OsStr,
        args: &[OsString],
        timeouts: SandboxTimeouts,
    ) -> Result<Self, SandboxError> {
        match Self::spawn_once(program, args, false, timeouts) {
            Ok(client) => Ok(client),
            Err(first) => {
                #[cfg(target_os = "linux")]
                {
                    if !matches!(first, SandboxError::Spawn(_)) {
                        return match Self::spawn_once(program, args, true, timeouts) {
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
        Self::spawn_once(program, args, software, SandboxTimeouts::default())
    }

    /// Spawns once with explicit software mode and timeout values.
    pub fn spawn_with_software_and_timeouts(
        program: &OsStr,
        args: &[OsString],
        software: bool,
        timeouts: SandboxTimeouts,
    ) -> Result<Self, SandboxError> {
        Self::spawn_once(program, args, software, timeouts)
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

    /// Sends the validated shader once and waits for the child's `InitResult`.
    pub fn init_shader(&mut self, init: &InitShader) -> Result<(), SandboxError> {
        if self.initialized {
            return Err(SandboxError::AlreadyInitialized);
        }
        if let Err(error) = init.validate() {
            return Err(SandboxError::Protocol(error));
        }
        let result = {
            let stdin = self.stdin.as_mut().ok_or(SandboxError::Closed)?;
            let cmd_tx = self.cmd_tx.as_ref().ok_or(SandboxError::Closed)?;
            if cmd_tx.send(Expect::Init).is_err() {
                Err(SandboxError::Closed)
            } else if let Err(error) = protocol::write_init_shader(stdin, init) {
                Err(SandboxError::Protocol(error))
            } else {
                match self.reply_rx.recv_timeout(self.timeouts.parent_init) {
                    Ok(Ok(Reply::Init(InitResult::Ok))) => Ok(()),
                    Ok(Ok(Reply::Init(InitResult::Err(message)))) => {
                        Err(SandboxError::Init(message))
                    }
                    Ok(Ok(Reply::Frame(_))) => {
                        Err(SandboxError::Protocol(ProtocolError::UnexpectedMessage {
                            context: "init shader",
                        }))
                    }
                    Ok(Err(error)) => Err(error),
                    Err(RecvTimeoutError::Timeout) => {
                        Err(SandboxError::InitTimeout(self.timeouts.parent_init))
                    }
                    Err(RecvTimeoutError::Disconnected) => Err(SandboxError::ReplyClosed),
                }
            }
        };
        match result {
            Ok(()) => {
                self.initialized = true;
                Ok(())
            }
            Err(error) => {
                self.terminate();
                Err(error)
            }
        }
    }

    /// Sends one frame request and waits for its response under the configured frame timeout.
    ///
    /// The first frame uses `parent_first_frame`; later frames use `parent_frame`.
    /// Any protocol error, runtime error, EOF, or timeout kills the child and leaves the client closed.
    pub fn request_frame(&mut self, req: FrameReq) -> Result<Vec<u8>, SandboxError> {
        if !self.initialized {
            return Err(SandboxError::NotInitialized);
        }
        if let Err(error) = req.validate() {
            return Err(SandboxError::Protocol(error));
        }
        let timeout = if self.first_frame {
            self.timeouts.parent_first_frame
        } else {
            self.timeouts.parent_frame
        };
        let result = {
            let stdin = self.stdin.as_mut().ok_or(SandboxError::Closed)?;
            let cmd_tx = self.cmd_tx.as_ref().ok_or(SandboxError::Closed)?;
            if cmd_tx
                .send(Expect::Frame {
                    width: req.width,
                    height: req.height,
                })
                .is_err()
            {
                Err(SandboxError::Closed)
            } else if let Err(error) = req.write_to(stdin) {
                Err(SandboxError::Protocol(error))
            } else {
                match self.reply_rx.recv_timeout(timeout) {
                    Ok(Ok(Reply::Frame(FrameResponse::Frame(rgba)))) => Ok(rgba),
                    Ok(Ok(Reply::Frame(FrameResponse::RuntimeError(message)))) => {
                        Err(SandboxError::Runtime(message))
                    }
                    Ok(Ok(Reply::Init(_))) => {
                        Err(SandboxError::Protocol(ProtocolError::UnexpectedMessage {
                            context: "frame request",
                        }))
                    }
                    Ok(Err(error)) => Err(error),
                    Err(RecvTimeoutError::Timeout) => Err(SandboxError::FrameTimeout(timeout)),
                    Err(RecvTimeoutError::Disconnected) => Err(SandboxError::ReplyClosed),
                }
            }
        };
        if result.is_ok() {
            self.first_frame = false;
        } else {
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
        self.initialized = false;
    }

    fn spawn_once(
        program: &OsStr,
        args: &[OsString],
        software: bool,
        timeouts: SandboxTimeouts,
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
        let (cmd_tx, cmd_rx) = mpsc::channel::<Expect>();
        let (reply_tx, reply_rx) = mpsc::channel::<Result<Reply, SandboxError>>();
        let reader = std::thread::Builder::new()
            .name("xade-sandbox-reader".into())
            .spawn(move || {
                let mut stdout = stdout;
                let hello = match Hello::read_from(&mut stdout) {
                    Ok(hello) => hello,
                    Err(error) => {
                        let _ = hello_tx.send(Err(SandboxError::Protocol(error)));
                        return;
                    }
                };
                if hello_tx.send(Ok(hello)).is_err() {
                    return;
                }
                while let Ok(expect) = cmd_rx.recv() {
                    let result = match expect {
                        Expect::Init => protocol::read_init_result(&mut stdout).map(Reply::Init),
                        Expect::Frame { width, height } => {
                            protocol::read_frame_response(&mut stdout, width, height)
                                .map(Reply::Frame)
                        }
                    }
                    .map_err(SandboxError::from);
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
            Err(error) => {
                drop(cmd_tx);
                drop(stdin);
                kill_child(&mut child);
                return Err(SandboxError::Io(error));
            }
        };

        let hello = match hello_rx.recv_timeout(timeouts.parent_init) {
            Ok(Ok(hello)) => hello,
            Ok(Err(error)) => {
                fail_startup(cmd_tx, stdin, &mut child, reader);
                // The child finds its GPU before Hello, so exiting first means it found none.
                return Err(match error {
                    SandboxError::Protocol(ProtocolError::UnexpectedEof) => {
                        SandboxError::StartupExited
                    }
                    error => error,
                });
            }
            Err(RecvTimeoutError::Timeout) => {
                fail_startup(cmd_tx, stdin, &mut child, reader);
                return Err(SandboxError::StartupTimeout(timeouts.parent_init));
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
            timeouts,
            initialized: false,
            first_frame: true,
        })
    }
}

impl Drop for SandboxClient {
    fn drop(&mut self) {
        self.terminate();
    }
}

fn fail_startup(
    cmd_tx: Sender<Expect>,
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
