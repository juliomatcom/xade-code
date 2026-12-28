//! NUL-delimited JSON-RPC over Chromium's `--remote-debugging-pipe` (fds 3/4).

use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::chromium::{self, Profile};

/// Largest single CDP message accepted from Chromium.
pub(crate) const MAX_MESSAGE: usize = 32 * 1024 * 1024;
const READ_CHUNK: usize = 64 * 1024;

pub(crate) enum Incoming {
    Message(Value),
    Closed(String),
}

/// One Chromium process connected through its remote debugging pipe.
pub(crate) struct Cdp {
    child: Child,
    pid: u32,
    profile: Option<Profile>,
    writer: Arc<Mutex<File>>,
    incoming: Option<Receiver<Incoming>>,
    reader: Option<JoinHandle<()>>,
    next_id: u64,
    closed: bool,
}

impl Cdp {
    pub(crate) fn launch(binary: &Path, profile: Profile) -> Result<Self, String> {
        let (tx, rx) = mpsc::channel();
        let mut cdp = Self::launch_with_sink(binary, profile, move |incoming| {
            let _ = tx.send(incoming);
        })?;
        cdp.incoming = Some(rx);
        Ok(cdp)
    }

    /// Launches Chromium and sends its pipe messages to `sink` instead of an internal channel.
    pub(crate) fn launch_with_sink<S>(
        binary: &Path,
        profile: Profile,
        sink: S,
    ) -> Result<Self, String>
    where
        S: Fn(Incoming) + Send + 'static,
    {
        let mut cmd = Command::new(binary);
        cmd.args(chromium::args(profile.dir()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        xade_core::proc::LeadGroup::lead_group(&mut cmd);
        xade_core::proc::LeadGroup::die_with_parent(&mut cmd);
        let (mut child, parent_write, parent_read) =
            match xade_core::proc::spawn_with_debug_pipe(cmd) {
                Ok(parts) => parts,
                Err(e) => {
                    profile.remove();
                    return Err(format!("spawn chromium: {e}"));
                }
            };
        let pid = child.id();
        let writer = Arc::new(Mutex::new(parent_write));
        let reader = match std::thread::Builder::new()
            .name("canvas-cdp-reader".into())
            .spawn(move || reader_loop(parent_read, sink))
        {
            Ok(reader) => reader,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                profile.remove();
                return Err(format!("spawn cdp reader: {e}"));
            }
        };
        Ok(Self {
            child,
            pid,
            profile: Some(profile),
            writer,
            incoming: None,
            reader: Some(reader),
            next_id: 1,
            closed: false,
        })
    }

    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    /// Whether the pipe is open and the Chromium child has not exited.
    pub(crate) fn alive(&mut self) -> bool {
        !self.closed && matches!(self.child.try_wait(), Ok(None))
    }

    /// Sends one command and returns its id.
    pub(crate) fn send(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<u64, String> {
        if self.closed {
            return Err("CDP closed".into());
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            msg["sessionId"] = Value::from(session);
        }
        let mut bytes = serde_json::to_vec(&msg).map_err(|e| e.to_string())?;
        bytes.push(0);
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| "CDP writer poisoned".to_string())?;
        writer
            .write_all(&bytes)
            .map_err(|e| format!("CDP write {method}: {e}"))?;
        Ok(id)
    }

    /// Waits up to `timeout` for the next message. `Ok(None)` is a timeout; `Err` is a
    /// closed/corrupt pipe.
    pub(crate) fn poll(&mut self, timeout: Duration) -> Result<Option<Value>, String> {
        if self.closed {
            return Err("CDP closed".into());
        }
        let Some(incoming) = &self.incoming else {
            return Err("CDP has an external event sink".into());
        };
        match incoming.recv_timeout(timeout) {
            Ok(Incoming::Message(msg)) => Ok(Some(msg)),
            Ok(Incoming::Closed(reason)) => {
                self.closed = true;
                Err(reason)
            }
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                self.closed = true;
                Err("CDP reader stopped".into())
            }
        }
    }

    /// A blocking command/response exchange that ignores events; for startup and health
    /// checks outside a snapshot's event loop.
    pub(crate) fn call(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
        timeout: Duration,
    ) -> Result<Value, String> {
        let id = self.send(method, params, session)?;
        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(format!("CDP timeout {method}"));
            }
            let Some(msg) = self.poll(deadline.saturating_duration_since(now))? else {
                continue;
            };
            if msg.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(err) = msg.get("error") {
                return Err(format!("CDP {method}: {err}"));
            }
            return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    /// Tries to close the browser gracefully, then kills its group and reaps it.
    pub(crate) fn shutdown(&mut self) {
        if !self.closed {
            if self.incoming.is_some() {
                let _ = self.call("Browser.close", json!({}), None, Duration::from_millis(500));
            } else {
                let _ = self.send("Browser.close", json!({}), None);
            }
        }
        if !wait_child(&mut self.child, Duration::from_millis(1000)) {
            xade_core::proc::kill_group(self.pid, false);
            if !wait_child(&mut self.child, Duration::from_millis(500)) {
                self.kill_now();
                return;
            }
        }
        self.finish();
    }

    /// Kills the browser process group immediately and reaps it.
    pub(crate) fn kill(&mut self) {
        self.kill_now();
    }

    fn kill_now(&mut self) {
        if self.profile.is_some() || self.reader.is_some() {
            xade_core::proc::kill_group(self.pid, true);
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.finish();
        }
    }

    fn finish(&mut self) {
        self.closed = true;
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        if let Some(profile) = self.profile.take() {
            profile.remove();
        }
    }
}

impl Drop for Cdp {
    fn drop(&mut self) {
        if self.profile.is_some() || self.reader.is_some() {
            // If the child already exited normally, do not signal a possibly reused pid group.
            if self.child.try_wait().ok().flatten().is_none() {
                xade_core::proc::kill_group(self.pid, true);
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
            self.finish();
        }
    }
}

fn wait_child(child: &mut Child, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => return false,
        }
    }
}

fn reader_loop<S>(mut read_end: File, sink: S)
where
    S: Fn(Incoming),
{
    let mut buf = Vec::new();
    let mut chunk = [0u8; READ_CHUNK];
    loop {
        match read_end.read(&mut chunk) {
            Ok(0) => {
                sink(Incoming::Closed("CDP pipe closed".into()));
                return;
            }
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                loop {
                    let Some(pos) = buf.iter().position(|b| *b == 0) else {
                        if buf.len() > MAX_MESSAGE {
                            sink(Incoming::Closed("CDP message too large".into()));
                            return;
                        }
                        break;
                    };
                    if pos > MAX_MESSAGE {
                        sink(Incoming::Closed("CDP message too large".into()));
                        return;
                    }
                    let raw: Vec<u8> = buf.drain(..=pos).collect();
                    let msg: Value = match serde_json::from_slice(&raw[..raw.len() - 1]) {
                        Ok(msg) => msg,
                        Err(e) => {
                            sink(Incoming::Closed(format!("invalid CDP JSON: {e}")));
                            return;
                        }
                    };
                    sink(Incoming::Message(msg));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                sink(Incoming::Closed(format!("CDP read: {e}")));
                return;
            }
        }
    }
}
