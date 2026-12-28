//! Files attached on the phone: saved piece by piece under the attachments folder, then handed
//! back as a `#path` mention for the phone to put in its message. The agent's CLI reads the file,
//! as with any attachment on the desktop.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use base64::Engine;
use xade_remote::HostMsg;

/// Largest file the phone may attach.
pub const MAX_UPLOAD_BYTES: u64 = 50 * 1024 * 1024;
/// Uploads in progress at once; a newer one past this drops the oldest.
const MAX_ACTIVE: usize = 4;
/// Longest kept file name, in chars.
const MAX_NAME: usize = 80;

struct Active {
    path: PathBuf,
    file: File,
    next: u32,
    total: u32,
    bytes: u64,
}

pub struct Uploads {
    dir: PathBuf,
    active: HashMap<String, Active>,
    order: Vec<String>,
}

impl Uploads {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            active: HashMap::new(),
            order: Vec::new(),
        }
    }

    /// One piece of an upload. Returns the reply once the last piece is written or on an error.
    pub fn piece(
        &mut self,
        upload_id: String,
        name: &str,
        index: u32,
        total: u32,
        data: &str,
    ) -> Option<HostMsg> {
        match self.write(&upload_id, name, index, total, data) {
            Ok(None) => None,
            Ok(Some(path)) => Some(HostMsg::Uploaded {
                mention: crate::chat::mention::token(&path.to_string_lossy()),
                upload_id,
            }),
            Err(error) => {
                self.discard(&upload_id);
                tracing::warn!(%upload_id, "remote: upload refused: {error}");
                Some(HostMsg::UploadFailed { upload_id, error })
            }
        }
    }

    fn write(
        &mut self,
        id: &str,
        name: &str,
        index: u32,
        total: u32,
        data: &str,
    ) -> Result<Option<PathBuf>, String> {
        if id.is_empty()
            || id.len() > 64
            || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err("bad upload id".into());
        }
        if total == 0 || index >= total {
            return Err("bad piece index".into());
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|_| "bad piece data".to_string())?;
        if index == 0 {
            self.discard(id);
            self.start(id, name, total)?;
        }
        let up = self
            .active
            .get_mut(id)
            .ok_or_else(|| "upload not started".to_string())?;
        if index != up.next || total != up.total {
            return Err("pieces out of order".into());
        }
        up.bytes += bytes.len() as u64;
        if up.bytes > MAX_UPLOAD_BYTES {
            return Err(format!(
                "file is over {} MB",
                MAX_UPLOAD_BYTES / (1024 * 1024)
            ));
        }
        up.file
            .write_all(&bytes)
            .map_err(|e| format!("could not save: {e}"))?;
        up.next += 1;
        if up.next < up.total {
            return Ok(None);
        }
        let done = self.active.remove(id).map(|u| u.path);
        self.order.retain(|o| o != id);
        Ok(done)
    }

    fn start(&mut self, id: &str, name: &str, total: u32) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("could not save: {e}"))?;
        crate::chat::attach::prune(&self.dir);
        let short: String = id.chars().filter(|c| *c != '-').take(8).collect();
        let path = self.dir.join(format!("{short}-{}", safe_name(name)));
        let file = File::create(&path).map_err(|e| format!("could not save: {e}"))?;
        if self.order.len() >= MAX_ACTIVE {
            let oldest = self.order.remove(0);
            self.discard(&oldest);
        }
        self.order.push(id.to_string());
        self.active.insert(
            id.to_string(),
            Active {
                path,
                file,
                next: 0,
                total,
                bytes: 0,
            },
        );
        Ok(())
    }

    /// Drops an upload and its partial file.
    fn discard(&mut self, id: &str) {
        self.order.retain(|o| o != id);
        if let Some(up) = self.active.remove(id) {
            drop(up.file);
            let _ = std::fs::remove_file(&up.path);
        }
    }

    /// Drops every unfinished upload (the link paused or changed; the phone starts over).
    pub fn clear(&mut self) {
        for id in std::mem::take(&mut self.order) {
            self.discard(&id);
        }
    }

    #[cfg(test)]
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

/// The file's own name, without folders or characters that would leave the attachments folder
/// or break the `#path` token, shortened to `MAX_NAME` chars.
fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '"' | ':' | '*' | '?' | '<' | '>' | '|'))
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.');
    let kept: String = if trimmed.chars().count() > MAX_NAME {
        // Keep the extension when shortening.
        let ext = Path::new(trimmed)
            .extension()
            .map(|e| e.to_string_lossy().chars().take(10).collect::<String>())
            .unwrap_or_default();
        let stem: String = trimmed
            .chars()
            .take(MAX_NAME - ext.chars().count() - 1)
            .collect();
        if ext.is_empty() {
            stem
        } else {
            format!("{stem}.{ext}")
        }
    } else {
        trimmed.to_string()
    };
    if kept.is_empty() {
        "file".into()
    } else {
        kept
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn b64(b: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(b)
    }

    fn uploads() -> Uploads {
        Uploads::new(std::env::temp_dir().join(format!("xade-up-{}", uuid::Uuid::new_v4())))
    }

    #[test]
    fn pieces_in_order_save_the_file_and_answer_its_mention() {
        let mut u = uploads();
        assert_eq!(u.piece("a1".into(), "photo.jpg", 0, 2, &b64(b"hel")), None);
        let Some(HostMsg::Uploaded { upload_id, mention }) =
            u.piece("a1".into(), "photo.jpg", 1, 2, &b64(b"lo"))
        else {
            panic!("expected Uploaded");
        };
        assert_eq!(upload_id, "a1");
        let path = mention.trim_start_matches('#').trim_matches('"');
        assert!(path.ends_with("-photo.jpg"), "{path}");
        assert!(Path::new(path).starts_with(u.dir()));
        assert_eq!(std::fs::read(path).unwrap(), b"hello");
        let _ = std::fs::remove_dir_all(u.dir());
    }

    #[test]
    fn a_name_with_spaces_is_quoted_and_folders_are_stripped() {
        let mut u = uploads();
        let Some(HostMsg::Uploaded { mention, .. }) =
            u.piece("b2".into(), "../../etc/my file.txt", 0, 1, &b64(b"x"))
        else {
            panic!("expected Uploaded");
        };
        assert!(
            mention.starts_with("#\"") && mention.ends_with("-my file.txt\""),
            "{mention}"
        );
        let path = mention.trim_start_matches('#').trim_matches('"');
        assert!(Path::new(path).starts_with(u.dir()), "{path}");
        let _ = std::fs::remove_dir_all(u.dir());
    }

    #[test]
    fn out_of_order_bad_data_and_bad_ids_fail_and_leave_no_file() {
        let mut u = uploads();
        assert_eq!(u.piece("c3".into(), "a.bin", 0, 3, &b64(b"1")), None);
        assert!(matches!(
            u.piece("c3".into(), "a.bin", 2, 3, &b64(b"3")),
            Some(HostMsg::UploadFailed { .. })
        ));
        assert_eq!(std::fs::read_dir(u.dir()).unwrap().count(), 0);
        assert!(matches!(
            u.piece("d4".into(), "a.bin", 0, 1, "not base64!"),
            Some(HostMsg::UploadFailed { .. })
        ));
        assert!(matches!(
            u.piece("../x".into(), "a.bin", 0, 1, &b64(b"1")),
            Some(HostMsg::UploadFailed { .. })
        ));
        assert!(matches!(
            u.piece("e5".into(), "a.bin", 1, 1, &b64(b"1")),
            Some(HostMsg::UploadFailed { .. })
        ));
        let _ = std::fs::remove_dir_all(u.dir());
    }

    #[test]
    fn clear_drops_unfinished_uploads_and_their_files() {
        let mut u = uploads();
        assert_eq!(u.piece("f6".into(), "a.bin", 0, 2, &b64(b"1")), None);
        u.clear();
        assert_eq!(std::fs::read_dir(u.dir()).unwrap().count(), 0);
        assert!(matches!(
            u.piece("f6".into(), "a.bin", 1, 2, &b64(b"2")),
            Some(HostMsg::UploadFailed { .. })
        ));
        let _ = std::fs::remove_dir_all(u.dir());
    }

    #[test]
    fn safe_names_stay_inside_and_keep_their_extension() {
        assert_eq!(safe_name("..\\evil\\..\\x.png"), "x.png");
        assert_eq!(safe_name("...hidden"), "hidden");
        assert_eq!(safe_name(""), "file");
        assert_eq!(safe_name("a\"b:c?.txt"), "abc.txt");
        let long = format!("{}.jpeg", "n".repeat(200));
        let s = safe_name(&long);
        assert!(s.chars().count() <= MAX_NAME && s.ends_with(".jpeg"), "{s}");
    }
}
