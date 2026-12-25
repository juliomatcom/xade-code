//! The ```checks report format models write at the end of a reply, its parser and the plain-text
//! transformations used outside the rich chat renderer.

/// Status word the model gave one check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportedStatus {
    Pass,
    Fail,
    Skip,
}

/// One parsed line of a ```checks report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportedCheck {
    pub status: ReportedStatus,
    pub name: String,
    pub description: String,
    /// The exact command, or the skip reason.
    pub detail: String,
}

/// Maximum reported rows kept from one block.
pub const MAX_REPORTED_ROWS: usize = 20;

/// A parsed checks report, capped at [`MAX_REPORTED_ROWS`] with failures kept first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChecksReport {
    pub checks: Vec<ReportedCheck>,
    /// Valid lines over the cap, not shown.
    pub cut: usize,
}

impl std::ops::Deref for ChecksReport {
    type Target = [ReportedCheck];

    fn deref(&self) -> &[ReportedCheck] {
        &self.checks
    }
}

/// A valid ```checks block: a marker alone, or a list of checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChecksBlock {
    /// A see/preview/understand turn.
    View,
    /// Checks were off for the turn.
    Off,
    Report(ChecksReport),
}

fn strip_bullet(line: &str) -> &str {
    let line = line.trim();
    if let Some(rest) = line.strip_prefix('-').or_else(|| line.strip_prefix('*')) {
        rest.trim_start()
    } else {
        line
    }
}

fn strip_outer_pipes(line: &str) -> &str {
    let mut line = line.trim();
    if let Some(rest) = line.strip_prefix('|') {
        line = rest.trim_start();
    }
    if let Some(rest) = line.strip_suffix('|') {
        line = rest.trim_end();
    }
    line
}

fn strip_backticks(text: &str) -> &str {
    let text = text.trim();
    if text.len() >= 2 && text.starts_with('`') && text.ends_with('`') {
        text[1..text.len() - 1].trim()
    } else {
        text
    }
}

fn parse_check_fields(line: &str) -> Option<ReportedCheck> {
    let mut parts = line.splitn(4, '|');
    let (Some(status), Some(name), Some(description), Some(detail)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    let status = strip_backticks(status).to_ascii_lowercase();
    let status = match status.as_str() {
        "pass" | "passed" | "ok" => ReportedStatus::Pass,
        "fail" | "failed" => ReportedStatus::Fail,
        "skip" | "skipped" => ReportedStatus::Skip,
        _ => return None,
    };
    let (name, description, detail) = (
        strip_backticks(name),
        strip_backticks(description),
        strip_backticks(detail),
    );
    if name.is_empty() || description.is_empty() || detail.is_empty() {
        return None;
    }
    Some(ReportedCheck {
        status,
        name: name.to_string(),
        description: description.to_string(),
        detail: detail.to_string(),
    })
}

fn parse_check_line(line: &str) -> Option<ReportedCheck> {
    let line = strip_outer_pipes(strip_bullet(line));
    if let Some(check) = parse_check_fields(line) {
        return Some(check);
    }
    let unwrapped = strip_backticks(line);
    if unwrapped != line {
        return parse_check_fields(strip_outer_pipes(unwrapped));
    }
    None
}

/// Parses a ```checks source; malformed lines are ignored and `None` means no valid line.
pub fn parse_checks(source: &str) -> Option<ChecksBlock> {
    let lines: Vec<&str> = source
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.len() == 1 {
        // Models sometimes describe the marker in more fields: `view | Preview | …`.
        let line = strip_backticks(strip_outer_pipes(strip_bullet(lines[0])));
        let marker = strip_backticks(line.split('|').next().unwrap_or(line));
        if marker.eq_ignore_ascii_case("view") {
            return Some(ChecksBlock::View);
        }
        if marker.eq_ignore_ascii_case("off") {
            return Some(ChecksBlock::Off);
        }
    }
    let mut failed = Vec::new();
    let mut others = Vec::new();
    let mut total = 0usize;
    for line in lines {
        let Some(check) = parse_check_line(line) else {
            continue;
        };
        total += 1;
        if check.status == ReportedStatus::Fail {
            failed.push(check);
        } else {
            others.push(check);
        }
    }
    if total == 0 {
        return None;
    }
    let mut checks = Vec::with_capacity(total.min(MAX_REPORTED_ROWS));
    for check in failed.into_iter().take(MAX_REPORTED_ROWS) {
        checks.push(check);
    }
    if checks.len() < MAX_REPORTED_ROWS {
        let room = MAX_REPORTED_ROWS - checks.len();
        checks.extend(others.into_iter().take(room));
    }
    let cut = total - checks.len();
    Some(ChecksBlock::Report(ChecksReport { checks, cut }))
}

/// A report as plain lines, one per check: `Failed: e2e, Opens a session`.
pub fn plain_list(report: &ChecksReport) -> String {
    report
        .checks
        .iter()
        .map(|check| {
            let status = match check.status {
                ReportedStatus::Pass => "Passed",
                ReportedStatus::Fail => "Failed",
                ReportedStatus::Skip => "Skipped",
            };
            format!("{status}: {}, {}", check.name, check.description)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

enum Rewrite {
    Plain,
    Strip,
}

fn fence_line(line: &str) -> Option<(u8, usize, &str)> {
    let body = line.trim_start_matches(' ');
    if line.len() - body.len() > 3 {
        return None;
    }
    let ch = *body.as_bytes().first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let len = body.bytes().take_while(|b| *b == ch).count();
    let info = body[len..].trim();
    if len < 3 || (ch == b'`' && info.contains('`')) {
        return None;
    }
    Some((ch, len, info))
}

fn is_checks_info(info: &str) -> bool {
    let (lang, _) = info.split_once(char::is_whitespace).unwrap_or((info, ""));
    lang.eq_ignore_ascii_case("checks")
}

fn closes_fence(line: &str, ch: u8, len: usize) -> bool {
    let Some((found_ch, found_len, info)) = fence_line(line) else {
        return false;
    };
    found_ch == ch && found_len >= len && info.is_empty()
}

enum OpenFence {
    Other {
        ch: u8,
        len: usize,
    },
    Checks {
        ch: u8,
        len: usize,
        raw: String,
        content: String,
    },
}

fn rewrite_checks(text: &str, rewrite: Rewrite) -> (String, Option<ChecksBlock>) {
    if !text.contains("```") && !text.contains("~~~") {
        return (text.to_string(), None);
    }
    let mut out = String::with_capacity(text.len());
    let mut last = None;
    let mut open: Option<OpenFence> = None;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start_matches(' ');
        let found = if line.len() - trimmed.len() <= 3 {
            fence_line(trimmed)
        } else {
            None
        };
        match open.take() {
            None => {
                if let Some((ch, len, info)) = found {
                    if is_checks_info(info) {
                        open = Some(OpenFence::Checks {
                            ch,
                            len,
                            raw: line.to_string(),
                            content: String::new(),
                        });
                    } else {
                        out.push_str(line);
                        open = Some(OpenFence::Other { ch, len });
                    }
                } else {
                    out.push_str(line);
                }
            }
            Some(OpenFence::Other { ch, len }) => {
                out.push_str(line);
                if !closes_fence(trimmed, ch, len) {
                    open = Some(OpenFence::Other { ch, len });
                }
            }
            Some(OpenFence::Checks {
                ch,
                len,
                raw,
                mut content,
            }) => {
                if closes_fence(trimmed, ch, len) {
                    match parse_checks(content.trim()) {
                        Some(block) => {
                            last = Some(block.clone());
                            match block {
                                ChecksBlock::Report(report) => match rewrite {
                                    Rewrite::Plain => {
                                        out.push_str(&plain_list(&report));
                                        if line.ends_with('\n') {
                                            out.push('\n');
                                        }
                                    }
                                    Rewrite::Strip => {
                                        while out.ends_with("\n\n") {
                                            out.pop();
                                        }
                                    }
                                },
                                ChecksBlock::View | ChecksBlock::Off => {
                                    while out.ends_with("\n\n") {
                                        out.pop();
                                    }
                                }
                            }
                        }
                        None => {
                            out.push_str(&raw);
                            out.push_str(&content);
                            out.push_str(line);
                        }
                    }
                } else {
                    content.push_str(line);
                    open = Some(OpenFence::Checks {
                        ch,
                        len,
                        raw,
                        content,
                    });
                }
            }
        }
    }
    if let Some(OpenFence::Checks { raw, content, .. }) = open {
        out.push_str(&raw);
        out.push_str(&content);
    }
    (out, last)
}

/// `text` with every valid ```checks block shown as a plain list (and `view` blocks hidden).
pub fn plain_text(text: &str) -> String {
    rewrite_checks(text, Rewrite::Plain).0
}

/// `text` with every valid ```checks block removed (including `view` markers).
pub fn strip_checks(text: &str) -> String {
    rewrite_checks(text, Rewrite::Strip).0
}

/// The last valid ```checks block in `text`, if any.
pub fn last_block(text: &str) -> Option<ChecksBlock> {
    rewrite_checks(text, Rewrite::Strip).1
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_four_fields_with_pipes_in_the_command() {
        let source = "PASS | linter | No style problems | cargo fmt --check\n\
            fail | e2e | Opens a session | npm run e2e | tee log\n\
            Skip | full suite | All tests | left for before release\n";
        let Some(ChecksBlock::Report(report)) = parse_checks(source) else {
            panic!("not a report");
        };
        assert_eq!(report.len(), 3);
        assert_eq!(report[0].status, ReportedStatus::Fail);
        assert_eq!(report[0].name, "e2e");
        assert_eq!(report[0].detail, "npm run e2e | tee log");
        assert_eq!(report[1].status, ReportedStatus::Pass);
        assert_eq!(report[1].name, "linter");
        assert_eq!(report[1].description, "No style problems");
        assert_eq!(report[1].detail, "cargo fmt --check");
        assert_eq!(report[2].status, ReportedStatus::Skip);
        assert_eq!(report[2].detail, "left for before release");
    }

    #[test]
    fn parses_the_view_marker_alone_and_ignores_it_when_mixed_with_checks() {
        assert_eq!(parse_checks("view"), Some(ChecksBlock::View));
        assert_eq!(parse_checks("  VIEW \n"), Some(ChecksBlock::View));
        assert_eq!(
            parse_checks("view | Preview | Rendered page.html | chromium --headless"),
            Some(ChecksBlock::View)
        );
        assert_eq!(parse_checks("viewer | a | b | c"), None);
        assert_eq!(parse_checks("off"), Some(ChecksBlock::Off));
        assert_eq!(parse_checks("  `OFF` \n"), Some(ChecksBlock::Off));
        let mixed = "view\npass | linter | Style | cargo fmt --check";
        let Some(ChecksBlock::Report(report)) = parse_checks(mixed) else {
            panic!("mixed block should use checks");
        };
        assert_eq!(report.len(), 1);
        assert_eq!(report[0].name, "linter");
    }

    #[test]
    fn malformed_lines_are_ignored_and_no_valid_line_is_none() {
        assert!(parse_checks("view\nnot a check").is_none());
        assert!(parse_checks("").is_none());
        assert!(parse_checks("\n   \n").is_none());
        assert!(parse_checks("maybe | name | Description | command").is_none());
        assert!(parse_checks("pass | name | only three fields").is_none());
        assert!(parse_checks("pass | | Description | command").is_none());
        assert!(parse_checks("pass | name | Description |").is_none());
        let Some(ChecksBlock::Report(report)) =
            parse_checks("wat | Bad | x | y\npass | good | Good | cargo test\nbad | Still bad")
        else {
            panic!("one valid line");
        };
        assert_eq!(report.len(), 1);
        assert_eq!(report[0].name, "good");
    }

    #[test]
    fn tolerant_lines_keep_failures_first_and_cap_at_twenty() {
        let source = "- `ok` | five | Fifth | cargo check\n\
            `| fail | broken | Broken | cargo test |`\n\
            * pass | six | Sixth | cargo check\n";
        let Some(ChecksBlock::Report(report)) = parse_checks(source) else {
            panic!("report");
        };
        assert_eq!(report.len(), 3);
        assert_eq!(report[0].status, ReportedStatus::Fail);
        assert_eq!(report[0].name, "broken");
        assert_eq!(report[1].name, "five");
        assert_eq!(report[2].name, "six");

        let mut many = String::new();
        for i in 0..25 {
            many.push_str(&format!("pass | p{i} | Description {i} | cargo check\n"));
        }
        let Some(ChecksBlock::Report(report)) = parse_checks(&many) else {
            panic!("report");
        };
        assert_eq!(report.len(), 20);
        assert_eq!(report.cut, 5);
    }

    #[test]
    fn plain_text_shows_the_checks_as_lines_and_hides_view_markers() {
        let text = "Done.\n\n```checks\nfail | e2e | Opens a session | npm run e2e\n\
                    pass | lint | Clean | cargo clippy\n```\n";
        assert_eq!(
            plain_text(text),
            "Done.\n\nFailed: e2e, Opens a session\nPassed: lint, Clean\n"
        );
        assert_eq!(plain_text("Done.\n\n```checks\nview\n```\n"), "Done.\n");
        assert_eq!(plain_text("Done.\n\n```checks\noff\n```\n"), "Done.\n");
        assert_eq!(strip_checks(text), "Done.\n");
        let invalid = "Use:\n```checks\nnot a check\n```\n";
        assert_eq!(plain_text(invalid), invalid);
        assert_eq!(strip_checks(invalid), invalid);
        // A checks fence inside another code block is content, not a rich block.
        let nested = "````md\n```checks\npass | a | B | c\n```\n````\n";
        assert_eq!(plain_text(nested), nested);
        assert_eq!(strip_checks(nested), nested);
    }

    #[test]
    fn last_block_is_the_last_valid_block_ignoring_invalid_ones() {
        let two = "Done.\n\n```checks\npass | first | First | cargo check\n```\n\n\
                   ```checks\nfail | last | Last | cargo test\n```\n";
        let Some(ChecksBlock::Report(report)) = last_block(two) else {
            panic!("no block");
        };
        assert_eq!(report[0].name, "last");
        assert_eq!(report[0].status, ReportedStatus::Fail);

        let view = "before\n```checks\nview\n```\nafter";
        assert_eq!(last_block(view), Some(ChecksBlock::View));
        let off = "```checks\noff\n```";
        assert_eq!(last_block(off), Some(ChecksBlock::Off));
        let nothing = "no block here";
        assert_eq!(last_block(nothing), None);
        let only_invalid = "```checks\nnot a check\n```";
        assert_eq!(last_block(only_invalid), None);
    }
}
