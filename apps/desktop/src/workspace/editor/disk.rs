//! Reading, writing and watching files on disk.

use super::*;

/// One editor's file to compare with disk, copied off the UI thread.
pub struct DiskJob {
    pub id: EditorId,
    pub path: PathBuf,
    /// The mtime the editor last saw.
    pub known: Option<SystemTime>,
    pub image: bool,
    pub dirty: bool,
}

/// What a changed file turned into: text or pixels read, or just a flag for a dirty editor.
pub enum DiskChange {
    Text {
        text: Result<String, String>,
    },
    Image {
        pixels: Result<egui::ColorImage, String>,
    },
    ChangedWhileDirty,
}

/// Compares one file with its editor (blocking): `None` when the mtime is unchanged or unreadable,
/// else the new mtime and what to do. Dirty text is not read, only flagged.
pub fn check_disk(job: DiskJob) -> Option<(EditorId, SystemTime, DiskChange)> {
    let now = mtime(&job.path)?;
    if Some(now) == job.known {
        return None;
    }
    let change = if job.image {
        DiskChange::Image {
            pixels: read_image(&job.path),
        }
    } else if job.dirty {
        DiskChange::ChangedWhileDirty
    } else {
        DiskChange::Text {
            text: read_file(&job.path),
        }
    };
    Some((job.id, now, change))
}

pub enum SaveOutcome {
    Saved {
        path: PathBuf,
        /// The text written, when formatting changed it.
        formatted: Option<String>,
        /// Why the text could not be formatted; it was written as typed.
        format_error: Option<String>,
    },
    /// The save dialog was dismissed.
    Cancelled,
    Failed(String),
}

/// Formats the lines of a Markdown `text` that differ from the file at `path` (all of them when
/// there is none): `None` when nothing changes or it is not Markdown.
pub fn format_for_save(path: &Path, text: &str) -> Result<Option<String>, String> {
    if !xade_tools::is_markdown_path(path) {
        return Ok(None);
    }
    let before = match std::fs::read_to_string(path) {
        Ok(before) => before,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        // Without it the changed lines are unknown.
        Err(e) => return Err(e.to_string()),
    };
    let formatted =
        xade_tools::format_markdown_changes(&before, text).map_err(|e| e.to_string())?;
    Ok((formatted != text).then_some(formatted))
}

pub fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Reads a UTF-8 text file of at most `MAX_FILE_BYTES`.
pub fn read_file(path: &Path) -> Result<String, String> {
    let name = display_name(path);
    let meta = std::fs::metadata(path)
        .map_err(|e| (crate::i18n::t().workspace.editor_cannot_open)(&name, &e.to_string()))?;
    if meta.len() > MAX_FILE_BYTES {
        return Err((crate::i18n::t().workspace.editor_too_large)(
            &name,
            MAX_FILE_BYTES / (1024 * 1024),
        ));
    }
    std::fs::read_to_string(path)
        .map_err(|e| (crate::i18n::t().workspace.editor_cannot_open)(&name, &e.to_string()))
}

/// Decodes a raster image of at most `MAX_IMAGE_BYTES` into RGBA pixels (blocking).
pub fn read_image(path: &Path) -> Result<egui::ColorImage, String> {
    let name = display_name(path);
    let meta = std::fs::metadata(path)
        .map_err(|e| (crate::i18n::t().workspace.editor_cannot_open)(&name, &e.to_string()))?;
    if meta.len() > MAX_IMAGE_BYTES {
        let mb = MAX_IMAGE_BYTES / (1024 * 1024);
        return Err((crate::i18n::t().workspace.editor_too_large)(&name, mb));
    }
    let bytes = std::fs::read(path)
        .map_err(|e| (crate::i18n::t().workspace.editor_cannot_open)(&name, &e.to_string()))?;
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| (crate::i18n::t().workspace.editor_cannot_open)(&name, &e.to_string()))?;
    let rgba = reader
        .decode()
        .map_err(|e| (crate::i18n::t().workspace.editor_cannot_open)(&name, &e.to_string()))?
        .into_rgba8();
    let (w, h) = rgba.dimensions();
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        rgba.as_raw(),
    ))
}

/// Reads `path` as an image when its extension is a supported raster format, else as UTF-8 text.
pub fn read_entry(path: &Path) -> Result<FileContent, String> {
    if is_image_path(path) {
        read_image(path).map(FileContent::Image)
    } else {
        read_file(path).map(FileContent::Text)
    }
}

/// Result of checking whether a dropped file can be opened in an editor tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Openable {
    Yes,
    TooLarge(String),
    Folder,
    Unsupported,
}

/// Checks whether `path` can be opened in an editor tab: a regular file that is either a
/// supported raster image (within `MAX_IMAGE_BYTES`) or a UTF-8 text file (within
/// `MAX_FILE_BYTES`, sniffed in the first 8 KiB for NUL bytes and invalid UTF-8).
/// Oversized supported files return `TooLarge` and directories return `Folder` so drops can warn
/// instead of silently ignoring.
pub fn check_openable_file(path: &Path) -> Openable {
    let Ok(meta) = std::fs::metadata(path) else {
        return Openable::Unsupported;
    };
    if meta.is_dir() {
        return Openable::Folder;
    }
    if !meta.is_file() {
        return Openable::Unsupported;
    }
    if is_image_path(path) {
        return if meta.len() <= MAX_IMAGE_BYTES {
            Openable::Yes
        } else {
            let name = display_name(path);
            Openable::TooLarge((crate::i18n::t().workspace.editor_too_large)(
                &name,
                MAX_IMAGE_BYTES / (1024 * 1024),
            ))
        };
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        return Openable::Unsupported;
    };
    let mut buf = [0u8; 8192];
    let Ok(n) = std::io::Read::read(&mut file, &mut buf) else {
        return Openable::Unsupported;
    };
    let sample = &buf[..n];
    if sample.contains(&0) {
        return Openable::Unsupported;
    }
    let utf8_ok = match std::str::from_utf8(sample) {
        Ok(_) => true,
        // A multi-byte UTF-8 character split at the 8 KiB boundary has `error_len() == None`.
        Err(e) => e.error_len().is_none() && (n as u64) < meta.len(),
    };
    if !utf8_ok {
        return Openable::Unsupported;
    }
    if meta.len() > MAX_FILE_BYTES {
        let name = display_name(path);
        return Openable::TooLarge((crate::i18n::t().workspace.editor_too_large)(
            &name,
            MAX_FILE_BYTES / (1024 * 1024),
        ));
    }
    Openable::Yes
}

/// Whether `path` is a supported file type for an editor pane (including oversized ones, so
/// dropping them can show the size-limit warning).
pub fn is_openable_file(path: &Path) -> bool {
    !matches!(check_openable_file(path), Openable::Unsupported)
}

pub(super) fn display_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// Writes through a temp file in the same directory, then renames it over `path`. A symlink is
/// kept: the write goes to the file it points at.
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let target;
    let path = if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        target.as_path()
    } else {
        path
    };
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path.file_name().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no file name")
    })?;
    // Unique per call: two threads saving the same file must not share a temp file.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = dir.join(format!(
        ".{}.xade-{}-{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        if let Ok(meta) = std::fs::metadata(path) {
            if let Err(e) = std::fs::set_permissions(&tmp, meta.permissions()) {
                tracing::warn!(error = %e, "could not keep the file's permissions");
            }
        }
        std::fs::rename(&tmp, path)
    };
    let res = write();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn write_atomic_from_several_threads_never_fails() {
        let dir = std::env::temp_dir().join(format!("xade-disk-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| (0..20).for_each(|_| write_atomic(&path, "text").unwrap()));
            }
        });
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "text");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_atomic_keeps_a_symlink_and_updates_its_target() {
        let dir = std::env::temp_dir().join(format!("xade-disk-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("real")).unwrap();
        let target = dir.join("real/a.txt");
        std::fs::write(&target, "old").unwrap();
        let link = dir.join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        write_atomic(&link, "new").unwrap();

        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "new");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
