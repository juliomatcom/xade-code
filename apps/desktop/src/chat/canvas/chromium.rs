//! Direct Chromium binary discovery, private profiles and their lock-file sweep.

use std::fs::{File, OpenOptions, TryLockError};
#[cfg(any(target_os = "linux", test))]
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const PROFILES_DIR: &str = "xade-canvas-cdp";
/// The lock file inside each per-process profile directory.
const LOCK_FILE: &str = "lock";

#[cfg(target_os = "linux")]
const CANDIDATES: &[&str] = &[
    "/usr/lib/chromium/chromium",
    "/usr/lib64/chromium/chromium",
    "/usr/lib/chromium-browser/chromium-browser",
    "/opt/google/chrome/chrome",
    "/opt/brave.com/brave/brave",
    "/usr/lib/brave-bin/brave",
    "/opt/microsoft/msedge/msedge",
];

#[cfg(target_os = "macos")]
const CANDIDATES: &[&str] = &[
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
];

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const CANDIDATES: &[&str] = &[];

/// The Chromium binary to use, detected once off the UI thread. `None` on Windows and on
/// systems without a direct ELF/application binary.
pub(crate) fn binary() -> Option<PathBuf> {
    static BINARY: OnceLock<Option<PathBuf>> = OnceLock::new();
    BINARY.get_or_init(detect).clone()
}

fn detect() -> Option<PathBuf> {
    CANDIDATES.iter().find_map(|path| {
        let path = PathBuf::from(path);
        candidate_ok(&path).then_some(path)
    })
}

fn candidate_ok(path: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        is_elf_executable(path)
    }
    #[cfg(not(target_os = "linux"))]
    {
        path.is_file()
    }
}

/// Whether `path` is a regular file beginning with the ELF magic.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn is_elf_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).is_ok() && &magic == b"\x7fELF"
}

/// Flags for a headless, OS-sandboxed, network-default-deny Chromium. Never adds
/// `--no-sandbox`; Windows has no direct browser binary in Phase 3.
pub(crate) fn args(profile_dir: &Path) -> Vec<String> {
    let mut args: Vec<String> = [
        "--headless=new",
        "--remote-debugging-pipe",
        "--disable-extensions",
        "--disable-component-extensions-with-background-pages",
        "--password-store=basic",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-background-networking",
        "--disable-sync",
        "--proxy-server=http://127.0.0.1:9",
        "--proxy-bypass-list=<-loopback>",
        "--webrtc-ip-handling-policy=disable_non_proxied_udp",
        "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
        "--mute-audio",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    #[cfg(target_os = "linux")]
    args.push("--use-angle=gl".into());
    // `--password-store=basic` is Linux only: without this, macOS asks for a keychain.
    #[cfg(target_os = "macos")]
    args.push("--use-mock-keychain".into());
    args.push(format!("--user-data-dir={}", profile_dir.display()));
    args.push("about:blank".into());
    args
}

/// One private profile directory with an exclusive lock file held while Chromium runs.
pub(crate) struct Profile {
    dir: PathBuf,
    lock: File,
}

impl Profile {
    pub(crate) fn create() -> Result<Self, String> {
        let base = xade_runtime::private_temp_dir(PROFILES_DIR)
            .ok_or_else(|| crate::i18n::t().chat.canvas_not_private.to_string())?;
        Self::create_in(&base)
    }

    pub(crate) fn create_in(base: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(base).map_err(|e| e.to_string())?;
        sweep_dir(base);
        let dir = base.join(format!("{}-{}", std::process::id(), uuid::Uuid::new_v4()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = std::fs::DirBuilder::new();
            builder
                .mode(0o700)
                .create(&dir)
                .map_err(|e| e.to_string())?;
        }
        #[cfg(not(unix))]
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let lock_path = dir.join(LOCK_FILE);
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let lock = match options.open(&lock_path) {
            Ok(lock) => lock,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(format!("create profile lock: {e}"));
            }
        };
        if let Err(e) = lock.try_lock() {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(format!("lock profile: {e}"));
        }
        Ok(Self { dir, lock })
    }

    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    /// Drops the lock and removes the profile directory.
    pub(crate) fn remove(self) {
        let Self { dir, lock } = self;
        drop(lock);
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Removes stale profile directories under `base`; a directory whose lock file is still held
/// by a live instance is spared.
pub(crate) fn sweep_dir(base: &Path) {
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_dir() {
            continue;
        }
        let lock_path = path.join(LOCK_FILE);
        let Ok(file) = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
        else {
            continue;
        };
        match file.try_lock() {
            Ok(()) => {
                drop(file);
                if let Err(e) = std::fs::remove_dir_all(&path) {
                    tracing::warn!(error = %e, path = %path.display(), "could not remove stale canvas profile");
                }
            }
            Err(TryLockError::WouldBlock) => {}
            Err(_) => {}
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn elf_detection_requires_the_magic_and_a_regular_file() {
        let dir = std::env::temp_dir().join(format!("xade-elf-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let elf = dir.join("chromium");
        std::fs::write(&elf, b"\x7fELFrest").unwrap();
        assert!(is_elf_executable(&elf));
        let script = dir.join("wrapper");
        std::fs::write(&script, b"#!/bin/sh\n").unwrap();
        assert!(!is_elf_executable(&script));
        assert!(!is_elf_executable(&dir));
        assert!(!is_elf_executable(&dir.join("missing")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sweep_removes_stale_profiles_and_spares_a_locked_one() {
        let base = std::env::temp_dir().join(format!("xade-sweep-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let live = Profile::create_in(&base).unwrap();
        let stale = base.join("stale");
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(stale.join(LOCK_FILE), b"").unwrap();

        sweep_dir(&base);
        assert!(live.dir().exists(), "locked profile spared");
        assert!(!stale.exists(), "unlocked stale profile removed");
        let path = live.dir().to_path_buf();
        live.remove();
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
