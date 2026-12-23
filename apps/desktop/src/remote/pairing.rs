//! Persists the paired phone across desktop restarts so closing Xade does not unpair it.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use xade_remote::{SavedPairing, SAVED_PAIRING_VERSION};

/// Pairings older than this are ignored on startup.
pub const MAX_AGE_SECS: i64 = 30 * 24 * 60 * 60;

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Reads the saved pairing, or `None` when absent, unreadable, stale or from another version.
pub fn load(path: &Path) -> Option<SavedPairing> {
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            tracing::warn!(error = %e, "remote: could not read saved pairing");
            return None;
        }
    };
    let saved: SavedPairing = match serde_json::from_slice(&data) {
        Ok(saved) => saved,
        Err(e) => {
            tracing::warn!(
                line = e.line(),
                column = e.column(),
                "remote: ignoring unreadable saved pairing"
            );
            return None;
        }
    };
    if saved.version != SAVED_PAIRING_VERSION {
        tracing::warn!(
            version = saved.version,
            "remote: ignoring saved pairing from another version"
        );
        return None;
    }
    if saved.is_expired(now_unix(), MAX_AGE_SECS) {
        tracing::warn!("remote: saved pairing expired");
        delete(path);
        return None;
    }
    Some(saved)
}

/// Writes the pairing atomically in the same folder, readable only by this user.
pub fn save(path: &Path, pairing: &SavedPairing) -> Result<(), String> {
    let data = serde_json::to_vec(pairing).map_err(|e| e.to_string())?;
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let temp = dir.join(format!(".remote_pairing.{}.tmp", uuid::Uuid::new_v4()));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let result = (|| -> std::io::Result<()> {
        let mut file = opts.open(&temp)?;
        file.write_all(&data)?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(|e| e.to_string())
}

/// Removes the saved pairing, ignoring one that is already absent.
pub fn delete(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!(error = %e, "remote: could not delete saved pairing"),
    }
}

pub(crate) fn file_in_dir(settings_path: &Path) -> PathBuf {
    settings_path.with_file_name("remote_pairing.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xade-pairing-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample() -> SavedPairing {
        SavedPairing {
            version: SAVED_PAIRING_VERSION,
            saved_at: now_unix(),
            cert_der: vec![1, 2, 3],
            key_der: vec![4, 5, 6],
            local_ufrag: "abcdefgh".into(),
            local_pwd: "0123456789abcdefghijkl".into(),
            udp_port: 4242,
            peer_answer: "packed-answer-secret".into(),
            current_token: "ab".repeat(16),
            previous_token: Some("cd".repeat(16)),
        }
    }

    #[test]
    fn save_and_load_round_trip_with_private_permissions() {
        let dir = temp_dir();
        let path = dir.join("remote_pairing.json");
        assert_eq!(load(&path), None);
        let original = sample();
        save(&path, &original).unwrap();
        assert_eq!(load(&path), Some(original.clone()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        save(&path, &original).unwrap();
        assert_eq!(load(&path), Some(original));
        delete(&path);
        assert_eq!(load(&path), None);
        delete(&path);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ignores_corrupt_wrong_version_and_expired_pairings() {
        let dir = temp_dir();
        let path = dir.join("remote_pairing.json");
        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(load(&path), None);
        assert!(path.exists(), "a corrupt file is left alone");

        let mut wrong = sample();
        wrong.version = SAVED_PAIRING_VERSION + 1;
        std::fs::write(&path, serde_json::to_vec(&wrong).unwrap()).unwrap();
        assert_eq!(load(&path), None);
        assert!(path.exists(), "a newer version's file is left alone");

        let mut expired = sample();
        expired.saved_at = now_unix() - MAX_AGE_SECS - 1;
        std::fs::write(&path, serde_json::to_vec(&expired).unwrap()).unwrap();
        assert_eq!(load(&path), None);
        assert!(
            !path.exists(),
            "an expired pairing holding a key is deleted"
        );

        let mut fresh = sample();
        fresh.saved_at = now_unix() - MAX_AGE_SECS + 60;
        std::fs::write(&path, serde_json::to_vec(&fresh).unwrap()).unwrap();
        assert_eq!(load(&path), Some(fresh));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn debug_redacts_secrets() {
        let text = format!("{:?}", sample());
        assert!(!text.contains(&"cd".repeat(16)));
        assert!(!text.contains("0123456789abcdefghijkl"));
        assert!(!text.contains("packed-answer-secret"));
        assert!(!text.contains("[4, 5, 6]"));
    }
}
