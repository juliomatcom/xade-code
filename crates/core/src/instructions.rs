//! Per-text instruction files in one private folder, for CLI providers that read instructions
//! from disk. Each text has its own `<hash>` subfolder holding just that text; the folder for
//! Antigravity is exposed with `--add-dir`, so never put private data there.

use std::path::PathBuf;

use crate::ProviderError;

/// The one private Xade folder for instruction files.
pub const DIR_NAME: &str = "xade-instructions";
/// The file OpenCode and Claude are pointed at.
pub const INSTRUCTIONS_FILE: &str = "instructions.md";
/// The file Antigravity reads from an added directory.
pub const ANTIGRAVITY_FILE: &str = "AGENTS.md";

fn text_dir(text: &str) -> Result<PathBuf, ProviderError> {
    let root = crate::proc::private_temp_dir(DIR_NAME).ok_or_else(|| {
        ProviderError::Spawn("could not create the Xade instructions folder".into())
    })?;
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    Ok(root.join(format!("{hash:016x}")))
}

/// Writes `text` to `file` in its per-text folder, skipping the write when the file already holds
/// exactly `text`, and returns the file's path.
pub fn write_file(file: &str, text: &str) -> Result<PathBuf, ProviderError> {
    let path = text_dir(text)?.join(file);
    if std::fs::read_to_string(&path).is_ok_and(|existing| existing == text) {
        return Ok(path);
    }
    crate::proc::write_private_file_atomic(&path, text).map_err(|e| {
        ProviderError::Spawn(format!("could not write the Xade instructions file: {e}"))
    })?;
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

    #[test]
    fn each_text_gets_its_own_private_folder_and_matching_content_is_not_rewritten() {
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
        std::thread::sleep(std::time::Duration::from_millis(20));
        let again = write_file(INSTRUCTIONS_FILE, "unit-test-text-a").unwrap();
        assert_eq!(again, a);
        let after = std::fs::metadata(&a).unwrap().modified().unwrap();
        assert_eq!(before, after, "matching content is not rewritten");
        let names: Vec<_> = std::fs::read_dir(a.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [std::ffi::OsString::from(INSTRUCTIONS_FILE)]);
    }
}
