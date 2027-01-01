//! `GrokProvider`: binary resolution, model catalog, preflight, spawn, delete.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock, RwLockReadGuard};
use std::time::Duration;

use xade_core::{
    AgentProvider, Effort, ModelOption, ProviderError, ProviderId, SessionHandle, SpawnConfig,
    TokenCounting,
};

use crate::models::{auth_state, mentions_auth, parse_models, run_grok, run_models, Auth, Fetch};
use crate::process::spawn_session;

const MODELS_TIMEOUT: Duration = Duration::from_secs(15);
const DELETE_TIMEOUT: Duration = Duration::from_secs(10);

/// The vendor's install script, which `update_cli` reruns.
const INSTALLER: xade_core::proc::Installer = xade_core::proc::Installer {
    url: "https://x.ai/cli/unified/install.sh",
    shell: "bash",
    ps1: Some("https://x.ai/cli/unified/install.ps1"),
    env: &[],
};

/// Where that script puts the CLI.
fn install_root() -> Option<std::path::PathBuf> {
    std::env::var_os("GROK_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| Some(xade_core::proc::home_dir()?.join(".grok")))
}

pub struct GrokProvider {
    binary: OnceLock<PathBuf>,
    /// Finds a binary that was missing at startup; `None` for a fixed one.
    lookup: Option<fn() -> Option<PathBuf>>,
    /// Empty until `preflight` fills it from `grok models`.
    catalog: RwLock<Vec<ModelOption>>,
    /// Installed CLI version from the last preflight.
    version: RwLock<Option<String>>,
}

impl Default for GrokProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl GrokProvider {
    /// Resolves the `grok` binary now: `$PATH`, then the usual install locations.
    pub fn new() -> Self {
        Self {
            lookup: Some(resolve_binary),
            ..Self::with_optional_binary(resolve_binary())
        }
    }

    pub fn with_binary(path: PathBuf) -> Self {
        Self::with_optional_binary(Some(path))
    }

    fn with_optional_binary(binary: Option<PathBuf>) -> Self {
        Self {
            binary: binary.map(OnceLock::from).unwrap_or_default(),
            lookup: None,
            catalog: RwLock::new(Vec::new()),
            version: RwLock::new(None),
        }
    }

    fn catalog(&self) -> RwLockReadGuard<'_, Vec<ModelOption>> {
        self.catalog.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn binary(&self) -> Option<&Path> {
        self.binary.get().map(PathBuf::as_path)
    }

    /// The binary, looked up again while it is missing, so a CLI installed after startup is
    /// found by the next preflight.
    fn find_binary(&self) -> Option<&Path> {
        if self.binary.get().is_none() {
            if let Some(found) = self.lookup.and_then(|lookup| lookup()) {
                // A concurrent preflight may have set it first; either path is good.
                let _ = self.binary.set(found);
            }
        }
        self.binary()
    }
}

fn resolve_binary() -> Option<PathBuf> {
    first_binary(&candidate_dirs(
        std::env::var_os("PATH"),
        xade_core::proc::home_dir(),
    ))
}

/// Where `grok` may live, in lookup order: `$PATH`, then the installer's `~/.grok/bin` and the usual user and system bin dirs (GUI apps on macOS lack the shell `$PATH`).
fn candidate_dirs(path_var: Option<OsString>, home: Option<PathBuf>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = path_var
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(home) = &home {
        dirs.push(home.join(".grok/bin"));
        dirs.push(home.join(".local/bin"));
    }
    dirs.push(PathBuf::from("/opt/homebrew/bin"));
    dirs.push(PathBuf::from("/usr/local/bin"));
    dirs
}

/// A short reason for a failed `grok <what>`: the first non-empty output line, bounded.
fn failure_reason(what: &str, stderr: &str, stdout: &str) -> String {
    let line = [stderr, stdout]
        .iter()
        .flat_map(|t| t.lines())
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("no output");
    let short: String = line.chars().take(120).collect();
    format!("grok {what} failed: {short}")
}

fn first_binary(dirs: &[PathBuf]) -> Option<PathBuf> {
    xade_core::proc::find_program(dirs, "grok")
}

impl AgentProvider for GrokProvider {
    fn id(&self) -> ProviderId {
        ProviderId::Grok
    }

    fn display_name(&self) -> &'static str {
        "Grok"
    }

    fn token_counting(&self, _model_id: &str) -> Option<TokenCounting> {
        Some(TokenCounting::per_piece())
    }

    fn models(&self) -> Vec<ModelOption> {
        self.catalog().clone()
    }

    fn default_model(&self) -> String {
        self.catalog()
            .first()
            .map(|m| m.id.clone())
            .unwrap_or_default()
    }

    /// Grok 2.x has no thinking-level option, so no levels are offered.
    fn effort_levels(&self) -> Vec<Effort> {
        Vec::new()
    }

    fn supports_cli_update(&self) -> bool {
        true
    }

    fn update_cli(&self) -> Result<(), ProviderError> {
        let binary = self.find_binary().ok_or(ProviderError::NotInstalled)?;
        xade_core::proc::update_cli(binary, &["update"], &INSTALLER, install_root())
            .map_err(ProviderError::Spawn)
    }

    fn cli_version(&self) -> Option<String> {
        self.version
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn preflight(&self) -> Result<(), ProviderError> {
        *self.version.write().unwrap_or_else(|e| e.into_inner()) = None;
        let binary = self.find_binary().ok_or(ProviderError::NotInstalled)?;
        *self.version.write().unwrap_or_else(|e| e.into_inner()) =
            xade_core::proc::cli_version(binary);
        match run_models(binary, MODELS_TIMEOUT) {
            Fetch::SpawnFailed(e) => Err(ProviderError::Spawn(e)),
            Fetch::TimedOut => Err(ProviderError::Protocol("grok models timed out".into())),
            Fetch::Done {
                success,
                stdout,
                stderr,
            } => {
                // Signed out, `grok models` still lists the models (exit 0): the sign-in line decides.
                if auth_state(&stdout) == Auth::SignedOut {
                    return Err(ProviderError::NotLoggedIn);
                }
                let models = if success {
                    parse_models(&stdout)
                } else {
                    Vec::new()
                };
                if !models.is_empty() {
                    *self.catalog.write().unwrap_or_else(|e| e.into_inner()) = models;
                    return Ok(());
                }
                if mentions_auth(&stdout) || mentions_auth(&stderr) {
                    tracing::debug!(success, "grok models gave no model list");
                    return Err(ProviderError::NotLoggedIn);
                }
                if !success {
                    // Not a login problem (e.g. offline): say what grok said, not "not signed in".
                    return Err(ProviderError::Protocol(failure_reason(
                        "models", &stderr, &stdout,
                    )));
                }
                Err(ProviderError::Protocol(
                    "grok models listed no models".into(),
                ))
            }
        }
    }

    fn supports_computer_use(&self) -> bool {
        // The server is wired into the handshake; turn this on by default once a real `grok` turn
        // shows that the tool appears and that Auto off asks before it runs.
        xade_acp::mcp::experimental_computer_use()
    }

    fn spawn(&self, cfg: SpawnConfig) -> Result<SessionHandle, ProviderError> {
        let binary = self.binary().ok_or(ProviderError::NotInstalled)?;
        spawn_session(binary, cfg)
    }

    fn delete_session(&self, provider_session_id: &str) -> Result<(), ProviderError> {
        let binary = self.binary().ok_or(ProviderError::NotInstalled)?;
        delete_session(binary, provider_session_id)
    }
}

/// Runs `grok sessions delete <id>`. The id must be a plain token so it can never be read as a flag
/// or address anything else. A session grok no longer knows is not an error worth surfacing.
fn delete_session(binary: &Path, id: &str) -> Result<(), ProviderError> {
    let plain = !id.is_empty()
        && !id.starts_with('-')
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !plain {
        return Err(ProviderError::Protocol(format!(
            "invalid session id {id:?}"
        )));
    }
    match run_grok(binary, &["sessions", "delete", id], DELETE_TIMEOUT) {
        Fetch::SpawnFailed(e) => Err(ProviderError::Spawn(e)),
        Fetch::TimedOut => Err(ProviderError::Protocol(
            "grok sessions delete timed out".into(),
        )),
        // Exit 0 also covers "Session '<id>' not found." (already gone is fine); a failure is real.
        Fetch::Done { success: true, .. } => Ok(()),
        Fetch::Done { stdout, stderr, .. } => Err(ProviderError::Protocol(failure_reason(
            "sessions delete",
            &stderr,
            &stdout,
        ))),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn binary_lookup_order_is_path_then_install_dirs() {
        let dirs = candidate_dirs(
            Some(OsString::from("/a:/b")),
            Some(PathBuf::from("/home/u")),
        );
        let want: Vec<PathBuf> = [
            "/a",
            "/b",
            "/home/u/.grok/bin",
            "/home/u/.local/bin",
            "/opt/homebrew/bin",
            "/usr/local/bin",
        ]
        .map(PathBuf::from)
        .to_vec();
        assert_eq!(dirs, want);
        let none = candidate_dirs(None, None);
        assert_eq!(
            none,
            [
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/usr/local/bin")
            ]
        );
    }

    #[test]
    fn the_first_dir_holding_grok_wins() {
        let root = tempfile::tempdir().unwrap();
        let (a, b, c) = (
            root.path().join("a"),
            root.path().join("b"),
            root.path().join("c"),
        );
        for d in [&a, &b, &c] {
            std::fs::create_dir_all(d).unwrap();
        }
        // A directory named `grok` is not a binary.
        std::fs::create_dir_all(a.join("grok")).unwrap();
        std::fs::write(b.join("grok"), "").unwrap();
        std::fs::write(c.join("grok"), "").unwrap();
        assert_eq!(
            first_binary(&[a.clone(), b.clone(), c.clone()]),
            Some(b.join("grok"))
        );
        assert_eq!(first_binary(&[a, root.path().join("missing")]), None);
        assert_eq!(first_binary(&[]), None);
    }

    #[test]
    fn a_missing_binary_is_not_installed() {
        let p = GrokProvider::with_optional_binary(None);
        assert_eq!(p.preflight(), Err(ProviderError::NotInstalled));
        assert_eq!(p.default_model(), "");
        assert!(p.models().is_empty());
        assert_eq!(p.id(), ProviderId::Grok);
        assert!(matches!(
            p.spawn(SpawnConfig {
                shell_wiring: None,
                cwd: ".".into(),
                model_id: String::new(),
                effort: Effort::Default,
                auto_mode: false,
                resume: None,
                computer_use: None,
                tools: None,
                instructions: None,
            }),
            Err(ProviderError::NotInstalled)
        ));
    }

    /// Writing an executable while another test thread forks makes its exec fail with "text file
    /// busy", so tests that write and run one take this lock.
    #[cfg(unix)]
    static EXEC: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[cfg(unix)]
    fn fake_grok(root: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = root.join("grok");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn preflight_fills_the_catalog_from_grok_models() {
        let _exec = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        let bin = fake_grok(
            root.path(),
            "echo spinner >&2; printf 'You are logged in with grok.com.\\n\\nDefault model: b\\n\\nAvailable models:\\n  - a\\n  * b (default)\\n'",
        );
        let p = GrokProvider::with_binary(bin);
        assert_eq!(p.preflight(), Ok(()));
        let ids: Vec<_> = p.models().into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["b", "a"]);
        assert_eq!(p.default_model(), "b");
    }

    #[cfg(unix)]
    #[test]
    fn signed_out_lists_models_but_is_not_logged_in() {
        let _exec = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        let bin = fake_grok(
            root.path(),
            "printf 'You are not authenticated.\\n\\nDefault model: a\\n\\nAvailable models:\\n  * a (default)\\n'",
        );
        let p = GrokProvider::with_binary(bin);
        assert_eq!(p.preflight(), Err(ProviderError::NotLoggedIn));
        assert!(p.models().is_empty());
    }

    #[test]
    fn quota_stays_empty() {
        // `grok usage --json` has one monthly `usedPercent`, which no `QuotaKind` fits: no quota.
        let p = GrokProvider::with_optional_binary(None);
        assert_eq!(p.quota(), Ok(Vec::new()));
    }

    #[cfg(unix)]
    #[test]
    fn preflight_failures_are_classified() {
        let _exec = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        let run = |body: &str| {
            let dir = tempfile::tempdir_in(root.path()).unwrap();
            GrokProvider::with_binary(fake_grok(dir.path(), body)).preflight()
        };
        // A failure that does not mention login (offline) is not "not signed in".
        assert_eq!(
            run("echo 'dial tcp: network is unreachable' >&2; exit 1"),
            Err(ProviderError::Protocol(
                "grok models failed: dial tcp: network is unreachable".into()
            ))
        );
        assert!(matches!(run("exit 1"), Err(ProviderError::Protocol(_))));
        assert_eq!(
            run("echo 'please log in first' >&2; exit 1"),
            Err(ProviderError::NotLoggedIn)
        );
        assert_eq!(
            run("echo 'Please sign in' >&2"),
            Err(ProviderError::NotLoggedIn)
        );
        assert!(matches!(run("true"), Err(ProviderError::Protocol(_))));
    }

    #[test]
    fn delete_rejects_ids_that_are_not_plain_tokens() {
        let bin = PathBuf::from("/nonexistent/grok");
        for bad in [
            "",
            "..",
            "--all",
            "a/b",
            "a\\b",
            ".",
            "x y",
            "a\0b",
            &"a".repeat(129),
        ] {
            assert!(
                matches!(delete_session(&bin, bad), Err(ProviderError::Protocol(_))),
                "{bad:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn delete_succeeds_when_already_gone_and_fails_on_a_real_error() {
        let _exec = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        let gone = fake_grok(root.path(), "echo \"Session 'x' not found.\"");
        assert_eq!(GrokProvider::with_binary(gone).delete_session("x"), Ok(()));
        let dir = tempfile::tempdir_in(root.path()).unwrap();
        let broken = fake_grok(dir.path(), "echo 'disk on fire' >&2; exit 1");
        assert_eq!(
            GrokProvider::with_binary(broken).delete_session("x"),
            Err(ProviderError::Protocol(
                "grok sessions delete failed: disk on fire".into()
            ))
        );
    }

    #[cfg(unix)]
    #[test]
    fn delete_runs_grok_sessions_delete_with_the_id() {
        let _exec = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        let log = root.path().join("args.log");
        let bin = fake_grok(root.path(), &format!("echo \"$@\" > '{}'", log.display()));
        GrokProvider::with_binary(bin)
            .delete_session("sid-1")
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(log).unwrap().trim(),
            "sessions delete sid-1"
        );
    }
}
