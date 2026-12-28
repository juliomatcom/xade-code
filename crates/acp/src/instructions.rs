//! Private folder of per-text instruction files for CLI providers that read instructions from disk.
//! Antigravity's `--add-dir` exposes one text's folder, so never put private data there.

use std::path::PathBuf;

use xade_core::ProviderError;

pub use xade_core::instructions::{ANTIGRAVITY_FILE, DIR_NAME, INSTRUCTIONS_FILE};
/// The file OpenCode is pointed at through `instructions`.
pub const OPENCODE_FILE: &str = INSTRUCTIONS_FILE;

/// Writes `text` to `file` in its per-text folder and returns the path.
pub fn write_file(file: &str, text: &str) -> Result<PathBuf, ProviderError> {
    xade_core::instructions::write_file(file, text)
}

/// Writes `text` to `AGENTS.md` in its per-text folder and returns the folder.
pub fn write_agents_dir(text: &str) -> Result<PathBuf, ProviderError> {
    xade_core::instructions::write_agents_dir(text)
}
