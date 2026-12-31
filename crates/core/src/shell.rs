//! Contract for the transparent shell proxy: wire and stored run records, proxy status, and
//! the environment wiring handed to each provider CLI.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::ids::ProviderId;

pub const XADE_SHELL_DIR_ENV: &str = "XADE_SHELL_DIR";
pub const XADE_SHELL_PORT_ENV: &str = "XADE_SHELL_PORT";
pub const XADE_SHELL_TOKEN_ENV: &str = "XADE_SHELL_TOKEN";
pub const XADE_SHELL_SESSION_ENV: &str = "XADE_SHELL_SESSION";
pub const XADE_SHELL_ORIG_SHELL_ENV: &str = "XADE_SHELL_ORIG_SHELL";
/// Name of the variable the shell wiring overrides for a provider.
pub const XADE_SHELL_OVERRIDE_ENV: &str = "XADE_SHELL_OVERRIDE";
/// The user's original value for `XADE_SHELL_OVERRIDE`, or `XADE_SHELL_UNSET_VALUE`.
pub const XADE_SHELL_ORIG_OVERRIDE_ENV: &str = "XADE_SHELL_ORIG_OVERRIDE";
/// Sentinel saved in an original-value env var when the user had that variable unset.
pub const XADE_SHELL_UNSET_VALUE: &str = "__xade_unset__";

pub const SHELL_RUN_SCHEMA_VERSION: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShellEngine {
    Brush,
    Mvdan,
    Host,
}

impl ShellEngine {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Brush => "brush",
            Self::Mvdan => "mvdan",
            Self::Host => "host",
        }
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

/// Message posted to the local shell proxy. Memory-only: never persisted and never logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellWireMessage {
    pub auth: String,
    pub session_id: String,
    pub run: ShellRunWire,
}

/// A run as the proxy reports it. Memory-only: carries raw output that must not be stored.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellRunWire {
    pub v: u8,
    pub engine: ShellEngine,
    pub cmd: String,
    pub cwd: String,
    pub start: i64,
    pub end: i64,
    pub exit: i32,
    pub pipes: Vec<ShellPipeWire>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellPipeWire {
    pub cwd: String,
    pub stages: Vec<ShellStageWire>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellStageWire {
    pub cmd: String,
    pub exit: Option<i32>,
    #[serde(default)]
    pub out: Option<String>,
    #[serde(default)]
    pub cut: bool,
}

impl ShellRunWire {
    /// Strip raw output and per-run detail, keeping only what is persisted under `xadeShellRun`.
    pub fn into_stored(self, stage_zero_tests: impl Fn(&ShellStageWire) -> bool) -> ShellRun {
        ShellRun {
            v: self.v,
            engine: self.engine,
            cwd: self.cwd,
            start: self.start,
            end: self.end,
            exit: self.exit,
            pipes: self
                .pipes
                .into_iter()
                .map(|pipe| ShellPipe {
                    cwd: pipe.cwd,
                    stages: pipe
                        .stages
                        .into_iter()
                        .map(|stage| {
                            let zero_tests = stage_zero_tests(&stage);
                            ShellStage {
                                cmd: stage.cmd,
                                exit: stage.exit,
                                zero_tests,
                            }
                        })
                        .collect(),
                })
                .collect(),
        }
    }
}

/// A run as persisted under `xadeShellRun`: no raw output, no truncation flag, no top-level cmd.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellRun {
    pub v: u8,
    pub engine: ShellEngine,
    pub cwd: String,
    pub start: i64,
    pub end: i64,
    pub exit: i32,
    pub pipes: Vec<ShellPipe>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellPipe {
    pub cwd: String,
    pub stages: Vec<ShellStage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellStage {
    pub cmd: String,
    pub exit: Option<i32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub zero_tests: bool,
}

/// Tool-result JSON key holding the persisted shell-proxy run for a shell call.
pub const SHELL_RUN_KEY: &str = "xadeShellRun";

/// Whether a session's shell wrapper is attached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ShellProxyStatus {
    Active,
    Inactive(ShellProxyInactiveReason),
}

impl ShellProxyStatus {
    pub fn inactive_reason(self) -> Option<ShellProxyInactiveReason> {
        match self {
            Self::Active => None,
            Self::Inactive(reason) => Some(reason),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ShellProxyInactiveReason {
    Disabled,
    UnsupportedProvider,
    UnsupportedPlatform,
    UnsupportedShell,
    Unavailable,
}

/// Extracts the `ShellEngine` from a persisted tool result payload's `xadeShellRun`, if present.
pub fn shell_run_engine(payload: &str) -> Option<ShellEngine> {
    if !payload.contains(SHELL_RUN_KEY) {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(payload).ok()?;
    let engine = value.get(SHELL_RUN_KEY)?.get("engine")?;
    serde_json::from_value(engine.clone()).ok()
}

/// Writes a stored shell run into a tool result's payload JSON. A non-object payload is
/// wrapped under `result`; malformed JSON is kept unchanged.
pub fn set_shell_run(payload: &mut Option<String>, run: &ShellRun) {
    let value = match payload.as_deref() {
        None => serde_json::json!({}),
        Some(json) => match serde_json::from_str::<serde_json::Value>(json) {
            Ok(value) => value,
            Err(_) => return,
        },
    };
    let Ok(run) = serde_json::to_value(run) else {
        return;
    };
    let mut object = match value {
        serde_json::Value::Object(object) => object,
        other => {
            let mut object = serde_json::Map::new();
            object.insert("result".to_string(), other);
            object
        }
    };
    object.insert(SHELL_RUN_KEY.to_string(), run);
    *payload = Some(serde_json::Value::Object(object).to_string());
}

/// Whether a provider accepts the shell proxy environment wiring. Provider-only check:
/// `ShellWiring::wiring_status` also reports platform and runtime availability.
pub fn supports_shell_wiring(provider: ProviderId) -> bool {
    !matches!(provider, ProviderId::Codex | ProviderId::Grok)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellPlatform {
    Unix,
    Windows,
}

impl ShellPlatform {
    pub const HOST: Self = if cfg!(windows) {
        Self::Windows
    } else {
        Self::Unix
    };
}

/// The fixed shell entry point and saved originals handed to a provider process.
#[derive(Clone, PartialEq, Eq)]
pub struct ShellWiring {
    /// Fixed folder holding the `bash` or `zsh` link (no per-session folders).
    pub shell_dir: PathBuf,
    /// Host shell link name inside `shell_dir`: `bash` or `zsh`.
    pub host_shell_name: String,
    pub port: u16,
    pub token: String,
    pub session: String,
    pub orig_shell: Option<OsString>,
    pub orig_claude_shell: Option<OsString>,
    pub orig_claude_git_bash_path: Option<OsString>,
    pub orig_copilot_bash_path: Option<OsString>,
    /// Original `PATH`, used only to build Antigravity's prepended `PATH`.
    pub orig_path: Option<OsString>,
    /// Extra exported environment variables (e.g. captured from a macOS `zsh` login shell).
    pub extra_env: Vec<(OsString, OsString)>,
    pub platform: ShellPlatform,
}

impl fmt::Debug for ShellWiring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShellWiring")
            .field("shell_dir", &self.shell_dir)
            .field("host_shell_name", &self.host_shell_name)
            .field("port", &self.port)
            .field("token", &"<redacted>")
            .field("session", &self.session)
            .field("orig_shell", &self.orig_shell)
            .field("orig_claude_shell", &self.orig_claude_shell)
            .field("orig_claude_git_bash_path", &self.orig_claude_git_bash_path)
            .field("orig_copilot_bash_path", &self.orig_copilot_bash_path)
            .field("orig_path", &self.orig_path)
            .field("extra_env_len", &self.extra_env.len())
            .field("platform", &self.platform)
            .finish()
    }
}

impl ShellWiring {
    pub fn with_platform(mut self, platform: ShellPlatform) -> Self {
        self.platform = platform;
        self
    }

    /// Whether the wiring can be applied to `provider` right now.
    pub fn wiring_status(&self, provider: ProviderId) -> Result<(), ShellProxyInactiveReason> {
        if !supports_shell_wiring(provider) {
            return Err(ShellProxyInactiveReason::UnsupportedProvider);
        }
        if provider == ProviderId::Antigravity && self.antigravity_path().is_none() {
            return Err(ShellProxyInactiveReason::Unavailable);
        }
        Ok(())
    }

    fn shell_path(&self) -> PathBuf {
        match self.platform {
            ShellPlatform::Unix => self.shell_dir.join(&self.host_shell_name),
            ShellPlatform::Windows => self.shell_dir.join("bash.exe"),
        }
    }

    fn encode(value: Option<&OsStr>) -> OsString {
        match value {
            Some(value) => value.to_os_string(),
            None => OsString::from(XADE_SHELL_UNSET_VALUE),
        }
    }

    fn base_env(&self) -> Vec<(OsString, OsString)> {
        vec![
            (
                OsString::from(XADE_SHELL_DIR_ENV),
                self.shell_dir.as_os_str().to_os_string(),
            ),
            (
                OsString::from(XADE_SHELL_PORT_ENV),
                OsString::from(self.port.to_string()),
            ),
            (
                OsString::from(XADE_SHELL_TOKEN_ENV),
                OsString::from(self.token.clone()),
            ),
            (
                OsString::from(XADE_SHELL_SESSION_ENV),
                OsString::from(self.session.clone()),
            ),
            (
                OsString::from(XADE_SHELL_ORIG_SHELL_ENV),
                Self::encode(self.orig_shell.as_deref()),
            ),
        ]
    }

    fn antigravity_path(&self) -> Option<OsString> {
        let original = self.orig_path.as_ref()?;
        let mut dirs = vec![self.shell_dir.clone()];
        dirs.extend(std::env::split_paths(original));
        std::env::join_paths(dirs).ok()
    }

    fn is_reserved_extra_key(key: &OsStr, provider: ProviderId) -> bool {
        let Some(name) = key.to_str() else {
            return false;
        };
        name.starts_with("XADE_SHELL_")
            || matches!(
                name,
                "SHELL" | "CLAUDE_CODE_SHELL" | "CLAUDE_CODE_GIT_BASH_PATH" | "COPILOT_BASH_PATH"
            )
            || (provider == ProviderId::Antigravity && name == "PATH")
    }

    /// The child environment overrides for a provider's CLI process.
    pub fn env_for(&self, provider: ProviderId) -> Vec<(OsString, OsString)> {
        if self.wiring_status(provider).is_err() {
            return Vec::new();
        }
        let mut env: Vec<(OsString, OsString)> = self
            .extra_env
            .iter()
            .filter(|(key, _)| !Self::is_reserved_extra_key(key, provider))
            .cloned()
            .collect();
        env.extend(self.base_env());
        let (name, value, original): (&'static str, OsString, Option<&OsStr>) = match provider {
            ProviderId::Claude => match self.platform {
                ShellPlatform::Unix => (
                    "CLAUDE_CODE_SHELL",
                    self.shell_path().into_os_string(),
                    self.orig_claude_shell.as_deref(),
                ),
                ShellPlatform::Windows => (
                    "CLAUDE_CODE_GIT_BASH_PATH",
                    self.shell_path().into_os_string(),
                    self.orig_claude_git_bash_path.as_deref(),
                ),
            },
            ProviderId::OpenCode | ProviderId::Local => (
                "SHELL",
                self.shell_path().into_os_string(),
                self.orig_shell.as_deref(),
            ),
            ProviderId::Copilot => (
                "COPILOT_BASH_PATH",
                self.shell_dir
                    .join(match self.platform {
                        ShellPlatform::Unix => "bash",
                        ShellPlatform::Windows => "bash.exe",
                    })
                    .into_os_string(),
                self.orig_copilot_bash_path.as_deref(),
            ),
            ProviderId::Antigravity => {
                let Some(path) = self.antigravity_path() else {
                    return Vec::new();
                };
                env.push((OsString::from("PATH"), path));
                return env;
            }
            ProviderId::Codex | ProviderId::Grok => return Vec::new(),
        };
        env.push((
            OsString::from(XADE_SHELL_OVERRIDE_ENV),
            OsString::from(name),
        ));
        env.push((
            OsString::from(XADE_SHELL_ORIG_OVERRIDE_ENV),
            Self::encode(original),
        ));
        env.push((OsString::from(name), value));
        env
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::HashMap;
    use std::ffi::OsStr;

    use super::*;

    fn shell_dir() -> PathBuf {
        PathBuf::from("/data/xade/shell")
    }

    fn original_path() -> OsString {
        std::env::join_paths([PathBuf::from("/usr/bin"), PathBuf::from("/bin")]).unwrap()
    }

    fn wiring() -> ShellWiring {
        ShellWiring {
            shell_dir: shell_dir(),
            host_shell_name: "bash".into(),
            port: 4517,
            token: "secret-token".into(),
            session: "session-1".into(),
            orig_shell: Some(OsString::from("/bin/bash")),
            orig_claude_shell: None,
            orig_claude_git_bash_path: None,
            orig_copilot_bash_path: None,
            orig_path: Some(original_path()),
            extra_env: Vec::new(),
            platform: ShellPlatform::Unix,
        }
    }

    fn map(env: Vec<(OsString, OsString)>) -> HashMap<OsString, OsString> {
        env.into_iter().collect()
    }

    fn get<'a>(env: &'a HashMap<OsString, OsString>, key: &str) -> &'a OsStr {
        env.get(OsStr::new(key)).map(OsString::as_os_str).unwrap()
    }

    #[test]
    fn wire_json_round_trips_into_stored_run() {
        let json = r#"{
            "auth": "secret-token",
            "session_id": "session-1",
            "run": {
                "v": 2,
                "engine": "brush",
                "cmd": "cargo test | grep ok",
                "cwd": "/repo",
                "start": 100,
                "end": 250,
                "exit": 0,
                "pipes": [
                    {
                        "cwd": "/repo",
                        "stages": [
                            {"cmd": "cargo test", "exit": 0, "out": "raw output", "cut": true},
                            {"cmd": "grep ok", "exit": 0}
                        ]
                    }
                ]
            }
        }"#;
        let message: ShellWireMessage = serde_json::from_str(json).unwrap();
        assert_eq!(message.auth, "secret-token");
        assert_eq!(message.session_id, "session-1");
        let run = &message.run;
        assert_eq!(run.v, SHELL_RUN_SCHEMA_VERSION);
        assert_eq!(run.engine, ShellEngine::Brush);
        assert_eq!(run.cmd, "cargo test | grep ok");
        assert_eq!(run.pipes[0].stages[0].out.as_deref(), Some("raw output"));
        assert!(run.pipes[0].stages[0].cut);
        assert!(!run.pipes[0].stages[1].cut);

        let stored = message.run.into_stored(|stage| stage.cmd == "cargo test");
        assert_eq!(
            stored,
            ShellRun {
                v: 2,
                engine: ShellEngine::Brush,
                cwd: "/repo".into(),
                start: 100,
                end: 250,
                exit: 0,
                pipes: vec![ShellPipe {
                    cwd: "/repo".into(),
                    stages: vec![
                        ShellStage {
                            cmd: "cargo test".into(),
                            exit: Some(0),
                            zero_tests: true,
                        },
                        ShellStage {
                            cmd: "grep ok".into(),
                            exit: Some(0),
                            zero_tests: false,
                        },
                    ],
                }],
            }
        );
    }

    #[test]
    fn stored_run_json_never_carries_raw_output_or_truncation() {
        const SECRET: &str = "TOP_SECRET_TOKEN_98765";
        let wire = ShellRunWire {
            v: SHELL_RUN_SCHEMA_VERSION,
            engine: ShellEngine::Mvdan,
            cmd: "echo hi".into(),
            cwd: "/repo".into(),
            start: 1,
            end: 2,
            exit: 1,
            pipes: vec![ShellPipeWire {
                cwd: "/repo".into(),
                stages: vec![
                    ShellStageWire {
                        cmd: "echo hi".into(),
                        exit: Some(1),
                        out: Some(SECRET.into()),
                        cut: true,
                    },
                    ShellStageWire {
                        cmd: "pytest".into(),
                        exit: None,
                        out: Some(format!("{SECRET}-more")),
                        cut: false,
                    },
                ],
            }],
        };
        let stored = wire.into_stored(|stage| stage.cmd == "pytest");
        let json = serde_json::to_string(&stored).unwrap();
        assert!(!json.contains(SECRET));
        assert!(!json.contains("\"out\""));
        assert!(!json.contains("\"cut\""));
        assert!(!json.contains("\"zero_tests\":false"));

        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let stages = &value["pipes"][0]["stages"];
        assert!(stages[0].get("zero_tests").is_none());
        assert_eq!(stages[1]["zero_tests"], true);
        assert!(value.get("cmd").is_none());

        let round_trip: ShellRun = serde_json::from_str(&json).unwrap();
        assert_eq!(round_trip, stored);
    }

    #[test]
    fn supports_shell_wiring_matches_supported_providers() {
        for provider in [
            ProviderId::Claude,
            ProviderId::OpenCode,
            ProviderId::Local,
            ProviderId::Antigravity,
            ProviderId::Copilot,
        ] {
            assert!(supports_shell_wiring(provider), "{provider:?}");
        }
        for provider in [ProviderId::Codex, ProviderId::Grok] {
            assert!(!supports_shell_wiring(provider), "{provider:?}");
        }
    }

    #[test]
    fn env_for_sets_the_provider_override_and_saved_originals() {
        let wiring = wiring();
        let bash = shell_dir().join("bash");

        let claude = map(wiring.env_for(ProviderId::Claude));
        assert_eq!(get(&claude, "CLAUDE_CODE_SHELL"), bash.as_os_str());
        assert_eq!(get(&claude, XADE_SHELL_DIR_ENV), shell_dir().as_os_str());
        assert_eq!(get(&claude, XADE_SHELL_PORT_ENV), OsStr::new("4517"));
        assert_eq!(
            get(&claude, XADE_SHELL_TOKEN_ENV),
            OsStr::new("secret-token")
        );
        assert_eq!(
            get(&claude, XADE_SHELL_SESSION_ENV),
            OsStr::new("session-1")
        );
        assert_eq!(
            get(&claude, XADE_SHELL_ORIG_SHELL_ENV),
            OsStr::new("/bin/bash")
        );
        assert_eq!(
            get(&claude, XADE_SHELL_OVERRIDE_ENV),
            OsStr::new("CLAUDE_CODE_SHELL")
        );
        assert_eq!(
            get(&claude, XADE_SHELL_ORIG_OVERRIDE_ENV),
            OsStr::new(XADE_SHELL_UNSET_VALUE)
        );
        assert!(!claude.contains_key(OsStr::new("SHELL")));
        assert!(!claude.contains_key(OsStr::new("CLAUDE_CODE_GIT_BASH_PATH")));

        for provider in [ProviderId::OpenCode, ProviderId::Local] {
            let env = map(wiring.env_for(provider));
            assert_eq!(get(&env, "SHELL"), bash.as_os_str());
            assert_eq!(get(&env, XADE_SHELL_OVERRIDE_ENV), OsStr::new("SHELL"));
            assert_eq!(
                get(&env, XADE_SHELL_ORIG_OVERRIDE_ENV),
                OsStr::new("/bin/bash")
            );
            assert!(!env.contains_key(OsStr::new("CLAUDE_CODE_SHELL")));
        }

        let antigravity = map(wiring.env_for(ProviderId::Antigravity));
        let path = antigravity.get(OsStr::new("PATH")).unwrap();
        let expected_path = std::env::join_paths([
            shell_dir(),
            PathBuf::from("/usr/bin"),
            PathBuf::from("/bin"),
        ])
        .unwrap();
        assert_eq!(path, expected_path.as_os_str());
        assert!(!antigravity.contains_key(OsStr::new("SHELL")));
        assert!(!antigravity.contains_key(OsStr::new(XADE_SHELL_OVERRIDE_ENV)));
        assert!(!antigravity.contains_key(OsStr::new(XADE_SHELL_ORIG_OVERRIDE_ENV)));

        let copilot = map(wiring.env_for(ProviderId::Copilot));
        assert_eq!(get(&copilot, "COPILOT_BASH_PATH"), bash.as_os_str());
        assert_eq!(
            get(&copilot, XADE_SHELL_OVERRIDE_ENV),
            OsStr::new("COPILOT_BASH_PATH")
        );
        assert_eq!(
            get(&copilot, XADE_SHELL_ORIG_OVERRIDE_ENV),
            OsStr::new(XADE_SHELL_UNSET_VALUE)
        );

        for provider in [ProviderId::Codex, ProviderId::Grok] {
            assert!(wiring.env_for(provider).is_empty(), "{provider:?}");
            assert_eq!(
                wiring.wiring_status(provider),
                Err(ShellProxyInactiveReason::UnsupportedProvider)
            );
        }
    }

    #[test]
    fn override_originals_are_reported_for_each_provider() {
        let mut wiring = wiring();
        wiring.orig_claude_shell = Some(OsString::from("/bin/orig-claude"));
        wiring.orig_claude_git_bash_path = Some(OsString::from(r"C:\orig\bash.exe"));
        wiring.orig_copilot_bash_path = Some(OsString::from("/bin/orig-copilot"));

        let claude = map(wiring.env_for(ProviderId::Claude));
        assert_eq!(
            get(&claude, XADE_SHELL_ORIG_OVERRIDE_ENV),
            OsStr::new("/bin/orig-claude")
        );

        let wind = wiring.clone().with_platform(ShellPlatform::Windows);
        let claude_windows = map(wind.env_for(ProviderId::Claude));
        assert_eq!(
            get(&claude_windows, XADE_SHELL_OVERRIDE_ENV),
            OsStr::new("CLAUDE_CODE_GIT_BASH_PATH")
        );
        assert_eq!(
            get(&claude_windows, XADE_SHELL_ORIG_OVERRIDE_ENV),
            OsStr::new(r"C:\orig\bash.exe")
        );

        let copilot = map(wiring.env_for(ProviderId::Copilot));
        assert_eq!(
            get(&copilot, XADE_SHELL_ORIG_OVERRIDE_ENV),
            OsStr::new("/bin/orig-copilot")
        );

        wiring.orig_shell = None;
        let opencode = map(wiring.env_for(ProviderId::OpenCode));
        assert_eq!(
            get(&opencode, XADE_SHELL_ORIG_OVERRIDE_ENV),
            OsStr::new(XADE_SHELL_UNSET_VALUE)
        );
        assert_eq!(
            get(&opencode, XADE_SHELL_ORIG_SHELL_ENV),
            OsStr::new(XADE_SHELL_UNSET_VALUE)
        );
    }

    #[test]
    fn env_for_uses_host_shell_name_and_zsh() {
        let mut wiring = wiring();
        wiring.host_shell_name = "zsh".into();
        let zsh = shell_dir().join("zsh");
        let claude = map(wiring.env_for(ProviderId::Claude));
        assert_eq!(get(&claude, "CLAUDE_CODE_SHELL"), zsh.as_os_str());
    }

    #[test]
    fn windows_uses_bash_exe_for_claude_shells_and_copilot() {
        let wiring = wiring().with_platform(ShellPlatform::Windows);

        let claude = map(wiring.env_for(ProviderId::Claude));
        assert_eq!(
            get(&claude, "CLAUDE_CODE_GIT_BASH_PATH"),
            wiring.shell_dir.join("bash.exe").as_os_str()
        );
        assert_eq!(
            get(&claude, XADE_SHELL_OVERRIDE_ENV),
            OsStr::new("CLAUDE_CODE_GIT_BASH_PATH")
        );
        assert!(!claude.contains_key(OsStr::new("CLAUDE_CODE_SHELL")));

        for provider in [ProviderId::OpenCode, ProviderId::Local] {
            let env = map(wiring.env_for(provider));
            assert_eq!(
                get(&env, "SHELL"),
                wiring.shell_dir.join("bash.exe").as_os_str()
            );
            assert_eq!(get(&env, XADE_SHELL_OVERRIDE_ENV), OsStr::new("SHELL"));
        }

        let copilot = map(wiring.env_for(ProviderId::Copilot));
        assert_eq!(
            get(&copilot, "COPILOT_BASH_PATH"),
            wiring.shell_dir.join("bash.exe").as_os_str()
        );
        assert_eq!(
            get(&copilot, XADE_SHELL_OVERRIDE_ENV),
            OsStr::new("COPILOT_BASH_PATH")
        );
    }

    #[test]
    fn antigravity_without_original_path_stays_unwired() {
        let mut wiring = wiring();
        wiring.orig_path = None;
        assert!(wiring.env_for(ProviderId::Antigravity).is_empty());
        assert_eq!(
            wiring.wiring_status(ProviderId::Antigravity),
            Err(ShellProxyInactiveReason::Unavailable)
        );
        assert_eq!(wiring.wiring_status(ProviderId::Claude), Ok(()));
    }

    #[test]
    fn debug_never_prints_the_token() {
        let mut wiring = wiring();
        wiring.extra_env.push((
            OsString::from("SECRET_API_KEY"),
            OsString::from("super-secret"),
        ));
        let debug = format!("{wiring:?}");
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains("secret-token"));
        assert!(!debug.contains("super-secret"));
    }

    #[test]
    fn extra_env_passes_through_without_overriding_reserved_keys() {
        let mut wiring = wiring();
        wiring.extra_env = vec![
            (
                OsString::from("HOMEBREW_PREFIX"),
                OsString::from("/opt/homebrew"),
            ),
            (
                OsString::from("PATH"),
                OsString::from("/opt/homebrew/bin:/usr/bin"),
            ),
            (OsString::from("SHELL"), OsString::from("/bin/zsh")),
            (
                OsString::from("CLAUDE_CODE_SHELL"),
                OsString::from("/bin/zsh"),
            ),
            (
                OsString::from("XADE_SHELL_TOKEN"),
                OsString::from("spoofed"),
            ),
        ];

        let claude = map(wiring.env_for(ProviderId::Claude));
        assert_eq!(get(&claude, "HOMEBREW_PREFIX"), OsStr::new("/opt/homebrew"));
        assert_eq!(
            get(&claude, "PATH"),
            OsStr::new("/opt/homebrew/bin:/usr/bin")
        );
        assert_eq!(
            get(&claude, XADE_SHELL_TOKEN_ENV),
            OsStr::new("secret-token")
        );
        assert_eq!(
            get(&claude, "CLAUDE_CODE_SHELL"),
            wiring.shell_dir.join("bash").as_os_str()
        );
        assert!(!claude.contains_key(OsStr::new("SHELL")));

        let ag = map(wiring.env_for(ProviderId::Antigravity));
        assert_eq!(get(&ag, "HOMEBREW_PREFIX"), OsStr::new("/opt/homebrew"));
        let ag_dirs: Vec<PathBuf> = std::env::split_paths(get(&ag, "PATH")).collect();
        assert_eq!(ag_dirs.first(), Some(&wiring.shell_dir));
    }
}
