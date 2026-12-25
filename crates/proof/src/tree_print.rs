//! A stable print of the working tree: what a passing check proved, surviving a restart.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::time::timeout;
use xade_core::proc::LeadGroup;

use crate::staleness::is_lockfile;

const TIMEOUT: Duration = Duration::from_secs(2);

/// The 16-byte hashes of the workspace's non-lockfiles and lockfiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreePrint {
    pub files: [u8; 16],
    pub locks: [u8; 16],
}

impl TreePrint {
    pub fn to_text(self) -> String {
        let mut out = String::with_capacity(33);
        push_hex(&mut out, &self.files);
        out.push(':');
        push_hex(&mut out, &self.locks);
        out
    }

    pub fn parse(text: &str) -> Option<Self> {
        let (files, locks) = text.split_once(':')?;
        Some(Self {
            files: parse_hex(files)?,
            locks: parse_hex(locks)?,
        })
    }
}

/// Why no print could be taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrintError {
    TimedOut,
    Unsupported,
}

/// Prints the working tree of `dir`; every git command runs scoped to `dir`, never writing the
/// real index.
pub async fn tree_print(dir: &Path) -> Result<TreePrint, PrintError> {
    match timeout(TIMEOUT, tree_print_inner(dir)).await {
        Ok(result) => result,
        Err(_) => Err(PrintError::TimedOut),
    }
}

async fn tree_print_inner(dir: &Path) -> Result<TreePrint, PrintError> {
    // Step 1: copy the real index into a temporary folder; its entries stay untouched.
    let out = git_output(dir, &["rev-parse", "--git-path", "index"], None).await?;
    let raw = String::from_utf8_lossy(&out);
    let raw = raw.trim_end_matches(['\r', '\n']);
    if raw.is_empty() {
        return Err(PrintError::Unsupported);
    }
    let index = PathBuf::from(raw);
    let real_index = if index.is_absolute() {
        index
    } else {
        dir.join(index)
    };
    let index_mtime = match std::fs::metadata(&real_index) {
        Ok(meta) => Some(meta.modified().map_err(|_| PrintError::Unsupported)?),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(_) => return Err(PrintError::Unsupported),
    };
    let temp = tempfile::tempdir().map_err(|_| PrintError::Unsupported)?;
    let index_copy = temp.path().join("index");
    if let Some(mtime) = index_mtime {
        std::fs::copy(&real_index, &index_copy).map_err(|_| PrintError::Unsupported)?;
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&index_copy)
            .map_err(|_| PrintError::Unsupported)?;
        file.set_modified(mtime)
            .map_err(|_| PrintError::Unsupported)?;
    }

    // Step 2: modified, untracked and deleted paths; a nested repo is unsupported.
    let changed = git_output(
        dir,
        &["ls-files", "-m", "-o", "-d", "--exclude-standard", "-z"],
        Some(&index_copy),
    )
    .await?;
    if changed
        .split_inclusive(|&b| b == 0)
        .any(|entry| entry.strip_suffix(&[0]).unwrap_or(entry).ends_with(b"/"))
    {
        return Err(PrintError::Unsupported);
    }

    // Step 3: fold them into the copied index with no real writes.
    let mut cmd = git_cmd(
        dir,
        &[
            "-c",
            "filter.lfs.clean=",
            "-c",
            "filter.lfs.process=",
            "-c",
            "filter.lfs.required=false",
            "update-index",
            "--info-only",
            "--add",
            "--remove",
            "-z",
            "--stdin",
        ],
    );
    cmd.env("GIT_INDEX_FILE", &index_copy)
        .stdin(Stdio::piped())
        .stdout(Stdio::null());
    let mut child = cmd.spawn().map_err(|_| PrintError::Unsupported)?;
    let mut stdin = child.stdin.take().ok_or(PrintError::Unsupported)?;
    stdin
        .write_all(&changed)
        .await
        .map_err(|_| PrintError::Unsupported)?;
    drop(stdin);
    let status = child.wait().await.map_err(|_| PrintError::Unsupported)?;
    if !status.success() {
        return Err(PrintError::Unsupported);
    }

    // Step 4: hash the staged entries, lockfiles apart.
    let entries = git_output(dir, &["ls-files", "-s", "-z"], Some(&index_copy)).await?;
    let mut files = Sha256::new();
    let mut locks = Sha256::new();
    for entry in entries.split_inclusive(|&b| b == 0) {
        let raw = entry.strip_suffix(&[0]).unwrap_or(entry);
        let mode = raw.split(|&b| b == b' ').next().unwrap_or_default();
        if mode == b"160000" {
            return Err(PrintError::Unsupported);
        }
        let path = raw
            .iter()
            .position(|&b| b == b'\t')
            .map_or(&raw[raw.len()..], |i| &raw[i + 1..]);
        let path = PathBuf::from(String::from_utf8_lossy(path).into_owned());
        if is_lockfile(&path) {
            locks.update(entry);
        } else {
            files.update(entry);
        }
    }
    Ok(TreePrint {
        files: cut(files.finalize()),
        locks: cut(locks.finalize()),
    })
}

fn git_cmd(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(["-c", "core.quotepath=false"])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .no_window();
    cmd
}

async fn git_output(
    dir: &Path,
    args: &[&str],
    index: Option<&Path>,
) -> Result<Vec<u8>, PrintError> {
    let mut cmd = git_cmd(dir, args);
    if let Some(index) = index {
        cmd.env("GIT_INDEX_FILE", index);
    }
    let out = cmd.output().await.map_err(|_| PrintError::Unsupported)?;
    if !out.status.success() {
        return Err(PrintError::Unsupported);
    }
    Ok(out.stdout)
}

fn cut(digest: impl AsRef<[u8]>) -> [u8; 16] {
    let digest = digest.as_ref();
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    out
}

fn push_hex(out: &mut String, bytes: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
}

fn parse_hex(text: &str) -> Option<[u8; 16]> {
    let bytes = text.as_bytes();
    if bytes.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, byte) in out.iter_mut().enumerate() {
        let hi = hex_digit(bytes[i * 2])?;
        let lo = hex_digit(bytes[i * 2 + 1])?;
        *byte = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
