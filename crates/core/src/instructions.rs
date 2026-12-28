//! Per-text instruction files in one private root (`0700` folders, `0600` files), for CLI
//! providers that read instructions from disk. Each text has its own `<hash>` folder holding
//! just that text; these files can hold memory. The folder for Antigravity is exposed with
//! `--add-dir`.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::ProviderError;

/// The one private Xade folder for instruction files.
pub const DIR_NAME: &str = "xade-instructions";
/// The file OpenCode and Claude are pointed at.
pub const INSTRUCTIONS_FILE: &str = "instructions.md";
/// The file Antigravity reads from an added directory.
pub const ANTIGRAVITY_FILE: &str = "AGENTS.md";

thread_local! {
    /// Test-only override for the instruction root on this thread.
    static ROOT_OVERRIDE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// Runs `f` with `root` as the instruction folder root on this thread, restoring the previous
/// root afterwards (used by tests to keep instruction files inside their own temporary folder).
pub fn with_root<R>(root: impl AsRef<Path>, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<PathBuf>);
    impl Drop for Restore {
        fn drop(&mut self) {
            ROOT_OVERRIDE.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let root = root.as_ref().to_path_buf();
    let old = ROOT_OVERRIDE.with(|slot| slot.borrow_mut().replace(root));
    let _restore = Restore(old);
    f()
}

fn root_dir() -> Result<PathBuf, ProviderError> {
    if let Some(root) = ROOT_OVERRIDE.with(|slot| slot.borrow().clone()) {
        return Ok(root);
    }
    crate::proc::private_temp_dir(DIR_NAME)
        .ok_or_else(|| ProviderError::Spawn("could not create the Xade instructions folder".into()))
}

fn text_dir(text: &str) -> Result<PathBuf, ProviderError> {
    let root = root_dir()?;
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    Ok(root.join(format!("{hash:016x}")))
}

/// Entries older than this are deleted at app start.
const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Deletes entries in the instruction root older than 30 days. Called once at app start, off the
/// UI thread; logs failures and never blocks or fails startup. Symlinks are never followed.
pub fn cleanup_old() {
    let root = match root_dir() {
        Ok(root) => root,
        Err(e) => {
            tracing::warn!(error = %e, "could not open the instructions root for cleanup");
            return;
        }
    };
    let entries = match std::fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            tracing::warn!(path = %root.display(), error = %e, "could not read the instructions root");
            return;
        }
    };
    let now = SystemTime::now();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                tracing::warn!(error = %e, "could not read an instructions entry");
                continue;
            }
        };
        remove_if_old(&entry.path(), now);
    }
}

fn remove_if_old(path: &Path, now: SystemTime) {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "could not inspect an instructions entry");
            return;
        }
    };
    let modified = match meta.modified() {
        Ok(modified) => modified,
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "could not read an instructions entry's age");
            return;
        }
    };
    if now.duration_since(modified).is_ok_and(|age| age > MAX_AGE) {
        let result = if meta.file_type().is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        };
        if let Err(e) = result {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(path = %path.display(), error = %e, "could not remove an old instructions entry");
            }
        }
    }
}

/// Sets a path's modified time. Best effort for refreshing a text folder's age.
fn set_mtime(path: &Path, time: SystemTime) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::File::open(path)?.set_modified(time)
    }
    #[cfg(windows)]
    {
        set_mtime_windows(path, time)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, time);
        Ok(())
    }
}

#[cfg(windows)]
fn set_mtime_windows(path: &Path, time: SystemTime) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, SetFileTime, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, OPEN_EXISTING,
    };
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `wide` is NUL-terminated and outlives the call; null attributes and template.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_WRITE_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    let since = time
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let ticks = (since.as_secs().saturating_add(11_644_473_600)) * 10_000_000
        + u64::from(since.subsec_nanos()) / 100;
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    // SAFETY: the handle is valid; only the write time is changed.
    let ok = unsafe { SetFileTime(handle, std::ptr::null(), std::ptr::null(), &ft) };
    let error = (ok == 0).then(std::io::Error::last_os_error);
    // SAFETY: the handle came from CreateFileW above.
    unsafe { CloseHandle(handle) };
    error.map_or(Ok(()), Err)
}

/// Writes `text` to `file` in its per-text folder, skipping the write when the file already holds
/// exactly `text`, refreshes the folder's age, and returns the file's path.
pub fn write_file(file: &str, text: &str) -> Result<PathBuf, ProviderError> {
    let dir = text_dir(text)?;
    let path = dir.join(file);
    if !std::fs::read_to_string(&path).is_ok_and(|existing| existing == text) {
        crate::proc::write_private_file_atomic(&path, text).map_err(|e| {
            ProviderError::Spawn(format!("could not write the Xade instructions file: {e}"))
        })?;
    }
    // A reused folder must stay young; a failed age refresh never makes delivery fail.
    let _ = set_mtime(&dir, SystemTime::now());
    Ok(path)
}

/// Writes `text` to `AGENTS.md` in its per-text folder and returns the folder.
pub fn write_agents_dir(text: &str) -> Result<PathBuf, ProviderError> {
    let path = write_file(ANTIGRAVITY_FILE, text)?;
    Ok(path.parent().map(PathBuf::from).unwrap_or_default())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("xade-instr-test-{}", uuid::Uuid::new_v4())))
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn old_time() -> SystemTime {
        SystemTime::now() - Duration::from_secs(31 * 24 * 60 * 60)
    }

    #[test]
    fn with_root_keeps_files_in_its_own_folder_and_restores_the_previous_root() {
        let root = TempRoot::new();
        let path = with_root(&root.0, || {
            write_file(INSTRUCTIONS_FILE, "override-test").unwrap()
        });
        assert_eq!(
            path,
            root.0
                .join(path.parent().unwrap().file_name().unwrap())
                .join(INSTRUCTIONS_FILE)
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "override-test");
        assert!(path.starts_with(&root.0));
    }

    #[test]
    fn each_text_gets_its_own_private_folder_and_matching_content_is_not_rewritten() {
        let root = TempRoot::new();
        with_root(&root.0, || {
            let a = write_file(INSTRUCTIONS_FILE, "unit-test-text-a").unwrap();
            let b = write_file(INSTRUCTIONS_FILE, "unit-test-text-b").unwrap();
            assert_ne!(a.parent(), b.parent());
            assert_eq!(
                a.file_name().and_then(|n| n.to_str()),
                Some(INSTRUCTIONS_FILE)
            );
            assert_eq!(std::fs::read_to_string(&a).unwrap(), "unit-test-text-a");
            assert_eq!(std::fs::read_to_string(&b).unwrap(), "unit-test-text-b");

            let before = std::fs::metadata(&a).unwrap().modified().unwrap();
            std::thread::sleep(Duration::from_millis(20));
            let again = write_file(INSTRUCTIONS_FILE, "unit-test-text-a").unwrap();
            assert_eq!(again, a);
            let after = std::fs::metadata(&a).unwrap().modified().unwrap();
            assert_eq!(before, after, "matching content is not rewritten");
            let names: Vec<_> = std::fs::read_dir(a.parent().unwrap())
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert_eq!(names, [OsString::from(INSTRUCTIONS_FILE)]);
            assert!(a.starts_with(&root.0) && b.starts_with(&root.0));
        });
    }

    #[test]
    fn cleanup_removes_old_folders_and_keeps_fresh_ones() {
        let root = TempRoot::new();
        with_root(&root.0, || {
            let old_path = write_file(INSTRUCTIONS_FILE, "old-folder").unwrap();
            let fresh_path = write_file(INSTRUCTIONS_FILE, "fresh-folder").unwrap();
            let old_dir = old_path.parent().unwrap().to_path_buf();
            set_mtime(&old_dir, old_time()).unwrap();

            cleanup_old();

            assert!(!old_dir.exists(), "an old text folder is deleted");
            assert!(fresh_path.exists(), "a fresh text folder stays");
            assert_eq!(
                std::fs::read_to_string(&fresh_path).unwrap(),
                "fresh-folder"
            );
        });
    }

    #[test]
    fn reusing_an_old_folder_refreshes_its_age_and_survives_cleanup() {
        let root = TempRoot::new();
        with_root(&root.0, || {
            let path = write_file(INSTRUCTIONS_FILE, "reused-text").unwrap();
            let dir = path.parent().unwrap().to_path_buf();
            set_mtime(&dir, old_time()).unwrap();

            // Unchanged content skips the write but still refreshes the folder's age.
            let again = write_file(INSTRUCTIONS_FILE, "reused-text").unwrap();
            assert_eq!(again, path);
            cleanup_old();

            assert!(path.exists(), "a reused old folder is kept");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "reused-text");
        });
    }

    #[test]
    fn cleanup_tolerates_a_missing_root() {
        let root = TempRoot::new();
        assert!(!root.0.exists());
        with_root(&root.0, cleanup_old);
        assert!(!root.0.exists());
    }

    #[test]
    fn a_file_deleted_between_cleanup_and_spawn_is_recreated() {
        let root = TempRoot::new();
        with_root(&root.0, || {
            let path = write_file(INSTRUCTIONS_FILE, "recreated-text").unwrap();
            let dir = path.parent().unwrap().to_path_buf();
            set_mtime(&dir, old_time()).unwrap();
            cleanup_old();
            assert!(!dir.exists());

            let again = write_file(INSTRUCTIONS_FILE, "recreated-text").unwrap();
            assert_eq!(again, path);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "recreated-text");
        });
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_removes_an_old_symlink_without_touching_its_target() {
        use std::os::unix::ffi::OsStrExt;

        let root = TempRoot::new();
        let target = TempRoot::new();
        std::fs::create_dir_all(&target.0).unwrap();
        let target_file = target.0.join("keep.md");
        std::fs::write(&target_file, "outside text").unwrap();
        std::fs::create_dir_all(&root.0).unwrap();
        let link = root.0.join("old-link");
        std::os::unix::fs::symlink(&target.0, &link).unwrap();
        let old = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .saturating_sub(31 * 24 * 60 * 60) as libc::time_t;
        let times = [libc::timespec {
            tv_sec: old,
            tv_nsec: 0,
        }; 2];
        let c_path = std::ffi::CString::new(link.as_os_str().as_bytes()).unwrap();
        // SAFETY: valid NUL-terminated path and two timespecs; AT_SYMLINK_NOFOLLOW touches the link only.
        let rc = unsafe {
            libc::utimensat(
                libc::AT_FDCWD,
                c_path.as_ptr(),
                times.as_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        assert_eq!(
            rc,
            0,
            "set symlink age: {}",
            std::io::Error::last_os_error()
        );

        with_root(&root.0, cleanup_old);

        assert!(!link.exists(), "the old symlink itself is removed");
        assert_eq!(
            std::fs::read_to_string(&target_file).unwrap(),
            "outside text"
        );
        assert_eq!(
            std::fs::read_dir(&target.0).unwrap().count(),
            1,
            "nothing outside the root is touched"
        );
    }
}
