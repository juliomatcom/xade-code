//! Off-thread low-memory readings for live canvas tabs.

#[cfg(any(target_os = "linux", test))]
use std::collections::{HashMap, VecDeque};
#[cfg(any(target_os = "linux", test))]
use std::path::Path;

/// Below this much available memory, live canvas cards show the amber warning.
pub(crate) const LOW_MEMORY_MB: u64 = 1536;
#[cfg(target_os = "linux")]
const PROC: &str = "/proc";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MemoryReading {
    pub(crate) available_mb: u64,
    /// Sum of the Chromium process tree's PSS; `None` when any part is unreadable.
    pub(crate) browser_mb: Option<u64>,
}

impl MemoryReading {
    pub(crate) fn is_low(self) -> bool {
        is_low_memory(self.available_mb)
    }
}

pub(crate) fn is_low_memory(available_mb: u64) -> bool {
    available_mb < LOW_MEMORY_MB
}

/// Reads `/proc/meminfo` and, when `browser_pid` is set, the Chromium process tree's PSS.
pub(crate) fn read(browser_pid: Option<u32>) -> Option<MemoryReading> {
    #[cfg(target_os = "linux")]
    {
        let meminfo = std::fs::read_to_string(Path::new(PROC).join("meminfo")).ok()?;
        let available_mb = parse_meminfo_available_mb(&meminfo)?;
        let browser_mb = browser_pid.and_then(|pid| process_tree_pss_mb(pid, Path::new(PROC)));
        Some(MemoryReading {
            available_mb,
            browser_mb,
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = browser_pid;
        None
    }
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn parse_meminfo_available_mb(text: &str) -> Option<u64> {
    let line = text
        .lines()
        .find(|line| line.starts_with("MemAvailable:"))?;
    let kb = parse_kb_field(line)?;
    Some(kb / 1024)
}

#[cfg(any(target_os = "linux", test))]
fn parse_kb_field(line: &str) -> Option<u64> {
    let rest = line.split_once(':')?.1.trim();
    let value = rest.split_whitespace().next()?;
    value.parse::<u64>().ok()
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn parse_smaps_rollup_pss_kb(text: &str) -> Option<u64> {
    let line = text.lines().find(|line| line.starts_with("Pss:"))?;
    parse_kb_field(line)
}

/// Sum of PSS over the process tree rooted at `root`; `None` if any tree member's
/// `smaps_rollup` is unreadable or malformed.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn process_tree_pss_mb(root: u32, proc_root: &Path) -> Option<u64> {
    let tree = process_tree(root, proc_root)?;
    let mut kb = 0u64;
    for pid in tree {
        let text =
            std::fs::read_to_string(proc_root.join(pid.to_string()).join("smaps_rollup")).ok()?;
        kb = kb.saturating_add(parse_smaps_rollup_pss_kb(&text)?);
    }
    Some(kb / 1024)
}

#[cfg(any(target_os = "linux", test))]
fn process_tree(root: u32, proc_root: &Path) -> Option<Vec<u32>> {
    let entries = std::fs::read_dir(proc_root).ok()?;
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut has_root = false;
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == root {
            has_root = true;
        }
        let stat = std::fs::read_to_string(entry.path().join("stat")).ok();
        let Some(ppid) = stat.as_deref().and_then(parse_ppid) else {
            continue;
        };
        children.entry(ppid).or_default().push(pid);
    }
    if !has_root {
        return None;
    }
    let mut out = Vec::new();
    let mut queue = VecDeque::from([root]);
    while let Some(pid) = queue.pop_front() {
        out.push(pid);
        if let Some(kids) = children.get(&pid) {
            queue.extend(kids.iter().copied());
        }
    }
    Some(out)
}

#[cfg(any(target_os = "linux", test))]
fn parse_ppid(stat: &str) -> Option<u32> {
    let close = stat.rfind(')')?;
    let mut fields = stat[close + 1..].split_whitespace();
    fields.next()?; // state
    fields.next()?.parse().ok()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn temp_proc() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("xade-proc-{}", uuid::Uuid::new_v4()))
    }

    fn make_proc(root: &Path, pid: u32, ppid: u32, pss: Option<&str>) {
        let dir = root.join(pid.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("stat"),
            format!("{pid} (chromium) S {ppid} 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n"),
        )
        .unwrap();
        if let Some(pss) = pss {
            std::fs::write(dir.join("smaps_rollup"), format!("Rss: 100 kB\n{pss}\n")).unwrap();
        }
    }

    #[test]
    fn meminfo_and_smaps_rollup_pss_parse() {
        let meminfo = "MemTotal:       32768000 kB\nMemFree:         1000000 kB\nMemAvailable:    2097152 kB\n";
        assert_eq!(parse_meminfo_available_mb(meminfo), Some(2048));
        assert_eq!(parse_meminfo_available_mb("MemTotal: 1 kB\n"), None);
        assert_eq!(
            parse_smaps_rollup_pss_kb("Rss: 404 kB\nPss: 308 kB\nPss_Anon: 300 kB\n"),
            Some(308)
        );
        assert_eq!(parse_smaps_rollup_pss_kb("Rss: 4 kB\n"), None);
    }

    #[test]
    fn process_tree_pss_sums_children_and_omits_unreadable_members() {
        let root = temp_proc();
        std::fs::create_dir_all(&root).unwrap();
        make_proc(&root, 100, 1, Some("Pss: 2048 kB"));
        make_proc(&root, 101, 100, Some("Pss: 1024 kB"));
        make_proc(&root, 102, 101, Some("Pss: 3072 kB"));
        make_proc(&root, 200, 1, Some("Pss: 999999 kB"));
        assert_eq!(process_tree_pss_mb(100, &root), Some(6));
        assert_eq!(process_tree_pss_mb(999, &root), None, "missing root");
        std::fs::remove_file(root.join("101").join("smaps_rollup")).unwrap();
        assert_eq!(
            process_tree_pss_mb(100, &root),
            None,
            "unreadable PSS omits the browser figure"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn low_memory_starts_below_1536_mb_only() {
        assert!(!is_low_memory(1536));
        assert!(!is_low_memory(64 * 1024));
        assert!(is_low_memory(1535));
        assert!(is_low_memory(0));
        let low = MemoryReading {
            available_mb: 1000,
            browser_mb: None,
        };
        assert!(low.is_low());
    }
}
