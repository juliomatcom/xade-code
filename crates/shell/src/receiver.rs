//! Loopback TCP/NDJSON receiver for shell telemetry, with per-session registries.

use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use uuid::Uuid;
use xade_core::{ShellRunWire, ShellWireMessage, SHELL_RUN_SCHEMA_VERSION};

/// Maximum bytes accepted in one NDJSON request line.
pub const MAX_LINE_BYTES: usize = 1024 * 1024;
/// Maximum completed runs retained per session.
pub const MAX_RECORDS_PER_SESSION: usize = 64;
/// Maximum distance between a call start and a recorded run start, in milliseconds.
pub const MATCH_WINDOW_MS: i64 = 2000;
/// Total deadline for one connection: read one line, store, acknowledge, close.
const CONNECTION_DEADLINE: Duration = Duration::from_secs(2);

struct Session {
    token: String,
    generation: u64,
    records: VecDeque<ShellRunWire>,
}

#[derive(Default)]
struct State {
    sessions: Mutex<HashMap<String, Session>>,
    next_generation: AtomicU64,
}

/// Owns the loopback listener and per-session run queues.
pub struct ShellReceiver {
    port: u16,
    state: Arc<State>,
    stop: Arc<AtomicBool>,
    accept_thread: Mutex<Option<JoinHandle<()>>>,
}

impl ShellReceiver {
    /// Binds `127.0.0.1:0` and starts accepting connections.
    pub fn bind() -> std::io::Result<Self> {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
        let port = listener.local_addr()?.port();
        let state = Arc::new(State::default());
        let stop = Arc::new(AtomicBool::new(false));
        let accept_state = Arc::clone(&state);
        let accept_stop = Arc::clone(&stop);
        let accept_thread = thread::Builder::new()
            .name("xade-shell-accept".into())
            .spawn(move || {
                accept_loop_with(
                    || listener.accept().map(|(stream, _)| stream),
                    accept_state,
                    accept_stop,
                );
            })?;
        tracing::debug!(port, "xade-shell receiver listening");
        Ok(Self {
            port,
            state,
            stop,
            accept_thread: Mutex::new(Some(accept_thread)),
        })
    }

    /// Returns the bound loopback port.
    pub const fn port(&self) -> u16 {
        self.port
    }

    fn next_generation(&self) -> u64 {
        self.state.next_generation.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Registers a session, returning its random bearer token.
    pub fn register_session(&self, session_id: String) -> String {
        let token = Uuid::new_v4().to_string();
        let generation = self.next_generation();
        let mut sessions = self
            .state
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        sessions.insert(
            session_id,
            Session {
                token: token.clone(),
                generation,
                records: VecDeque::new(),
            },
        );
        token
    }

    /// Registers a new generation for a session, reusing its bearer token when one exists so a
    /// respawn keeps an older process's token valid while its old actor can no longer unregister
    /// the newer registration.
    pub fn ensure_registration(&self, session_id: String) -> (String, u64) {
        let generation = self.next_generation();
        let mut sessions = self
            .state
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(session) = sessions.get_mut(&session_id) {
            session.generation = generation;
            return (session.token.clone(), generation);
        }
        let token = Uuid::new_v4().to_string();
        sessions.insert(
            session_id,
            Session {
                token: token.clone(),
                generation,
                records: VecDeque::new(),
            },
        );
        (token, generation)
    }

    /// Returns the session's bearer token, registering the session if it is not registered yet.
    pub fn ensure_session(&self, session_id: String) -> String {
        self.ensure_registration(session_id).0
    }

    /// Removes a session and its recorded runs.
    pub fn unregister_session(&self, session_id: &str) {
        let mut sessions = self
            .state
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        sessions.remove(session_id);
    }

    /// Removes a session only when its current registration generation is still `generation`.
    pub fn unregister_registration(&self, session_id: &str, generation: u64) {
        let mut sessions = self
            .state
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if sessions
            .get(session_id)
            .is_some_and(|session| session.generation == generation)
        {
            sessions.remove(session_id);
        }
    }

    /// Clears a session's recorded runs at turn end, keeping its token registered.
    pub fn clear_session(&self, session_id: &str) {
        let mut sessions = self
            .state
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(session) = sessions.get_mut(session_id) {
            session.records.clear();
        }
    }

    /// Returns the run matching a completed command and call window, removing all matched
    /// records. Multiple matches must agree on engine, cwd, exit and stage cmd/exit.
    pub fn take_matching_run(
        &self,
        session_id: &str,
        command: &str,
        call_start_ms: i64,
        result_time_ms: i64,
    ) -> Option<ShellRunWire> {
        let mut sessions = self
            .state
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let session = sessions.get_mut(session_id)?;
        let mut matched = Vec::new();
        let mut remaining = VecDeque::with_capacity(session.records.len());
        while let Some(run) = session.records.pop_front() {
            if run_matches(&run, command, call_start_ms, result_time_ms) {
                matched.push(run);
            } else {
                remaining.push_back(run);
            }
        }
        session.records = remaining;
        let mut iter = matched.into_iter();
        let first = iter.next()?;
        if iter.any(|other| !runs_agree(&first, &other)) {
            return None;
        }
        Some(first)
    }

    /// Stops accepting connections and wakes the accept loop. Open connections are closed by
    /// their own deadline.
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        // Under fd exhaustion the wake-up connect can fail; joining then could block forever.
        if TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_err() {
            return;
        }
        if let Some(handle) = self
            .accept_thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for ShellReceiver {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn accept_loop_with<F>(mut accept: F, state: Arc<State>, stop: Arc<AtomicBool>)
where
    F: FnMut() -> std::io::Result<TcpStream>,
{
    while !stop.load(Ordering::SeqCst) {
        match accept() {
            Ok(stream) => {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let _ = stream.set_nonblocking(false);
                let state = Arc::clone(&state);
                let stop = Arc::clone(&stop);
                if thread::Builder::new()
                    .name("xade-shell-conn".into())
                    .spawn(move || handle_connection(stream, state, stop))
                    .is_err()
                {
                    tracing::debug!("shell receiver could not spawn a connection thread");
                }
            }
            Err(error) => {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                tracing::debug!(error = %error, "shell receiver accept failed");
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let len = left.len().max(right.len());
    let mut difference = left.len() ^ right.len();
    for index in 0..len {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        difference |= usize::from(a ^ b);
    }
    difference == 0
}

fn store_message(state: &State, message: ShellWireMessage) -> bool {
    let mut sessions = state
        .sessions
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let Some(session) = sessions.get_mut(&message.session_id) else {
        // Compare against a dummy token to keep unknown sessions from short-circuiting.
        let _ = constant_time_eq(message.auth.as_bytes(), b"unknown-session-token");
        return false;
    };
    if !constant_time_eq(session.token.as_bytes(), message.auth.as_bytes()) {
        return false;
    }
    if session.records.len() >= MAX_RECORDS_PER_SESSION {
        session.records.pop_front();
    }
    session.records.push_back(message.run);
    true
}

fn write_ack(stream: &mut TcpStream, accepted: bool, deadline: Instant) {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return;
    }
    let response: &[u8] = if accepted {
        b"{\"ok\":true}\n"
    } else {
        b"{\"ok\":false}\n"
    };
    if stream.set_write_timeout(Some(remaining)).is_ok() {
        let _ = stream.write_all(response);
        let _ = stream.flush();
    }
}

enum LineRead {
    Line(Vec<u8>),
    Eof,
    TooLong,
    Stopped,
    TimedOut,
    IoError,
}

fn read_line_capped(stream: &mut TcpStream, stop: &AtomicBool, deadline: Instant) -> LineRead {
    let mut pending = Vec::new();
    let mut chunk = [0_u8; 8192];
    loop {
        if let Some(position) = pending.iter().position(|&byte| byte == b'\n') {
            if position > MAX_LINE_BYTES {
                return LineRead::TooLong;
            }
            let mut line: Vec<u8> = pending.drain(..=position).collect();
            let _ = line.pop();
            return LineRead::Line(line);
        }
        if pending.len() > MAX_LINE_BYTES {
            return LineRead::TooLong;
        }
        if stop.load(Ordering::SeqCst) {
            return LineRead::Stopped;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return LineRead::TimedOut;
        }
        if stream.set_read_timeout(Some(remaining)).is_err() {
            return LineRead::IoError;
        }
        match stream.read(&mut chunk) {
            Ok(0) => {
                if pending.is_empty() {
                    return LineRead::Eof;
                }
                if pending.len() > MAX_LINE_BYTES {
                    return LineRead::TooLong;
                }
                return LineRead::Line(std::mem::take(&mut pending));
            }
            Ok(count) => pending.extend_from_slice(&chunk[..count]),
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return LineRead::TimedOut;
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(_) => return LineRead::IoError,
        }
    }
}

fn handle_connection(mut stream: TcpStream, state: Arc<State>, stop: Arc<AtomicBool>) {
    let deadline = Instant::now() + CONNECTION_DEADLINE;
    match read_line_capped(&mut stream, &stop, deadline) {
        LineRead::Line(line) => {
            let accepted = std::str::from_utf8(&line)
                .ok()
                .and_then(|text| serde_json::from_str::<ShellWireMessage>(text.trim()).ok())
                .is_some_and(|message| store_message(&state, message));
            // The record is stored before the acknowledgement is written and flushed.
            write_ack(&mut stream, accepted, deadline);
        }
        LineRead::TooLong => write_ack(&mut stream, false, deadline),
        LineRead::Eof | LineRead::Stopped | LineRead::TimedOut | LineRead::IoError => {}
    }
}

fn run_matches(run: &ShellRunWire, command: &str, call_start_ms: i64, result_time_ms: i64) -> bool {
    run.v == SHELL_RUN_SCHEMA_VERSION
        && run.cmd == command
        && run.start <= run.end
        && run.start.saturating_add(MATCH_WINDOW_MS) >= call_start_ms
        && run.end <= result_time_ms
}

fn runs_agree(left: &ShellRunWire, right: &ShellRunWire) -> bool {
    if left.engine != right.engine
        || left.cwd != right.cwd
        || left.exit != right.exit
        || left.pipes.len() != right.pipes.len()
    {
        return false;
    }
    left.pipes.iter().zip(&right.pipes).all(|(left, right)| {
        left.stages.len() == right.stages.len()
            && left
                .stages
                .iter()
                .zip(&right.stages)
                .all(|(left, right)| left.cmd == right.cmd && left.exit == right.exit)
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn unregister_registration_cannot_remove_a_newer_generation() {
        let receiver = ShellReceiver::bind().unwrap();
        let (first_token, first_generation) = receiver.ensure_registration("session-1".into());
        let (second_token, second_generation) = receiver.ensure_registration("session-1".into());
        assert_eq!(first_token, second_token);
        assert_ne!(first_generation, second_generation);
        receiver.unregister_registration("session-1", first_generation);
        assert!(receiver
            .state
            .sessions
            .lock()
            .unwrap()
            .contains_key("session-1"));
        receiver.unregister_registration("session-1", second_generation);
        assert!(!receiver
            .state
            .sessions
            .lock()
            .unwrap()
            .contains_key("session-1"));
    }

    #[test]
    fn accept_error_is_transient_and_receiver_still_answers() {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(State::default());
        let token = "token-1".to_owned();
        state.sessions.lock().unwrap().insert(
            "session-1".into(),
            Session {
                token: token.clone(),
                generation: 1,
                records: VecDeque::new(),
            },
        );
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread_state = Arc::clone(&state);
        let mut first = true;
        let handle = thread::spawn(move || {
            accept_loop_with(
                || {
                    if first {
                        first = false;
                        Err(std::io::Error::other("transient accept error"))
                    } else {
                        listener.accept().map(|(stream, _)| stream)
                    }
                },
                thread_state,
                thread_stop,
            );
        });

        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let message = ShellWireMessage {
            auth: token,
            session_id: "session-1".into(),
            run: ShellRunWire {
                v: SHELL_RUN_SCHEMA_VERSION,
                engine: xade_core::ShellEngine::Host,
                cmd: "echo ok".into(),
                cwd: "/repo".into(),
                start: 1000,
                end: 1100,
                exit: 0,
                pipes: Vec::new(),
            },
        };
        let mut line = serde_json::to_string(&message).unwrap();
        line.push('\n');
        client.write_all(line.as_bytes()).unwrap();
        let mut response = [0_u8; 32];
        let count = client.read(&mut response).unwrap();
        assert_eq!(&response[..count], b"{\"ok\":true}\n");
        assert_eq!(state.sessions.lock().unwrap()["session-1"].records.len(), 1);
        stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", port));
        let _ = handle.join();
    }
}
