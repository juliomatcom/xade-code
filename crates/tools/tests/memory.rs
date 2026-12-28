//! Formatting runs on every save, so its peak memory is held to a budget.

#![allow(clippy::expect_used)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call goes to `System` unchanged; only sizes are counted.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        PEAK.fetch_max(
            LIVE.fetch_add(layout.size(), Relaxed) + layout.size(),
            Relaxed,
        );
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        System.dealloc(ptr, layout);
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const KB: usize = 1024;
const MB: usize = 1024 * KB;

/// Peak bytes `run` adds.
fn peak(run: impl FnOnce()) -> usize {
    let before = LIVE.load(Relaxed);
    PEAK.store(before, Relaxed);
    run();
    PEAK.load(Relaxed) - before
}

/// `kb` of Markdown made of `piece` repeated.
fn doc(piece: &str, kb: usize) -> String {
    format!("# T\n\n{}", piece.repeat(kb * KB / piece.len()))
}

// One test: the counters are the whole process's.
#[test]
fn formatting_50_kb_or_saving_any_size_takes_under_10_mb() {
    let mut over = Vec::new();
    for (name, piece) in [
        ("tables", "|  a | b |\n|--|--|\n| 1 | x |\n\n"),
        ("rows", "|  a | b |\n"),
        (
            "text",
            "Some    words with *emphasis* and `code` in them.\n\n",
        ),
        ("list", "* an item with [a link](a.md)\n"),
        ("nested", "* one\n    * two\n        * three\n"),
        ("quotes", "> quoted    text\n\nafter\n\n"),
        ("code", "```sh\nls    -la\n```\n\n"),
        ("headings", "Title\n=====\n"),
        (
            "mixed",
            "* item *x*\n\n| a | b |\n|--|--|\n| 1 | x |\n\nWords    here.\n\n",
        ),
    ] {
        for kb in [50, 200, 1000] {
            let text = doc(piece, kb);
            let started = std::time::Instant::now();
            let whole = peak(|| drop(xade_tools::format_markdown(&text).expect("format")));
            let took = started.elapsed();
            let edited = text.replacen(piece, &format!("New    words\n\n{piece}"), 2);
            let changes = peak(|| {
                drop(xade_tools::format_markdown_changes(&text, &edited).expect("changes"));
            });
            println!(
                "{name:9} {kb:5} KB: whole {:6.1} MB in {took:.1?}, changed lines {:6.1} MB",
                whole as f64 / MB as f64,
                changes as f64 / MB as f64
            );
            if kb == 50 && whole > 10 * MB || changes > 10 * MB {
                over.push((name, kb));
            }
        }
    }
    assert!(over.is_empty(), "over 10 MB: {over:?}");
}
