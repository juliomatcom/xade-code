//! Background startup check for a newer GitHub release of Xade Code, and the in-app update that
//! runs the official installer and starts the new copy.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::settings::changelog::{self, Release};

/// The install page: where the Update dialog sends someone whose update failed.
pub const INSTALL_URL: &str = "https://xadecode.com/#install";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

const RELEASES_API: &str = "https://api.github.com/repos/juliomatcom/xade-code/releases/latest";
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_REDIRECTS: u32 = 5;
const MAX_BYTES: usize = 256 * 1024;

/// Verified outcome of the startup release check; absent (`None`) while in flight or when the
/// check could not verify a published release (offline, HTTP error, malformed payload, draft).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateStatus {
    UpToDate,
    Available(ReleaseInfo),
}

/// A newer release with a build for this platform: its version, notes and page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    /// The release notes from GitHub `/releases/latest` `body` (empty if absent).
    pub notes: Vec<Release>,
    /// GitHub release page URL (falls back to `INSTALL_URL`).
    pub url: String,
}

impl UpdateStatus {
    pub fn available(&self) -> Option<&ReleaseInfo> {
        match self {
            UpdateStatus::UpToDate => None,
            UpdateStatus::Available(release) => Some(release),
        }
    }

    pub fn available_version(&self) -> Option<&str> {
        self.available().map(|r| r.version.as_str())
    }
}

/// Parses `MAJOR.MINOR.PATCH`, ignoring a leading `v`/`V` and any `-pre` or `+build` suffix
/// (such as CI's `v0.10.0-build.97`).
pub fn parse_version(raw: &str) -> Option<(u64, u64, u64)> {
    let s = raw.trim();
    let s = s
        .strip_prefix('v')
        .or_else(|| s.strip_prefix('V'))
        .unwrap_or(s);
    let core = s.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Compares `tag` against `current`. Returns `None` when either version cannot be parsed.
pub fn compare_version(tag: &str, current: &str) -> Option<UpdateStatus> {
    let latest = parse_version(tag)?;
    let cur = parse_version(current)?;
    Some(if latest > cur {
        UpdateStatus::Available(ReleaseInfo {
            version: format!("{}.{}.{}", latest.0, latest.1, latest.2),
            notes: Vec::new(),
            url: INSTALL_URL.into(),
        })
    } else {
        UpdateStatus::UpToDate
    })
}

/// The release file the installer downloads on `os` and `arch` (`scripts/install.sh`,
/// `install.ps1`); `None` where no build is published.
fn release_asset(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Some("Xade-macos-arm64.zip"),
        ("macos", "x86_64") => Some("Xade-macos-x86_64.zip"),
        ("linux", "x86_64") => Some("Xade-linux-x86_64.tar.gz"),
        ("linux", "aarch64") => Some("Xade-linux-aarch64.tar.gz"),
        ("windows", "x86_64") => Some("Xade-windows-x86_64.zip"),
        _ => None,
    }
}

/// Parses a GitHub `/releases/latest` JSON payload into a verified [`UpdateStatus`]. A newer
/// release counts only once it has `asset`, as platforms can be built and attached separately.
/// Returns `None` for invalid payloads, drafts, prereleases, or unparseable tags.
pub fn extract_status(body: &str, current: &str, asset: Option<&str>) -> Option<UpdateStatus> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let obj = value.as_object()?;
    if obj.get("draft").and_then(serde_json::Value::as_bool) == Some(true)
        || obj.get("prerelease").and_then(serde_json::Value::as_bool) == Some(true)
    {
        return None;
    }
    let tag = obj.get("tag_name").and_then(serde_json::Value::as_str)?;
    let mut status = compare_version(tag, current)?;
    let published = obj
        .get("assets")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .any(|a| a.get("name").and_then(serde_json::Value::as_str) == asset && asset.is_some());
    if !published {
        return Some(UpdateStatus::UpToDate);
    }
    if let UpdateStatus::Available(release) = &mut status {
        let text = |key: &str| {
            obj.get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        release.notes = changelog::parse_body(text("body").unwrap_or_default());
        if let Some(url) = text("html_url").filter(|u| u.starts_with("https://")) {
            release.url = url.into();
        }
    }
    Some(status)
}

/// Checks GitHub's latest release (blocking). Returns `None` on any network/parse error or
/// unusable release (logged at debug and ignored).
pub fn check_latest() -> Option<UpdateStatus> {
    check_url(RELEASES_API, CURRENT_VERSION)
}

fn this_asset() -> Option<&'static str> {
    release_asset(std::env::consts::OS, std::env::consts::ARCH)
}

fn check_url(url: &str, current: &str) -> Option<UpdateStatus> {
    match fetch_body(url) {
        Ok(body) => extract_status(&body, current, this_asset()),
        Err(e) => {
            tracing::debug!(error = %e, "update check skipped");
            None
        }
    }
}

fn fetch_body(url: &str) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(HTTP_TIMEOUT))
        .max_redirects(MAX_REDIRECTS)
        .user_agent(format!("Xade/{CURRENT_VERSION}"))
        .build()
        .into();
    let mut response = agent
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > MAX_BYTES {
        return Err("release payload too large".into());
    }
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

/// The installer scripts the update runs: the same ones the install page offers.
#[cfg(unix)]
const INSTALL_SCRIPT_URL: &str =
    "https://raw.githubusercontent.com/juliomatcom/xade-code/main/scripts/install.sh";
#[cfg(windows)]
const INSTALL_SCRIPT_URL: &str =
    "https://raw.githubusercontent.com/juliomatcom/xade-code/main/scripts/install.ps1";

/// Most of an installer's output kept for an error.
const ERROR_TAIL: usize = 600;

/// Runs the official installer for this platform (blocking; call it off the UI thread). The
/// copy that is running keeps going; start the new one with [`spawn_relaunch`].
pub fn run_install() -> Result<(), String> {
    #[cfg(unix)]
    let mut cmd = {
        let script = format!(
            "set -e; tmp=$(mktemp); trap 'rm -f \"$tmp\"' EXIT; \
             curl -fsSL --connect-timeout 15 --max-time 180 {INSTALL_SCRIPT_URL} -o \"$tmp\" \
             && sh \"$tmp\""
        );
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", &script]);
        cmd
    };
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt as _;
        let mut cmd = std::process::Command::new("powershell");
        cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command"])
            .arg(format!(
                "[Net.ServicePointManager]::SecurityProtocol = \
                 [Net.SecurityProtocolType]::Tls12; $ErrorActionPreference = 'Stop'; \
                 irm {INSTALL_SCRIPT_URL} -TimeoutSec 180 | iex"
            ))
            .creation_flags(0x0800_0000);
        cmd
    };
    let output = cmd
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let text = if stderr.trim().is_empty() {
        stdout
    } else {
        stderr
    };
    let text = tail(text.trim(), ERROR_TAIL);
    Err(if text.is_empty() {
        format!("the installer failed ({})", output.status)
    } else {
        text
    })
}

/// The last `max` bytes of `text`, from a character boundary.
fn tail(text: &str, max: usize) -> String {
    let mut start = text.len().saturating_sub(max);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_string()
}

/// `path` without the ` (deleted)` Linux adds to the running binary's name once an update has
/// replaced the file.
fn strip_deleted(path: &Path) -> PathBuf {
    path.to_str()
        .and_then(|p| p.strip_suffix(" (deleted)"))
        .map_or_else(|| path.to_path_buf(), PathBuf::from)
}

/// What to start after an update: the app or binary the installer put in place, else the
/// running one. On macOS that is the `.app` bundle. Looks only at which paths exist.
pub fn relaunch_path(
    current_exe: &Path,
    home: Option<&Path>,
    local_app_data: Option<&Path>,
) -> PathBuf {
    relaunch_path_in(
        Path::new("/Applications"),
        current_exe,
        home,
        local_app_data,
    )
}

/// The `.app` bundle `exe` is in, or itself.
fn own_copy(exe: PathBuf) -> PathBuf {
    let bundle = exe
        .ancestors()
        .find(|a| a.extension().is_some_and(|e| e == "app"));
    bundle.map(Path::to_path_buf).unwrap_or(exe)
}

/// [`relaunch_path`] with the system-wide macOS applications folder given, so tests don't depend
/// on what is installed on the machine they run on.
fn relaunch_path_in(
    system_apps: &Path,
    current_exe: &Path,
    home: Option<&Path>,
    local_app_data: Option<&Path>,
) -> PathBuf {
    let exe = strip_deleted(current_exe);
    if cfg!(target_os = "macos") {
        // Where the installer puts it first (the running bundle may be the one just replaced),
        // then the bundle this runs from.
        let installed = [
            Some(system_apps.join("Xade.app")),
            home.map(|h| h.join("Applications/Xade.app")),
        ];
        if let Some(bundle) = installed.into_iter().flatten().find(|b| b.exists()) {
            return bundle;
        }
        return own_copy(exe);
    }
    let installed = if cfg!(windows) {
        local_app_data.map(|d| d.join(r"Programs\Xade\xade.exe"))
    } else {
        home.map(|h| h.join(".local/share/xade/xade"))
    };
    installed.filter(|p| p.exists()).unwrap_or(exe)
}

/// Starts the freshly installed Xade Code, detached and once this process has exited (and saved what
/// it restores), or after a short timeout.
pub fn spawn_relaunch() -> Result<(), String> {
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    let home = dirs::home_dir();
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    start_after_exit(&relaunch_path(&current, home.as_deref(), local.as_deref()))
}

/// The same for the copy that is running, whatever else is installed.
pub fn spawn_same_copy() -> Result<(), String> {
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    start_after_exit(&own_copy(strip_deleted(&current)))
}

fn start_after_exit(target: &Path) -> Result<(), String> {
    let mut cmd = relaunch_command(target, std::process::id());
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(
        &mut cmd,
        0x0000_0200 | 0x0000_0008 | 0x0800_0000,
    );
    cmd.spawn().map(drop).map_err(|e| e.to_string())
}

#[cfg(unix)]
fn relaunch_command(target: &Path, pid: u32) -> std::process::Command {
    let mut cmd = std::process::Command::new("sh");
    // `open -n` starts a new instance of a bundle; a plain binary is run as it is.
    let launcher = if target.extension().is_some_and(|e| e == "app") {
        r#"exec open -n "$0""#
    } else {
        r#"exec "$0""#
    };
    cmd.arg("-c")
        .arg(format!(
            "i=0; while kill -0 \"$1\" 2>/dev/null && [ \"$i\" -lt 50 ]; do \
             sleep 0.2; i=$((i+1)); done; {launcher}"
        ))
        .arg(target)
        .arg(pid.to_string());
    cmd
}

#[cfg(windows)]
fn relaunch_command(target: &Path, pid: u32) -> std::process::Command {
    let quoted = target.display().to_string().replace('\'', "''");
    let mut cmd = std::process::Command::new("powershell");
    cmd.args(["-NoProfile", "-WindowStyle", "Hidden", "-Command"])
        .arg(format!(
            "Wait-Process -Id {pid} -Timeout 10 -ErrorAction SilentlyContinue; \
             Start-Process -FilePath '{quoted}'"
        ));
    cmd
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::io::Write;

    fn available(version: &str) -> UpdateStatus {
        UpdateStatus::Available(ReleaseInfo {
            version: version.into(),
            notes: Vec::new(),
            url: INSTALL_URL.into(),
        })
    }

    /// A release payload for `tag` carrying this platform's file, plus `extra` fields.
    fn payload(tag: &str, extra: &str) -> String {
        let asset = this_asset().unwrap();
        format!(r#"{{"tag_name":"{tag}","assets":[{{"name":"{asset}"}}]{extra}}}"#)
    }

    fn status(body: &str) -> Option<UpdateStatus> {
        extract_status(body, "0.10.0", this_asset())
    }

    #[test]
    fn a_newer_release_counts_only_with_this_platforms_file() {
        let intel = release_asset("macos", "x86_64");
        let arm_only = r#"{"tag_name":"v0.11.0","assets":[{"name":"Xade-macos-arm64.zip"}]}"#;
        let none = r#"{"tag_name":"v0.11.0","assets":[]}"#;
        for body in [arm_only, none, r#"{"tag_name":"v0.11.0"}"#] {
            assert_eq!(
                extract_status(body, "0.10.0", intel),
                Some(UpdateStatus::UpToDate),
                "{body}"
            );
        }
        assert_eq!(
            extract_status(arm_only, "0.10.0", release_asset("macos", "aarch64")),
            Some(available("0.11.0"))
        );
        // No build is published for this platform at all.
        assert_eq!(
            extract_status(arm_only, "0.10.0", release_asset("freebsd", "x86_64")),
            Some(UpdateStatus::UpToDate)
        );
    }

    #[test]
    fn the_installers_download_the_files_the_check_looks_for() {
        let sh = include_str!("../../../../scripts/install.sh");
        for (os, arch) in [("macos", "aarch64"), ("macos", "x86_64")] {
            assert!(sh.contains(release_asset(os, arch).unwrap()), "{os} {arch}");
        }
        assert!(sh.contains("Xade-linux-$arch.tar.gz"));
        // Updating replaces shell/bash atomically on Linux and installs the license and notices.
        assert!(sh.contains("shell/bash.new"));
        assert!(sh.contains("LICENSE") && sh.contains("THIRD_PARTY_NOTICES.md"));
        let ps1 = include_str!("../../../../scripts/install.ps1");
        assert!(ps1.contains(release_asset("windows", "x86_64").unwrap()));
        assert!(ps1.contains(r"Join-Path $tmp 'x\shell'"));
        assert!(ps1.contains("$shellTarget.old"));
        assert!(ps1.contains("THIRD_PARTY_NOTICES.md"));
    }

    #[test]
    fn parses_plain_and_ci_build_tags() {
        assert_eq!(parse_version("0.10.0"), Some((0, 10, 0)));
        assert_eq!(parse_version("v0.10.0-build.97"), Some((0, 10, 0)));
        assert_eq!(parse_version("V1.2.3+meta"), Some((1, 2, 3)));
        assert_eq!(parse_version("1.2"), None);
        assert_eq!(parse_version("1.2.3.4"), None);
        assert_eq!(parse_version("v1.2.x"), None);
    }

    #[test]
    fn compares_versions_strictly_newer_or_up_to_date() {
        assert_eq!(
            compare_version("v0.10.0-build.97", "0.10.0"),
            Some(UpdateStatus::UpToDate)
        );
        assert_eq!(
            compare_version("v0.9.9-build.99", "0.10.0"),
            Some(UpdateStatus::UpToDate)
        );
        assert_eq!(
            compare_version("v0.10.1-build.98", "0.10.0"),
            Some(available("0.10.1"))
        );
        assert_eq!(
            compare_version("v0.11.0-build.100", "0.10.0"),
            Some(available("0.11.0"))
        );
        assert_eq!(
            compare_version("v1.0.0", "0.10.0"),
            Some(available("1.0.0"))
        );
        assert_eq!(compare_version("not-a-version", "0.10.0"), None);
    }

    #[test]
    fn ignores_draft_prerelease_and_malformed_payloads() {
        let draft = r#"{"tag_name":"v9.0.0","draft":true,"prerelease":false}"#;
        let pre = r#"{"tag_name":"v9.0.0","draft":false,"prerelease":true}"#;
        let bad = r#"{"tag_name":"nightly"}"#;
        let same = payload("v0.10.0-build.97", r#","draft":false,"prerelease":false"#);
        let real = payload("v0.11.0-build.105", r#","draft":false,"prerelease":false"#);
        assert_eq!(status(draft), None);
        assert_eq!(status(pre), None);
        assert_eq!(status(bad), None);
        assert_eq!(status(&same), Some(UpdateStatus::UpToDate));
        assert_eq!(status(&real), Some(available("0.11.0")));
    }

    #[test]
    fn a_release_carries_its_notes_and_page() {
        let full = payload(
            "v0.11.0-build.105",
            r####","body":"  ### New ✨\n- a thing\n\n---\n\nAutomated build of abc.\n ",
            "html_url":"https://github.com/juliomatcom/xade-code/releases/tag/v0.11.0-build.105""####,
        );
        let Some(UpdateStatus::Available(release)) = status(&full) else {
            panic!("an update");
        };
        assert_eq!(release.version, "0.11.0");
        assert_eq!(release.notes.len(), 1);
        assert_eq!(release.notes[0].sections.len(), 1);
        assert_eq!(release.notes[0].sections[0].kind, changelog::Kind::New);
        assert_eq!(release.notes[0].sections[0].body, "- a thing");
        assert_eq!(
            release.url,
            "https://github.com/juliomatcom/xade-code/releases/tag/v0.11.0-build.105"
        );
        // No notes, an empty page or a foreign scheme: the defaults.
        for extra in [
            "",
            r##","body":null,"html_url":"""##,
            r#","html_url":"javascript:alert(1)""#,
        ] {
            let got = status(&payload("v0.11.0", extra));
            assert_eq!(got, Some(available("0.11.0")), "{extra}");
        }
    }

    #[test]
    fn relaunch_prefers_the_installed_copy_and_drops_the_deleted_suffix() {
        let dir = std::env::temp_dir().join(format!("xade-relaunch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let running = Path::new("/somewhere/xade (deleted)");
        assert_eq!(strip_deleted(running), Path::new("/somewhere/xade"));
        assert_eq!(strip_deleted(Path::new("/a/xade")), Path::new("/a/xade"));
        // Nothing installed where the installer puts it: the running binary, cleaned.
        let system = dir.join("system-apps");
        let got = relaunch_path_in(&system, running, Some(&dir), Some(&dir));
        assert_eq!(got, Path::new("/somewhere/xade"));
        #[cfg(target_os = "linux")]
        {
            let installed = dir.join(".local/share/xade/xade");
            std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
            std::fs::write(&installed, "").unwrap();
            assert_eq!(
                relaunch_path_in(&system, running, Some(&dir), None),
                installed
            );
        }
        #[cfg(target_os = "macos")]
        {
            let bundle = dir.join("Applications/Xade.app");
            std::fs::create_dir_all(&bundle).unwrap();
            assert_eq!(relaunch_path_in(&system, running, Some(&dir), None), bundle);
            let inside = bundle.join("Contents/MacOS/xade");
            assert_eq!(relaunch_path_in(&system, &inside, None, None), bundle);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn relaunch_prefers_the_installed_bundle_over_the_running_one() {
        let dir = std::env::temp_dir().join(format!("xade-relaunch-{}", uuid::Uuid::new_v4()));
        let installed = dir.join("Applications/Xade.app");
        std::fs::create_dir_all(&installed).unwrap();
        let running = Path::new("/Volumes/Xade/Xade.app/Contents/MacOS/xade");
        let system = dir.join("system-apps");
        assert_eq!(
            relaunch_path_in(&system, running, Some(&dir), None),
            installed
        );
        // The system-wide copy wins over the per-user one.
        let global = system.join("Xade.app");
        std::fs::create_dir_all(&global).unwrap();
        assert_eq!(relaunch_path_in(&system, running, Some(&dir), None), global);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn relaunch_waits_for_the_old_process_to_exit() {
        let cmd = relaunch_command(Path::new("/opt/xade"), 4242);
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[0], "-c");
        assert!(args[1].contains(r#"kill -0 "$1""#));
        assert!(args[1].ends_with(r#"exec "$0""#));
        assert_eq!(&args[2..], ["/opt/xade", "4242"]);
        let bundle = relaunch_command(Path::new("/Applications/Xade.app"), 7);
        let script = bundle
            .get_args()
            .nth(1)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(script.ends_with(r#"exec open -n "$0""#));
    }

    #[test]
    fn check_url_distinguishes_available_up_to_date_and_unknown() {
        let serve = |status: &str, body: String| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/releases/latest", listener.local_addr().unwrap());
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n",
                body.len()
            );
            std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req = [0; 1024];
                let _ = stream.read(&mut req);
                let _ = stream
                    .write_all(head.as_bytes())
                    .and_then(|()| stream.write_all(body.as_bytes()));
            });
            url
        };

        let newer = serve("200 OK", payload("v0.11.0-build.101", ""));
        assert_eq!(check_url(&newer, "0.10.0"), Some(available("0.11.0")));

        let same = serve("200 OK", payload("v0.10.0-build.97", ""));
        assert_eq!(check_url(&same, "0.10.0"), Some(UpdateStatus::UpToDate));

        let failing = serve("500 Internal Server Error", "oops".into());
        assert_eq!(check_url(&failing, "0.10.0"), None);
    }
}
