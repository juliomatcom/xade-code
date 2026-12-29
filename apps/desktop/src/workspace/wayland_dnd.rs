//! Drag-and-drop from other apps on Wayland, where winit reports no file drops.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use egui::Pos2;

/// Parses a `text/uri-list` payload into local file paths.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn parse_uri_list(bytes: &[u8]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for raw in bytes.split(|&b| b == b'\n') {
        let mut line = raw;
        while let [first, rest @ ..] = line {
            if matches!(first, b' ' | b'\t' | b'\r') {
                line = rest;
            } else {
                break;
            }
        }
        while let [rest @ .., last] = line {
            if matches!(last, b' ' | b'\t' | b'\r') {
                line = rest;
            } else {
                break;
            }
        }
        if line.is_empty() || line[0] == b'#' {
            continue;
        }
        let encoded = if let Some(rest) = line.strip_prefix(&b"file:///"[..]) {
            let mut out = Vec::with_capacity(rest.len() + 1);
            out.push(b'/');
            out.extend_from_slice(rest);
            out
        } else if let Some(rest) = line.strip_prefix(&b"file://localhost/"[..]) {
            let mut out = Vec::with_capacity(rest.len() + 1);
            out.push(b'/');
            out.extend_from_slice(rest);
            out
        } else {
            continue;
        };
        paths.push(bytes_to_path(percent_decode(&encoded)));
    }
    paths
}

#[cfg(any(target_os = "linux", test))]
fn percent_decode(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

#[cfg(any(target_os = "linux", test))]
fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(all(unix, any(target_os = "linux", test)))]
fn bytes_to_path(bytes: Vec<u8>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(std::ffi::OsString::from_vec(bytes))
}

#[cfg(all(not(unix), test))]
fn bytes_to_path(bytes: Vec<u8>) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(&bytes).into_owned())
}

/// The drag state the Wayland callback shares with the app.
#[derive(Default)]
pub(crate) struct WaylandDndState {
    pub(crate) hover: Option<Pos2>,
    pub(crate) drops: Vec<(Pos2, Vec<PathBuf>)>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

/// The current Wayland drag pointer, if any.
pub(crate) fn hover(state: &Option<Arc<Mutex<WaylandDndState>>>) -> Option<Pos2> {
    let state = state.as_ref()?;
    lock(state).hover
}

/// Takes the pending Wayland drops.
pub(crate) fn take_drops(state: &Option<Arc<Mutex<WaylandDndState>>>) -> Vec<(Pos2, Vec<PathBuf>)> {
    let Some(state) = state.as_ref() else {
        return Vec::new();
    };
    let mut guard = lock(state);
    std::mem::take(&mut guard.drops)
}

/// Installs the Wayland drag-and-drop callback for `main_surface` and returns its state.
#[cfg(target_os = "linux")]
pub(crate) fn install(main_surface: usize, ctx: egui::Context) -> Arc<Mutex<WaylandDndState>> {
    use smithay_clipboard::DndEvent;

    let shared = Arc::new(Mutex::new(WaylandDndState {
        hover: None,
        drops: Vec::new(),
    }));
    let state = Arc::clone(&shared);
    let callback: Arc<dyn Fn(DndEvent) + Send + Sync> = Arc::new(move |event| match event {
        DndEvent::Hover { surface, x, y } if surface == main_surface => {
            let mut state = lock(&state);
            state.hover = Some(Pos2::new(x as f32, y as f32));
            tracing::debug!(
                event = "hover",
                surface,
                x,
                y,
                hover = ?state.hover,
                "wayland dnd"
            );
            drop(state);
            ctx.request_repaint();
        }
        DndEvent::Leave { surface } if surface == main_surface => {
            let mut state = lock(&state);
            state.hover = None;
            tracing::debug!(event = "leave", surface, hover = ?state.hover, "wayland dnd");
            drop(state);
            ctx.request_repaint();
        }
        DndEvent::Drop {
            surface,
            x,
            y,
            uri_list,
        } if surface == main_surface => {
            let paths = parse_uri_list(&uri_list);
            let pos = Pos2::new(x as f32, y as f32);
            let mut state = lock(&state);
            tracing::debug!(
                event = "drop",
                surface,
                x,
                y,
                pending = state.drops.len(),
                paths = ?paths,
                "wayland dnd"
            );
            if !paths.is_empty() {
                state.drops.push((pos, paths));
            }
            drop(state);
            ctx.request_repaint();
        }
        _ => {}
    });
    smithay_clipboard::set_dnd_callback(Some(callback));
    shared
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_crlf_and_lf_and_skips_comments_and_blanks() {
        let list = b"# comment\r\nfile:///tmp/a%20b.txt\r\n\r\nfile:///tmp/c.txt\n# another\n";
        assert_eq!(
            parse_uri_list(list),
            vec![PathBuf::from("/tmp/a b.txt"), PathBuf::from("/tmp/c.txt")]
        );
    }

    #[test]
    fn accepts_localhost_authority_and_multiple_files() {
        let list = b"file://localhost/tmp/one.txt\nfile://localhost/tmp/two.txt";
        assert_eq!(
            parse_uri_list(list),
            vec![PathBuf::from("/tmp/one.txt"), PathBuf::from("/tmp/two.txt")]
        );
    }

    #[test]
    fn ignores_non_file_and_remote_uris() {
        let list = b"http://example.com/a\nhttps://example.com/b\nfile://otherhost/tmp/c\nfile:///tmp/keep\n";
        assert_eq!(parse_uri_list(list), vec![PathBuf::from("/tmp/keep")]);
    }

    #[test]
    fn percent_decodes_multibyte_bytes() {
        let list = b"file:///tmp/%E2%9C%93.txt\n";
        assert_eq!(
            parse_uri_list(list),
            vec![PathBuf::from("/tmp/\u{2713}.txt")]
        );
    }

    #[cfg(unix)]
    #[test]
    fn percent_decodes_non_utf8_bytes() {
        use std::os::unix::ffi::OsStringExt;
        let list = b"file:///tmp/bad%FFname\n";
        let expected = PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/bad\xffname".to_vec()));
        assert_eq!(parse_uri_list(list), vec![expected]);
    }

    #[test]
    fn keeps_malformed_percent_escapes_literally() {
        let list = b"file:///tmp/a%zzb%2\n";
        assert_eq!(parse_uri_list(list), vec![PathBuf::from("/tmp/a%zzb%2")]);
    }
}
