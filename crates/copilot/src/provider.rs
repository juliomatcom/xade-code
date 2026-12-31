//! `CopilotProvider`: binary resolution, model catalog, preflight, spawn.
//!
//! Preflight runs `copilot --version`, then the catalog probe (`probe.rs`), which opens a session
//! under a temp `COPILOT_HOME` only to read the advertised models. Sign-in is reported by the
//! first prompt (`process.rs`), never by the probe: its temp home may not see every sign-in. There
//! is no `delete_session`: Copilot keeps each conversation in a folder and in
//! `~/.copilot/session-store.db`, with no command to remove either.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use xade_core::{
    AgentProvider, Effort, ModelOption, ProviderError, ProviderId, SessionHandle, SpawnConfig,
    TokenCounting,
};

use crate::models::{fallback, parse_version, run_copilot, Catalog, Fetch, AUTO};
use crate::probe::{probe, Probe};
use crate::process::spawn_session;

const VERSION_TIMEOUT: Duration = Duration::from_secs(15);
/// The whole catalog probe, effort reads included.
const PROBE_BUDGET: Duration = Duration::from_secs(25);

/// The vendor's install script, which `update_cli` reruns.
const INSTALLER: xade_core::proc::Installer = xade_core::proc::Installer {
    url: "https://gh.io/copilot-install",
    shell: "bash",
    ps1: None,
    env: &[],
};

/// Where that script puts the CLI; a link there into a package is not under it.
fn install_root() -> Option<std::path::PathBuf> {
    Some(xade_core::proc::home_dir()?.join(".local/bin/copilot"))
}

pub struct CopilotProvider {
    binary: OnceLock<PathBuf>,
    /// Finds a binary that was missing at startup; `None` for a fixed one.
    lookup: Option<fn() -> Option<PathBuf>>,
    /// Installed CLI version from the last preflight.
    version: RwLock<Option<String>>,
    /// What Copilot advertised, from the preflight probe and live sessions; empty means `[Auto]`.
    catalog: Arc<RwLock<Catalog>>,
}

impl Default for CopilotProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl CopilotProvider {
    /// Resolves the `copilot` binary now: `$PATH`, then the usual install locations.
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
            version: RwLock::new(None),
            catalog: Arc::default(),
        }
    }

    fn catalog(&self) -> Catalog {
        self.catalog
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Reads the advertised models. Only a probe that found models changes the catalog: its temp
    /// home lacks the user's `~/.copilot` (BYOK models, a token kept there), so "no models" there
    /// must not wipe what a live session learned. Empty, the catalog reads as `[Auto]` anyway.
    fn refresh_catalog(&self, binary: &Path) {
        let found = match probe(binary, PROBE_BUDGET) {
            Probe::Catalog(c) => c,
            Probe::NoModels => return,
            Probe::NotSignedIn => {
                tracing::info!("copilot catalog probe: not signed in");
                return;
            }
            Probe::Failed(why) => {
                tracing::warn!(why, "copilot catalog probe failed");
                return;
            }
        };
        self.catalog
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .merge_probe(found);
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

/// Where `copilot` may live, in lookup order: `$PATH`, then `~/.local/bin` and the usual system
/// bin dirs (GUI apps on macOS lack the shell `$PATH`).
fn candidate_dirs(path_var: Option<OsString>, home: Option<PathBuf>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = path_var
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(home) = &home {
        dirs.push(home.join(".local/bin"));
    }
    dirs.push(PathBuf::from("/opt/homebrew/bin"));
    dirs.push(PathBuf::from("/usr/local/bin"));
    dirs
}

fn first_binary(dirs: &[PathBuf]) -> Option<PathBuf> {
    xade_core::proc::find_program(dirs, "copilot")
}

/// A short reason for a failed `copilot <what>`: the first non-empty output line, bounded.
fn failure_reason(what: &str, stderr: &str, stdout: &str) -> String {
    let line = [stderr, stdout]
        .iter()
        .flat_map(|t| t.lines())
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("no output");
    let short: String = line.chars().take(120).collect();
    format!("copilot {what} failed: {short}")
}

impl AgentProvider for CopilotProvider {
    fn id(&self) -> ProviderId {
        ProviderId::Copilot
    }

    fn display_name(&self) -> &'static str {
        "Copilot"
    }

    fn token_counting(&self, model_id: &str) -> Option<TokenCounting> {
        Some(TokenCounting::per_piece_for_model(model_id))
    }

    fn models(&self) -> Vec<ModelOption> {
        let c = self.catalog();
        if c.models.is_empty() {
            fallback()
        } else {
            c.models
        }
    }

    fn default_model(&self) -> String {
        let c = self.catalog();
        c.default_model
            .filter(|d| c.models.iter().any(|m| &m.id == d))
            .or_else(|| c.models.first().map(|m| m.id.clone()))
            .unwrap_or_else(|| AUTO.to_string())
    }

    /// Effort levels are per model (`ModelOption::effort_levels`); an unknown model has none.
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
        match run_copilot(binary, &["--version"], VERSION_TIMEOUT) {
            Fetch::SpawnFailed(e) => Err(ProviderError::Spawn(e)),
            Fetch::TimedOut => Err(ProviderError::Protocol(
                "copilot --version timed out".into(),
            )),
            Fetch::Done {
                success: false,
                stdout,
                stderr,
            } => Err(ProviderError::Protocol(failure_reason(
                "--version",
                &stderr,
                &stdout,
            ))),
            Fetch::Done { stdout, .. } => {
                *self.version.write().unwrap_or_else(|e| e.into_inner()) = parse_version(&stdout);
                self.refresh_catalog(binary);
                Ok(())
            }
        }
    }

    fn supports_computer_use(&self) -> bool {
        true
    }

    fn supports_tools(&self) -> bool {
        true
    }

    fn spawn(&self, cfg: SpawnConfig) -> Result<SessionHandle, ProviderError> {
        let binary = self.binary().ok_or(ProviderError::NotInstalled)?;
        spawn_session(binary, cfg, self.catalog.clone())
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
    fn the_first_dir_holding_copilot_wins() {
        let root = tempfile::tempdir().unwrap();
        let (a, b, c) = (
            root.path().join("a"),
            root.path().join("b"),
            root.path().join("c"),
        );
        for d in [&a, &b, &c] {
            std::fs::create_dir_all(d).unwrap();
        }
        // A directory named `copilot` is not a binary.
        std::fs::create_dir_all(a.join("copilot")).unwrap();
        std::fs::write(b.join("copilot"), "").unwrap();
        std::fs::write(c.join("copilot"), "").unwrap();
        assert_eq!(
            first_binary(&[a.clone(), b.clone(), c.clone()]),
            Some(b.join("copilot"))
        );
        assert_eq!(first_binary(&[a, root.path().join("missing")]), None);
        assert_eq!(first_binary(&[]), None);
    }

    #[test]
    fn a_missing_binary_is_not_installed() {
        let p = CopilotProvider::with_optional_binary(None);
        assert_eq!(p.preflight(), Err(ProviderError::NotInstalled));
        assert_eq!(p.id(), ProviderId::Copilot);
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

    #[test]
    fn the_catalog_is_auto_and_nothing_else_is_offered() {
        let p = CopilotProvider::with_optional_binary(None);
        let ids: Vec<_> = p.models().into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["auto"]);
        assert_eq!(p.default_model(), "auto");
        assert_eq!(p.display_name(), "Copilot");
        assert!(p.effort_levels().is_empty());
        assert!(!p.respawn_on_auto_change());
        assert!(p.supports_tools());
        assert_eq!(p.account_label(), None);
        assert_eq!(p.quota(), Ok(Vec::new()));
        // No way to remove a Copilot conversation: the default no-op stands.
        assert_eq!(p.delete_session("x"), Ok(()));
    }

    /// Writing an executable while another test thread forks makes its exec fail with "text file
    /// busy", so tests that write and run one take this lock.
    #[cfg(unix)]
    static EXEC: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[cfg(unix)]
    fn fake_copilot(root: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = root.join("copilot");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn preflight_reads_the_version_then_probes_in_a_temp_home() {
        let _exec = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        let log = root.path().join("args.log");
        // Answers `--acp` with the banner too: not ACP, so the probe fails and Auto stays.
        let bin = fake_copilot(
            root.path(),
            &format!(
                "echo \"$@ home=${{COPILOT_HOME:-unset}}\" >> '{}'; printf 'GitHub Copilot CLI 1.0.121.\\n'",
                log.display()
            ),
        );
        let p = CopilotProvider::with_binary(bin);
        assert_eq!(p.cli_version(), None);
        assert_eq!(
            p.preflight(),
            Ok(()),
            "a failed probe does not fail preflight"
        );
        assert_eq!(p.cli_version().as_deref(), Some("1.0.121"));
        let log = std::fs::read_to_string(log).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.len(), 2, "{log}");
        assert_eq!(lines[0], "--version home=unset");
        let home = lines[1]
            .strip_prefix("--acp home=")
            .expect("the probe runs --acp");
        assert!(
            home.contains("xade-copilot-probe"),
            "a temp COPILOT_HOME: {home}"
        );
        assert!(!Path::new(home).exists(), "and it is removed afterwards");
        let ids: Vec<_> = p.models().into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["auto"]);
    }

    #[cfg(unix)]
    #[test]
    fn preflight_failures_are_classified() {
        let _exec = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        let run = |body: &str| {
            let dir = tempfile::tempdir_in(root.path()).unwrap();
            CopilotProvider::with_binary(fake_copilot(dir.path(), body)).preflight()
        };
        assert_eq!(
            run("echo 'boom' >&2; exit 1"),
            Err(ProviderError::Protocol(
                "copilot --version failed: boom".into()
            ))
        );
        assert!(matches!(run("exit 2"), Err(ProviderError::Protocol(_))));
        // A banner without a number still means the binary runs.
        assert_eq!(run("echo hello"), Ok(()));
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_preflight_forgets_the_old_version() {
        let _exec = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        let bin = fake_copilot(root.path(), "echo 'GitHub Copilot CLI 2.0.0.'");
        let p = CopilotProvider::with_binary(bin.clone());
        p.preflight().unwrap();
        assert_eq!(p.cli_version().as_deref(), Some("2.0.0"));
        fake_copilot(root.path(), "exit 1");
        assert!(p.preflight().is_err());
        assert_eq!(p.cli_version(), None);
    }
}
