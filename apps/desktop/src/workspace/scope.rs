//! Where Xade Code may look for files on its own: the session folder and the temp folders. Anything
//! else is never touched, so it raises no macOS privacy prompt.

use std::path::{Component, Path, PathBuf};

/// Whether Xade Code may check or read `path` for a session working in `cwd`, without a user
/// action asking for it. Never touches the disk.
pub fn may_read(path: &Path, cwd: &Path) -> bool {
    !path.components().any(|c| c == Component::ParentDir)
        && ((!cwd.as_os_str().is_empty() && path.starts_with(cwd))
            || temp_roots().iter().any(|t| path.starts_with(t))
            || agent_artifact_roots().iter().any(|r| path.starts_with(r)))
}

/// Whether `path` lies inside `cwd`: never touches the disk, and rejects `..` traversal.
pub fn in_workspace(path: &Path, cwd: &Path) -> bool {
    !cwd.as_os_str().is_empty()
        && !path.components().any(|c| c == Component::ParentDir)
        && path.starts_with(cwd)
}

/// The temp folders: pasted images (`<temp>/xade-attachments`) and agents' scratch files.
fn temp_roots() -> Vec<PathBuf> {
    let mut roots = vec![std::env::temp_dir()];
    if cfg!(unix) {
        roots.push("/tmp".into());
    }
    if cfg!(target_os = "macos") {
        // `/tmp` and `/var` are links into `/private`; paths arrive either way.
        roots.extend([
            "/private/tmp".into(),
            "/private/var/folders".into(),
            "/var/folders".into(),
        ]);
    }
    roots
}

/// Agent-managed artifact/scratch directories (never credentials or macOS TCC-protected folders).
fn agent_artifact_roots() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    vec![
        home.join(".gemini/antigravity-cli/brain"),
        home.join(".gemini/antigravity/brain"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_paths_inside_the_session_folder_are_in_the_workspace() {
        let w = Path::new("/w/proj");
        assert!(in_workspace(Path::new("/w/proj/a/b.rs"), w));
        assert!(in_workspace(Path::new("/w/proj"), w));
        assert!(!in_workspace(Path::new("/private/tmp/scratch/x.md"), w));
        assert!(!in_workspace(Path::new("/w/proj-other/x.rs"), w));
        assert!(!in_workspace(Path::new("/w/other/x.rs"), w));
        assert!(!in_workspace(Path::new("/w/proj/../other/x.rs"), w));
        assert!(!in_workspace(Path::new("/w/proj/a.rs"), Path::new("")));
    }

    #[test]
    fn only_the_session_folder_and_temp_are_readable() {
        let w = Path::new("/w");
        assert!(may_read(Path::new("/w/a/b.png"), w));
        assert!(may_read(
            &std::env::temp_dir().join("xade-attachments/p.png"),
            w
        ));
        assert!(!may_read(Path::new("/w/../Users/me/Downloads/x"), w));
        assert!(!may_read(Path::new("/Users/me/Downloads/x"), w));
        assert!(!may_read(Path::new("/Users/me/Projects/other/x"), w));
        // An empty session folder is not the whole disk; temp and agent folders stay readable.
        assert!(!may_read(Path::new("/w/a/b.png"), Path::new("")));
        assert!(may_read(
            &std::env::temp_dir().join("xade-attachments/p.png"),
            Path::new("")
        ));
        if let Some(home) = dirs::home_dir() {
            assert!(may_read(
                &home.join(".gemini/antigravity-cli/brain/conv-1/scratch/shot.png"),
                w
            ));
            assert!(may_read(
                &home.join(".gemini/antigravity/brain/conv-1/shot.png"),
                w
            ));
            assert!(!may_read(&home.join(".gemini/oauth_creds.json"), w));
        }
    }
}
