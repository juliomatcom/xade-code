//! The `llama-server` pool. One model runs at a time; sessions on it share one server through a
//! refcounted [`ServerLease`], and the server idles for a grace period after the last lease so a
//! respawn (Auto toggle, Stop, model change back) does not reload gigabytes of weights.
//!
//! Every server leads its own process group and is reaped when it is stopped, and `run/<pid>.pid`
//! records it so a crash of Xade Code does not leave one holding the memory.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};
use xade_acp::io::{lock, read_stderr, StderrTail};
use xade_core::proc::{kill_group, pid_alive, LeadGroup};
use xade_core::{unexpected_exit_message, ProviderError};

use crate::store::{InstalledModel, LocalModelStore};

/// How long `/health` may take to answer once.
const HEALTH_TIMEOUT: Duration = Duration::from_secs(2);
/// How long to wait for a killed server to be reaped.
const REAP_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct PoolOptions {
    /// How long a server with no lease stays up.
    pub idle_grace: Duration,
    /// How long loading a model may take before it is given up.
    pub startup_timeout: Duration,
    pub health_poll: Duration,
    /// Runs this instead of the installed `llama-server` (tests).
    pub binary: Option<PathBuf>,
}

impl Default for PoolOptions {
    fn default() -> Self {
        Self {
            idle_grace: Duration::from_secs(60),
            startup_timeout: Duration::from_secs(300),
            health_poll: Duration::from_millis(250),
            binary: None,
        }
    }
}

struct Running {
    instance: u64,
    model_id: String,
    name: String,
    port: u16,
    pid: u32,
    child: Child,
    stderr: JoinHandle<()>,
    pid_file: PathBuf,
    leases: usize,
    /// Bumped whenever the idle timer should be forgotten: a lease taken or a new timer set.
    idle_gen: u64,
    handle: Handle,
}

#[derive(Default)]
struct State {
    running: Option<Running>,
    /// The model being loaded right now.
    starting: Option<String>,
    next_instance: u64,
}

struct Inner {
    store: Arc<LocalModelStore>,
    options: PoolOptions,
    state: Mutex<State>,
    /// One start at a time.
    start_lock: tokio::sync::Mutex<()>,
}

#[derive(Clone)]
pub struct ServerPool {
    inner: Arc<Inner>,
}

/// A hold on a running server. Dropping the last one starts the idle grace.
pub struct ServerLease {
    inner: Arc<Inner>,
    instance: u64,
    port: u16,
    model_id: String,
}

impl ServerLease {
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The OpenAI-compatible base URL, what OpenCode's `baseURL` takes.
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }

    pub fn model_id(&self) -> &str {
        &self.model_id
    }
}

impl Drop for ServerLease {
    fn drop(&mut self) {
        self.inner.release(self.instance);
    }
}

impl std::fmt::Debug for ServerLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerLease")
            .field("model_id", &self.model_id)
            .field("port", &self.port)
            .finish()
    }
}

impl ServerPool {
    pub fn new(store: Arc<LocalModelStore>) -> Self {
        Self::with_options(store, PoolOptions::default())
    }

    pub fn with_options(store: Arc<LocalModelStore>, options: PoolOptions) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                options,
                state: Mutex::new(State::default()),
                start_lock: tokio::sync::Mutex::new(()),
            }),
        }
    }

    /// A lease on a server for `model`, starting one if none is up. Waits while the model loads
    /// (tens of seconds for a large one), so never call it from the UI thread. A different model
    /// than the one running is refused while that one has a session, and replaces it when idle.
    pub async fn acquire(&self, model: &InstalledModel) -> Result<ServerLease, ProviderError> {
        let inner = &self.inner;
        let _one_start_at_a_time = inner.start_lock.lock().await;

        let stale = {
            let mut st = lock(&inner.state);
            let alive = st
                .running
                .as_mut()
                .is_some_and(|r| matches!(r.child.try_wait(), Ok(None)));
            match st.running.as_mut() {
                Some(r) if alive && r.model_id == model.id => {
                    r.leases += 1;
                    r.idle_gen += 1;
                    return Ok(inner.lease(r));
                }
                Some(r) if alive && r.leases > 0 => {
                    return Err(ProviderError::Protocol(format!(
                        "Local model {} is in use by another session; close it to use {}",
                        r.name, model.name
                    )));
                }
                _ => st.running.take(),
            }
        };
        if let Some(old) = stale {
            // Idle or dead: free its memory before loading the next one.
            let _ = tokio::task::spawn_blocking(move || terminate(old)).await;
        }

        let binary = match &inner.options.binary {
            Some(b) => b.clone(),
            None => inner
                .store
                .installed_runtime()
                .ok_or_else(|| ProviderError::Spawn("llama-server is not installed".into()))?,
        };
        lock(&inner.state).starting = Some(model.id.clone());
        let mut starting = Starting {
            inner: inner.clone(),
            kill: None,
            pid_file: None,
        };
        // The port is picked by binding and releasing it, so another process can take it before
        // the server binds; one retry with a new port covers that.
        let mut spawned = self.start(&binary, model, &mut starting).await;
        if matches!(&spawned, Err(f) if f.port_taken) {
            tracing::debug!("llama-server port was taken; retrying with another");
            spawned = self.start(&binary, model, &mut starting).await;
        }
        let spawned = spawned.map_err(|f| ProviderError::Spawn(f.message))?;
        let mut st = lock(&inner.state);
        st.next_instance += 1;
        let mut running = Running {
            instance: st.next_instance,
            leases: 1,
            idle_gen: 0,
            ..spawned
        };
        let lease = inner.lease(&mut running);
        st.running = Some(running);
        st.starting = None;
        starting.disarm();
        Ok(lease)
    }

    /// Spawns `llama-server` and waits until `/health` answers `200`.
    async fn start(
        &self,
        binary: &Path,
        model: &InstalledModel,
        starting: &mut Starting,
    ) -> Result<Running, StartFailure> {
        let opts = &self.inner.options;
        let port = free_port()?;
        let mut command = Command::new(binary);
        command
            .args(["--host", "127.0.0.1", "--port", &port.to_string(), "-m"])
            .arg(model.first_file())
            .args(["-c", &model.context_length.to_string()])
            // Two slots: OpenCode sends a title request beside the chat, and with one slot it would
            // evict the chat's cached prompt (about 10k tokens, a minute and more to read again).
            // The KV cache is one shared buffer, so this costs no extra memory.
            .args(["--parallel", "2", "--kv-unified", "--jinja", "-fa", "on"])
            .args(["-ctk", "q8_0", "-ctv", "q8_0", "-ngl", "999"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .lead_group();
        if let Some(dir) = binary.parent() {
            command.current_dir(dir);
            #[cfg(target_os = "linux")]
            {
                // The release's shared libraries sit next to the binary.
                let mut paths = vec![dir.to_path_buf()];
                paths.extend(std::env::split_paths(
                    &std::env::var_os("LD_LIBRARY_PATH").unwrap_or_default(),
                ));
                if let Ok(joined) = std::env::join_paths(paths) {
                    command.env("LD_LIBRARY_PATH", joined);
                }
            }
        }
        let mut child = command
            .spawn()
            .map_err(|e| StartFailure::new(format!("llama-server: {e}")))?;
        let pid = child
            .id()
            .ok_or_else(|| StartFailure::new("llama-server exited at once".into()))?;
        starting.kill = Some(pid);
        let tail: StderrTail = Arc::default();
        let stderr = match child.stderr.take() {
            Some(pipe) => tokio::spawn(read_stderr(pipe, tail.clone(), "llama-server")),
            None => tokio::spawn(async {}),
        };

        let run_dir = self.inner.store.run_dir();
        let pid_file = run_dir.join(format!("{pid}.pid"));
        let marker = tokio::task::spawn_blocking(move || start_marker(pid))
            .await
            .unwrap_or_default()
            .unwrap_or_default();
        let content = format!("{}\n{marker}\n", std::process::id());
        if let Err(e) =
            std::fs::create_dir_all(&run_dir).and_then(|()| std::fs::write(&pid_file, content))
        {
            tracing::warn!(error = %e, "could not record the llama-server pid");
        } else {
            starting.pid_file = Some(pid_file.clone());
        }

        let deadline = Instant::now() + opts.startup_timeout;
        let mut port_taken = false;
        let failure = loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    // Let the reader see the last lines before they are quoted.
                    let _ = timeout(Duration::from_millis(500), &mut { stderr }).await;
                    let lines: Vec<String> = lock(&tail).iter().cloned().collect();
                    let text = lines.join("\n").to_ascii_lowercase();
                    port_taken =
                        text.contains("address already in use") || text.contains("couldn't bind");
                    break unexpected_exit_message("llama-server", Some(status), &lines);
                }
                Ok(None) => {}
                Err(e) => break format!("llama-server: {e}"),
            }
            if health(port).await == Some(200) {
                return Ok(Running {
                    instance: 0,
                    model_id: model.id.clone(),
                    name: model.name.clone(),
                    port,
                    pid,
                    child,
                    stderr,
                    pid_file,
                    leases: 0,
                    idle_gen: 0,
                    handle: Handle::current(),
                });
            }
            if Instant::now() >= deadline {
                break format!(
                    "llama-server did not load {} within {} s",
                    model.name,
                    opts.startup_timeout.as_secs()
                );
            }
            sleep(opts.health_poll).await;
        };
        // Nothing of this attempt is left for the guard to clean up twice.
        let _ = std::fs::remove_file(starting.pid_file.take().unwrap_or_default());
        starting.kill = None;
        Err(StartFailure {
            message: failure,
            port_taken,
        })
    }

    /// Whether a session holds, or is waiting on, a server for this model.
    pub fn has_active_lease(&self, model_id: &str) -> bool {
        let st = lock(&self.inner.state);
        st.starting.as_deref() == Some(model_id)
            || st
                .running
                .as_ref()
                .is_some_and(|r| r.model_id == model_id && r.leases > 0)
    }

    /// Stops the server for `model_id` now if no session holds it; `true` if one was stopped.
    pub fn reap_if_idle(&self, model_id: &str) -> bool {
        let idle = {
            let mut st = lock(&self.inner.state);
            match st.running.as_ref() {
                Some(r) if r.model_id == model_id && r.leases == 0 => st.running.take(),
                _ => None,
            }
        };
        let stopped = idle.is_some();
        if let Some(r) = idle {
            terminate(r);
        }
        stopped
    }

    /// Stops every server now, grace or not. For app exit; needs no runtime.
    pub fn shutdown_all(&self) {
        let running = lock(&self.inner.state).running.take();
        if let Some(r) = running {
            terminate(r);
        }
    }
}

impl Inner {
    fn lease(self: &Arc<Self>, r: &mut Running) -> ServerLease {
        ServerLease {
            inner: self.clone(),
            instance: r.instance,
            port: r.port,
            model_id: r.model_id.clone(),
        }
    }

    /// A lease went away: with the last one, start the idle timer.
    fn release(self: &Arc<Self>, instance: u64) {
        let (generation, handle) = {
            let mut st = lock(&self.state);
            let Some(r) = st.running.as_mut().filter(|r| r.instance == instance) else {
                return;
            };
            r.leases = r.leases.saturating_sub(1);
            if r.leases > 0 {
                return;
            }
            r.idle_gen += 1;
            (r.idle_gen, r.handle.clone())
        };
        let inner = self.clone();
        let grace = self.options.idle_grace;
        handle.spawn(async move {
            sleep(grace).await;
            inner.expire(instance, generation).await;
        });
    }

    /// The idle timer fired: stop the server unless it was taken again since.
    async fn expire(&self, instance: u64, generation: u64) {
        let idle = {
            let mut st = lock(&self.state);
            match st.running.as_ref() {
                Some(r) if r.instance == instance && r.idle_gen == generation && r.leases == 0 => {
                    st.running.take()
                }
                _ => None,
            }
        };
        if let Some(r) = idle {
            let _ = tokio::task::spawn_blocking(move || terminate(r)).await;
        }
    }
}

/// Cleans up after a start that fails or is dropped half way (a closed session): the process
/// and its pid file go, and the pool stops claiming the model.
struct Starting {
    inner: Arc<Inner>,
    kill: Option<u32>,
    pid_file: Option<PathBuf>,
}

impl Starting {
    fn disarm(&mut self) {
        self.kill = None;
        self.pid_file = None;
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        if let Some(pid) = self.kill {
            kill_group(pid, true);
        }
        if let Some(file) = &self.pid_file {
            let _ = std::fs::remove_file(file);
        }
        lock(&self.inner.state).starting = None;
    }
}

/// Kills the server's whole process group, reaps it and removes its pid file. Blocks for the
/// few milliseconds a killed process takes to go; from async code, run it with `spawn_blocking`.
fn terminate(mut r: Running) {
    kill_group(r.pid, true);
    let _ = r.child.start_kill();
    r.stderr.abort();
    let deadline = Instant::now() + REAP_WAIT;
    while matches!(r.child.try_wait(), Ok(None)) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = std::fs::remove_file(&r.pid_file);
}

/// Why one start attempt failed.
struct StartFailure {
    message: String,
    /// The server exited because its port was taken.
    port_taken: bool,
}

impl StartFailure {
    fn new(message: String) -> Self {
        Self {
            message,
            port_taken: false,
        }
    }
}

fn free_port() -> Result<u16, StartFailure> {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .map_err(|e| StartFailure::new(format!("no free port: {e}")))
}

/// The status `GET /health` answers (`503` while the model loads), or `None` if nothing answers.
async fn health(port: u16) -> Option<u16> {
    let ask = async {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        stream
            .write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .await
            .ok()?;
        let mut head = Vec::new();
        let mut buf = [0u8; 64];
        while head.len() < 12 {
            let n = stream.read(&mut buf).await.ok()?;
            if n == 0 {
                break;
            }
            head.extend_from_slice(&buf[..n]);
        }
        parse_status(&head)
    };
    timeout(HEALTH_TIMEOUT, ask).await.ok().flatten()
}

/// `HTTP/1.1 200 OK` as `200`.
fn parse_status(head: &[u8]) -> Option<u16> {
    let line = std::str::from_utf8(head.get(..12)?).ok()?;
    line.strip_prefix("HTTP/1.")?.get(2..5)?.parse().ok()
}

/// What identifies a process across pid reuse: its start time as `ps` prints it (Unix).
fn start_marker(pid: u32) -> Option<String> {
    if !cfg!(unix) {
        return None;
    }
    let out = std::process::Command::new("ps")
        .args(["-o", "lstart=", "-p", &pid.to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let text = text.trim();
    (out.status.success() && !text.is_empty()).then(|| text.to_string())
}

/// Stops the `llama-server` a crashed Xade Code left behind and clears the pid files, at startup. A
/// process is killed only when its owner Xade Code is gone and it still has the start time recorded
/// (a recycled pid is someone else's). Returns how many servers it stopped.
pub fn cleanup_stale_pids(store: &LocalModelStore) -> usize {
    let Ok(entries) = std::fs::read_dir(store.run_dir()) else {
        return 0;
    };
    let mut stopped = 0;
    for path in entries.filter_map(Result::ok).map(|e| e.path()) {
        let Some(pid) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".pid"))
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let content = std::fs::read_to_string(&path).unwrap_or_default();
        let mut lines = content.lines();
        let owner: Option<u32> = lines.next().and_then(|l| l.trim().parse().ok());
        let marker = lines.next().unwrap_or("").trim();
        // Another running Xade Code owns this one.
        if owner.is_some_and(|o| o != std::process::id() && pid_alive(o)) {
            continue;
        }
        if pid_alive(pid) && !marker.is_empty() && start_marker(pid).as_deref() == Some(marker) {
            kill_group(pid, true);
            stopped += 1;
        }
        let _ = std::fs::remove_file(&path);
    }
    stopped
}

#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::testing::{crashing_binary, fake_binary, flaky_binary, seed};

    struct Rig {
        _tmp: tempfile::TempDir,
        store: Arc<LocalModelStore>,
        binary: PathBuf,
    }

    fn rig(load_ms: u64) -> Rig {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(LocalModelStore::new(tmp.path().join("local")));
        let binary = fake_binary(tmp.path(), "llama-server", load_ms);
        Rig {
            _tmp: tmp,
            store,
            binary,
        }
    }

    fn pool(rig: &Rig, grace_ms: u64) -> ServerPool {
        ServerPool::with_options(
            rig.store.clone(),
            PoolOptions {
                idle_grace: Duration::from_millis(grace_ms),
                startup_timeout: Duration::from_secs(20),
                health_poll: Duration::from_millis(20),
                binary: Some(rig.binary.clone()),
            },
        )
    }

    /// The pids recorded in `run/`.
    fn pids(store: &LocalModelStore) -> Vec<u32> {
        let mut pids: Vec<u32> = std::fs::read_dir(store.run_dir())
            .map(|d| {
                d.filter_map(Result::ok)
                    .filter_map(|e| e.file_name().to_str()?.strip_suffix(".pid")?.parse().ok())
                    .collect()
            })
            .unwrap_or_default();
        pids.sort_unstable();
        pids
    }

    async fn dead(pid: u32) -> bool {
        for _ in 0..300 {
            if !pid_alive(pid) {
                return true;
            }
            sleep(Duration::from_millis(10)).await;
        }
        false
    }

    async fn pid_file_gone(store: &LocalModelStore) -> bool {
        for _ in 0..300 {
            if pids(store).is_empty() {
                return true;
            }
            sleep(Duration::from_millis(10)).await;
        }
        false
    }

    async fn serving(port: u16) -> bool {
        health(port).await == Some(200)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_model_starts_lazily_and_is_reached_over_localhost() {
        let rig = rig(0);
        let pool = pool(&rig, 60_000);
        let m = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
        assert!(
            pids(&rig.store).is_empty(),
            "nothing runs before the first acquire"
        );
        let lease = pool.acquire(&m).await.unwrap();
        assert!(serving(lease.port()).await);
        assert_eq!(
            lease.base_url(),
            format!("http://127.0.0.1:{}/v1", lease.port())
        );
        assert_eq!(lease.model_id(), m.id);
        assert!(pool.has_active_lease(&m.id));
        let pid = pids(&rig.store);
        assert_eq!(pid.len(), 1);
        assert!(pid_alive(pid[0]));
        let recorded =
            std::fs::read_to_string(rig.store.run_dir().join(format!("{}.pid", pid[0]))).unwrap();
        assert!(recorded.starts_with(&std::process::id().to_string()));
        pool.shutdown_all();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn leases_share_one_server_and_the_last_drop_ends_it_after_the_grace() {
        let rig = rig(0);
        let pool = pool(&rig, 150);
        let m = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
        let a = pool.acquire(&m).await.unwrap();
        let b = pool.acquire(&m).await.unwrap();
        assert_eq!(a.port(), b.port(), "one server");
        let pid = pids(&rig.store)[0];
        drop(a);
        sleep(Duration::from_millis(400)).await;
        assert!(
            pid_alive(pid) && serving(b.port()).await,
            "still held by the other lease"
        );
        drop(b);
        assert!(!pool.has_active_lease(&m.id));
        // Idle, but within the grace.
        assert!(pid_alive(pid));
        assert!(dead(pid).await, "stopped once the grace ran out");
        // The file goes right after the reap, so the process can be gone a moment before it.
        assert!(pid_file_gone(&rig.store).await, "pid file removed");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn taking_the_model_again_within_the_grace_keeps_the_server() {
        let rig = rig(0);
        let pool = pool(&rig, 400);
        let m = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
        let first = pool.acquire(&m).await.unwrap();
        let (port, pid) = (first.port(), pids(&rig.store)[0]);
        drop(first);
        sleep(Duration::from_millis(150)).await;
        let again = pool.acquire(&m).await.unwrap();
        assert_eq!(again.port(), port, "reused, not reloaded");
        // Past the first timer's deadline: it was cancelled by the new lease.
        sleep(Duration::from_millis(600)).await;
        assert!(pid_alive(pid) && serving(port).await);
        drop(again);
        assert!(dead(pid).await);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_one_model_runs_and_a_busy_one_refuses_another() {
        let rig = rig(0);
        let pool = pool(&rig, 60_000);
        let a = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
        let b = seed(&rig.store, "o", "B-GGUF", "Q4_K_M");
        let lease = pool.acquire(&a).await.unwrap();
        let pid_a = pids(&rig.store)[0];
        let err = pool.acquire(&b).await.unwrap_err();
        assert!(
            matches!(&err, ProviderError::Protocol(m) if m.contains(&a.name) && m.contains("in use")),
            "{err:?}"
        );
        assert!(pid_alive(pid_a), "the busy model is untouched");
        // Once idle, the other model replaces it at once, without waiting for the grace.
        drop(lease);
        let lease_b = pool.acquire(&b).await.unwrap();
        assert!(dead(pid_a).await);
        assert!(serving(lease_b.port()).await);
        assert_eq!(pids(&rig.store).len(), 1);
        assert!(pool.has_active_lease(&b.id) && !pool.has_active_lease(&a.id));
        pool.shutdown_all();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_all_kills_everything_now_whatever_the_grace() {
        let rig = rig(0);
        let pool = pool(&rig, 60_000);
        let m = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
        let held = pool.acquire(&m).await.unwrap();
        let pid = pids(&rig.store)[0];
        pool.shutdown_all();
        assert!(!pid_alive(pid), "reaped before shutdown_all returned");
        assert!(pids(&rig.store).is_empty());
        drop(held);
        // And an idle one, still inside a long grace.
        let held = pool.acquire(&m).await.unwrap();
        let pid = pids(&rig.store)[0];
        drop(held);
        assert!(pid_alive(pid));
        pool.shutdown_all();
        assert!(!pid_alive(pid));
        pool.shutdown_all();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn deleting_a_model_is_refused_while_used_and_stops_an_idle_server() {
        let rig = rig(0);
        let pool = pool(&rig, 60_000);
        let m = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
        let lease = pool.acquire(&m).await.unwrap();
        let err = rig.store.delete_model(&m.id, &pool).unwrap_err();
        assert!(matches!(err, crate::LocalError::ModelInUse(_)), "{err}");
        assert!(m.dir.exists());
        let pid = pids(&rig.store)[0];
        drop(lease);
        rig.store.delete_model(&m.id, &pool).unwrap();
        assert!(!m.dir.exists());
        assert!(!pid_alive(pid), "the idle server was stopped first");
        assert!(rig.store.list_installed().is_empty());
        // Deleting what is not installed is fine.
        rig.store.delete_model(&m.id, &pool).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_server_that_died_is_replaced_on_the_next_acquire() {
        let rig = rig(0);
        let pool = pool(&rig, 60_000);
        let m = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
        let first = pool.acquire(&m).await.unwrap();
        let pid = pids(&rig.store)[0];
        kill_group(pid, true);
        assert!(dead(pid).await || !serving(first.port()).await);
        let second = pool.acquire(&m).await.unwrap();
        assert!(serving(second.port()).await);
        // The dead server's lease going away does not touch the new one.
        drop(first);
        sleep(Duration::from_millis(50)).await;
        assert!(pool.has_active_lease(&m.id));
        pool.shutdown_all();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn loading_is_waited_for_and_a_crash_reports_the_stderr_tail() {
        let rig = rig(400);
        let pool = pool(&rig, 60_000);
        let m = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
        let started = Instant::now();
        let lease = pool.acquire(&m).await.unwrap();
        assert!(
            started.elapsed() >= Duration::from_millis(350),
            "waited through the 503s"
        );
        assert!(serving(lease.port()).await);
        pool.shutdown_all();
        drop(lease);

        let crash = ServerPool::with_options(
            rig.store.clone(),
            PoolOptions {
                binary: Some(crashing_binary(rig._tmp.path())),
                health_poll: Duration::from_millis(20),
                ..PoolOptions::default()
            },
        );
        let err = crash.acquire(&m).await.unwrap_err();
        assert!(
            matches!(&err, ProviderError::Spawn(msg) if msg.contains("exit code 3") && msg.contains("boom: cannot load model")),
            "{err:?}"
        );
        assert!(!crash.has_active_lease(&m.id), "no claim left behind");
        assert!(pids(&rig.store).is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_lost_port_race_is_retried_once_with_another_port() {
        let rig = rig(0);
        let flaky = flaky_binary(rig._tmp.path());
        let pool = ServerPool::with_options(
            rig.store.clone(),
            PoolOptions {
                health_poll: Duration::from_millis(20),
                binary: Some(flaky),
                ..PoolOptions::default()
            },
        );
        let m = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
        let lease = pool.acquire(&m).await.unwrap();
        assert!(serving(lease.port()).await);
        assert_eq!(
            pids(&rig.store).len(),
            1,
            "the failed attempt left no pid file"
        );
        pool.shutdown_all();
        // Any other early exit is not retried.
        let crash = ServerPool::with_options(
            rig.store.clone(),
            PoolOptions {
                binary: Some(crashing_binary(rig._tmp.path())),
                health_poll: Duration::from_millis(20),
                ..PoolOptions::default()
            },
        );
        assert!(crash.acquire(&m).await.is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_model_that_never_loads_times_out_and_is_killed() {
        let rig = rig(60_000);
        let pool = ServerPool::with_options(
            rig.store.clone(),
            PoolOptions {
                startup_timeout: Duration::from_millis(300),
                health_poll: Duration::from_millis(20),
                binary: Some(rig.binary.clone()),
                ..PoolOptions::default()
            },
        );
        let m = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
        let err = pool.acquire(&m).await.unwrap_err();
        assert!(
            matches!(&err, ProviderError::Spawn(msg) if msg.contains("did not load")),
            "{err:?}"
        );
        assert!(!pool.has_active_lease(&m.id));
        assert!(pids(&rig.store).is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_acquire_that_is_dropped_while_loading_leaves_nothing_running() {
        let rig = rig(60_000);
        let pool = pool(&rig, 60_000);
        let m = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
        let attempt = timeout(Duration::from_millis(400), pool.acquire(&m)).await;
        assert!(attempt.is_err(), "still loading when the caller gave up");
        assert!(!pool.has_active_lease(&m.id), "the claim is released");
        assert!(pids(&rig.store).is_empty(), "pid file removed");
        // The pool is usable again.
        let fast = rig2_fast(&rig);
        let lease = fast.acquire(&m).await.unwrap();
        assert!(serving(lease.port()).await);
        fast.shutdown_all();
    }

    fn rig2_fast(rig: &Rig) -> ServerPool {
        let binary = fake_binary(rig._tmp.path(), "fast-server", 0);
        ServerPool::with_options(
            rig.store.clone(),
            PoolOptions {
                health_poll: Duration::from_millis(20),
                binary: Some(binary),
                ..PoolOptions::default()
            },
        )
    }

    #[test]
    fn stale_pid_files_stop_only_what_they_recorded() {
        let tmp = tempfile::tempdir().unwrap();
        let store = LocalModelStore::new(tmp.path().join("local"));
        std::fs::create_dir_all(store.run_dir()).unwrap();
        let spawn_sleeper = || {
            let mut cmd = std::process::Command::new("sleep");
            cmd.arg("30").lead_group();
            cmd.spawn().unwrap()
        };
        let dead_owner = u32::MAX - 1;
        let write = |pid: u32, owner: u32, marker: &str| {
            std::fs::write(
                store.run_dir().join(format!("{pid}.pid")),
                format!("{owner}\n{marker}\n"),
            )
            .unwrap();
        };

        // An orphan of a dead Xade Code with its recorded start time: stopped.
        let mut orphan = spawn_sleeper();
        write(orphan.id(), dead_owner, &start_marker(orphan.id()).unwrap());
        // A recycled pid (another process with another start time): left alone.
        let mut stranger = spawn_sleeper();
        write(stranger.id(), dead_owner, "Thu Jan  1 00:00:00 1970");
        // A server of a running Xade Code (this one, via a live owner that is not us): left alone.
        let mut owned = spawn_sleeper();
        write(
            owned.id(),
            std::os::unix::process::parent_id(),
            &start_marker(owned.id()).unwrap(),
        );
        // A file for a process that is gone, and a stray file.
        write(dead_owner, dead_owner, "x");
        std::fs::write(store.run_dir().join("notes.txt"), "x").unwrap();

        assert_eq!(cleanup_stale_pids(&store), 1);
        orphan.wait().unwrap();
        assert!(pid_alive(stranger.id()) && pid_alive(owned.id()));
        assert!(!store
            .run_dir()
            .join(format!("{}.pid", orphan.id()))
            .exists());
        assert!(!store
            .run_dir()
            .join(format!("{}.pid", stranger.id()))
            .exists());
        assert!(store.run_dir().join(format!("{}.pid", owned.id())).exists());
        assert!(store.run_dir().join("notes.txt").exists());
        for child in [&mut stranger, &mut owned] {
            kill_group(child.id(), true);
            child.wait().unwrap();
        }
        assert_eq!(
            cleanup_stale_pids(&LocalModelStore::new(tmp.path().join("none"))),
            0
        );
    }

    /// Manual check with the real `llama-server` and a real model:
    /// `XADE_LIVE_LLAMA=<llama-server> XADE_LIVE_GGUF=<model.gguf> cargo test -p xade-local
    /// live_pool -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "needs a real llama-server and model"]
    async fn live_pool_with_the_real_llama_server() {
        let binary = PathBuf::from(std::env::var("XADE_LIVE_LLAMA").unwrap());
        let gguf = PathBuf::from(std::env::var("XADE_LIVE_GGUF").unwrap());
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(LocalModelStore::new(tmp.path().join("local")));
        let size = std::fs::metadata(&gguf).unwrap().len();
        let model = InstalledModel {
            id: "live/model:Q4".into(),
            name: "live".into(),
            repo: "live/model".into(),
            quant: "Q4".into(),
            files: vec![crate::store::InstalledFile {
                filename: gguf.file_name().unwrap().to_string_lossy().into_owned(),
                size_bytes: size,
                sha256: None,
            }],
            total_bytes: size,
            context_length: 32768,
            installed_at: 0,
            dir: gguf.parent().unwrap().to_path_buf(),
        };
        let pool = ServerPool::with_options(
            store.clone(),
            PoolOptions {
                binary: Some(binary),
                idle_grace: Duration::from_millis(200),
                ..PoolOptions::default()
            },
        );
        let started = Instant::now();
        let lease = pool.acquire(&model).await.unwrap();
        println!("loaded in {:?} on {}", started.elapsed(), lease.base_url());
        assert!(serving(lease.port()).await);
        let second = pool.acquire(&model).await.unwrap();
        assert_eq!(second.port(), lease.port());
        let pid = pids(&store)[0];
        drop(lease);
        drop(second);
        assert!(dead(pid).await, "stopped after the grace");
        assert!(pids(&store).is_empty());
    }

    #[test]
    fn health_status_lines_parse() {
        assert_eq!(parse_status(b"HTTP/1.1 200 OK\r\n"), Some(200));
        assert_eq!(parse_status(b"HTTP/1.0 503 Service Unavailable"), Some(503));
        assert_eq!(parse_status(b"HTTP/1.1 2"), None);
        assert_eq!(parse_status(b"garbage garbage"), None);
    }
}
