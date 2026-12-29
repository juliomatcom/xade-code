//! The hand-off text of a session's history as one block another provider reads: from a file for
//! a fork, in the prompt after a provider switch. Pure; never stored.

use xade_core::{Message, ProviderId, Role};

const HEAD: &str = "<previous_conversation>\nThis conversation started in another agent session in this same directory. Its history follows; continue from where it ends.\n\n";
const TAIL: &str = "</previous_conversation>";
/// Largest transcript handed to a refresh snapshot turn: one tool read page, not the whole history.
pub(crate) const REFRESH_TRANSCRIPT_MAX_BYTES: usize = 60 * 1024;
const REFRESH_OMITTED_LINE: &str = "[... older messages omitted ...]\n";

/// Largest history put in the prompt after a provider switch: about 30k tokens.
const SWITCH_MAX_BYTES: usize = 120 * 1024;
/// The same for local models, whose context windows are small.
const SWITCH_MAX_BYTES_LOCAL: usize = 16 * 1024;
/// Characters kept from the end of each tool result, where errors and totals are.
const RESULT_TAIL_CHARS: usize = 2_000;
const CUT: &str = "[...]";

/// Payload keys that name what a tool call acts on, most specific first.
const TARGET_KEYS: [&str; 8] = [
    "file_path",
    "path",
    "Path",
    "notebook_path",
    "CommandLine",
    "command",
    "pattern",
    "url",
];

/// `messages` as a `<previous_conversation>` block; empty when nothing in it is worth sending.
/// User and assistant text is complete; a tool call is one line with its target; tool results,
/// diffs, `System` rows and delivery tags are left out. Nothing is capped.
pub fn transcript(messages: &[Message]) -> String {
    transcript_sections(&[(messages, "assistant")])
}

/// Like [`transcript`], concatenating one or more `(messages, default_assistant_label)` sections
/// into a single `<previous_conversation>` block. Each `Role::Assistant` line uses its
/// `sender_handle` when present, otherwise the section's `default_assistant_label` (for example
/// `@opus-1` in a promoted multi-session).
pub fn transcript_sections(sections: &[(&[Message], &str)]) -> String {
    let items: Vec<String> = sections
        .iter()
        .flat_map(|(messages, label)| messages.iter().filter_map(move |m| item(m, label)))
        .collect();
    if items.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = items.iter().map(String::as_str).collect();
    compose(&lines)
}

fn compose(items: &[&str]) -> String {
    let mut out = String::from(HEAD);
    for line in items {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(TAIL);
    out
}

/// A refresh snapshot transcript bounded to `max_bytes`: keeps the first user message and the
/// newest messages that fit, with one line noting omitted older messages. A newest message too
/// large on its own keeps its end. Unlike fork hand-offs, this never grows without bound.
pub(crate) fn transcript_capped(messages: &[Message], label: &str, max_bytes: usize) -> String {
    let entries: Vec<(usize, String)> = messages
        .iter()
        .enumerate()
        .filter_map(|(i, m)| item(m, label).map(|line| (i, line)))
        .collect();
    if entries.is_empty() {
        return String::new();
    }
    let items: Vec<&str> = entries.iter().map(|(_, line)| line.as_str()).collect();
    let full = compose(&items);
    if full.len() <= max_bytes {
        return full;
    }
    let first_user = messages
        .iter()
        .position(|m| m.role == Role::User && item(m, label).is_some())
        .and_then(|msg_index| entries.iter().position(|(orig, _)| *orig == msg_index));
    let newest = entries.len() - 1;
    let overhead = HEAD.len() + TAIL.len();
    if first_user == Some(newest) {
        let omitted = entries.len() > 1;
        let fixed = overhead
            + if omitted {
                REFRESH_OMITTED_LINE.len()
            } else {
                0
            };
        let line = fit_end(
            &entries[newest].1,
            max_bytes.saturating_sub(fixed).saturating_sub(1),
        );
        let mut out = String::from(HEAD);
        if omitted {
            out.push_str(REFRESH_OMITTED_LINE);
        }
        if !line.is_empty() {
            out.push_str(&line);
            out.push('\n');
        }
        out.push_str(TAIL);
        return out;
    }
    let mut budget = max_bytes.saturating_sub(overhead + REFRESH_OMITTED_LINE.len());
    let mut first_line = None;
    if let Some(pos) = first_user {
        let line = &entries[pos].1;
        let cost = line.len() + 1;
        if cost <= budget {
            first_line = Some(line.clone());
            budget -= cost;
        } else {
            let clipped = fit_start(line, (budget / 2).saturating_sub(1));
            budget = budget.saturating_sub(clipped.len() + 1);
            if !clipped.is_empty() {
                first_line = Some(clipped);
            }
        }
    }
    let mut newest_lines = Vec::new();
    for pos in (0..entries.len()).rev() {
        if Some(pos) == first_user {
            continue;
        }
        let line = &entries[pos].1;
        let cost = line.len() + 1;
        if cost <= budget {
            newest_lines.push(line.clone());
            budget -= cost;
        } else {
            if newest_lines.is_empty() {
                let clipped = fit_end(line, budget.saturating_sub(1));
                if !clipped.is_empty() {
                    newest_lines.push(clipped);
                }
            }
            break;
        }
    }
    let kept = usize::from(first_line.is_some()) + newest_lines.len();
    let omitted = kept < entries.len();
    let mut out = String::from(HEAD);
    if let Some(line) = first_line {
        out.push_str(&line);
        out.push('\n');
    }
    if omitted {
        out.push_str(REFRESH_OMITTED_LINE);
    }
    for line in newest_lines.iter().rev() {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(TAIL);
    out
}

/// The history a session hands to the provider it switched to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct History {
    /// What goes in the prompt.
    pub prompt: String,
    /// All of it, with nothing cut; `None` when `prompt` already is.
    pub full: Option<String>,
    /// How many of the user's and the agents' messages it tells, cut ones included.
    pub messages: usize,
}

/// The messages after `after` for `target`, which left the session there (0: it was never here).
/// `None` when there is nothing to tell. `file` is where `full` will be saved, named in the prompt
/// so the provider can read what was cut. When all of it does not fit, the first and last request
/// and the last answer stay, then the newest messages.
pub(crate) fn switch_history(
    messages: &[Message],
    after: i64,
    target: ProviderId,
    file: Option<&str>,
) -> Option<History> {
    let max = match target {
        ProviderId::Local => SWITCH_MAX_BYTES_LOCAL,
        _ => SWITCH_MAX_BYTES,
    };
    let rows: Vec<(&Message, String)> = messages
        .iter()
        .filter(|m| m.seq > after)
        .filter_map(|m| Some((m, switch_item(m, target)?)))
        .collect();
    if rows.is_empty() {
        return None;
    }
    let told = |role| matches!(role, Role::User | Role::Assistant);
    let messages = rows.iter().filter(|(m, _)| told(m.role)).count();
    let intro = if after == 0 {
        "This conversation started with another agent in this same directory. Its history follows; continue from where it ends."
    } else {
        "Since your last answer the user continued this conversation with another agent in this same directory. What was said follows; continue from where it ends."
    };
    let block = |note: &str, items: &str| {
        format!("<previous_conversation>\n{intro}{note}\n\n{items}{TAIL}")
    };
    let join = |items: &mut dyn Iterator<Item = &str>| {
        items.fold(String::new(), |out, line| out + line + "\n")
    };
    let short: Vec<String> = rows.iter().map(|(_, line)| tail_result(line)).collect();
    let whole = join(&mut short.iter().map(String::as_str));
    let cut_results = rows.iter().zip(&short).any(|((_, line), s)| line != s);
    let full = || block("", &join(&mut rows.iter().map(|(_, line)| line.as_str())));
    let note = match file {
        Some(path) => {
            format!(" Parts marked {CUT} are cut; the complete history is in the file {path}.")
        }
        None => format!(" Parts marked {CUT} are cut."),
    };
    let overhead = block(&note, "").len();
    if overhead + whole.len() <= max {
        return Some(if cut_results {
            History {
                prompt: block(&note, &whole),
                full: Some(full()),
                messages,
            }
        } else {
            History {
                prompt: block("", &whole),
                full: None,
                messages,
            }
        });
    }
    let last = |role: Role| rows.iter().rposition(|(m, _)| m.role == role);
    let pinned = [
        rows.iter().position(|(m, _)| m.role == Role::User),
        last(Role::User),
        last(Role::Assistant),
    ];
    let kept = keep(&short, &pinned, max.saturating_sub(overhead));
    Some(History {
        prompt: block(&note, &kept),
        full: Some(full()),
        messages,
    })
}

/// The `pinned` items first, then the newest that fit in `max` bytes, in their own order with a
/// line where some are missing. A pinned item too large for its share loses its middle.
fn keep(items: &[String], pinned: &[Option<usize>], max: usize) -> String {
    let gap = CUT.len() + 1;
    let mut pins: Vec<usize> = pinned.iter().flatten().copied().collect();
    pins.sort_unstable();
    pins.dedup();
    // One gap before each pinned item and one before the newest run.
    let mut budget = max.saturating_sub(gap * (pins.len() + 1));
    let mut kept: Vec<Option<String>> = vec![None; items.len()];
    for (n, &i) in pins.iter().enumerate() {
        let line = fit_middle(&items[i], (budget / (pins.len() - n)).saturating_sub(1));
        budget = budget.saturating_sub(line.len() + 1);
        kept[i] = Some(line);
    }
    for i in (0..items.len()).rev() {
        if kept[i].is_some() {
            continue;
        }
        if items[i].len() + 1 > budget {
            break;
        }
        budget -= items[i].len() + 1;
        kept[i] = Some(items[i].clone());
    }
    let mut out = String::new();
    let mut in_gap = false;
    for line in &kept {
        match line {
            Some(line) => {
                out.push_str(line);
                out.push('\n');
                in_gap = false;
            }
            None if !in_gap => {
                out.push_str(CUT);
                out.push('\n');
                in_gap = true;
            }
            None => {}
        }
    }
    out
}

/// Like `item`, naming who wrote each answer and keeping tool results.
fn switch_item(m: &Message, target: ProviderId) -> Option<String> {
    if m.role == Role::ToolResult {
        let text = m.content_text.trim();
        let kind = if m.is_error {
            "tool_error"
        } else {
            "tool_result"
        };
        return (!text.is_empty()).then(|| format!("[{kind}] {text}"));
    }
    // A message without a provider was written by the session's current one.
    let author = m.provider_id.unwrap_or(target);
    item(m, crate::handoff::provider_name(author))
}

/// A tool result keeps its end; any other line stays whole.
fn tail_result(line: &str) -> String {
    let Some((kind, text)) = ["[tool_result] ", "[tool_error] "]
        .into_iter()
        .find_map(|kind| Some((kind, line.strip_prefix(kind)?)))
    else {
        return line.to_string();
    };
    match text.char_indices().rev().nth(RESULT_TAIL_CHARS - 1) {
        Some((at, _)) if at > 0 => format!("{kind}{CUT}{}", &text[at..]),
        _ => line.to_string(),
    }
}

/// `line` with its middle cut out to fit in `max` bytes.
fn fit_middle(line: &str, max: usize) -> String {
    if line.len() <= max {
        return line.to_string();
    }
    let half = max.saturating_sub(CUT.len()) / 2;
    format!("{}{CUT}{}", fit_start(line, half), fit_end(line, half))
}

fn fit_end(line: &str, max_bytes: usize) -> String {
    if line.len() <= max_bytes {
        return line.to_string();
    }
    let mut start = line.len().saturating_sub(max_bytes);
    while start < line.len() && !line.is_char_boundary(start) {
        start += 1;
    }
    line[start..].to_string()
}

fn fit_start(line: &str, max_bytes: usize) -> String {
    if line.len() <= max_bytes {
        return line.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !line.is_char_boundary(end) {
        end -= 1;
    }
    line[..end].to_string()
}

/// One transcript line (possibly multi-line text) for a message, or `None` when skipped.
fn item(m: &Message, assistant_label: &str) -> Option<String> {
    match m.role {
        Role::System | Role::ToolResult => None,
        Role::User | Role::Assistant if m.content_text.trim().is_empty() => None,
        Role::User => Some(format!("[user] {}", m.content_text)),
        Role::Assistant => {
            let label = m.sender_handle.as_deref().unwrap_or(assistant_label);
            Some(format!("[{label}] {}", m.content_text))
        }
        Role::ToolCall => {
            let name = m.tool_name.as_deref().unwrap_or("tool");
            let target = m.tool_payload_json.as_deref().and_then(target);
            Some(match target {
                Some(t) => format!("[tool_call {name}] {t}"),
                None => format!("[tool_call {name}]"),
            })
        }
    }
}

/// The first `TARGET_KEYS` string in a tool input, on one line.
fn target(input_json: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(input_json).ok()?;
    let obj = value.as_object()?;
    TARGET_KEYS
        .iter()
        .filter_map(|k| obj.get(*k)?.as_str())
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .find(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::OffsetDateTime;
    use uuid::Uuid;
    use xade_core::SessionId;

    fn msg(role: Role, text: &str) -> Message {
        Message {
            id: Uuid::new_v4(),
            session_id: SessionId::new(),
            seq: 1,
            role,
            content_text: text.into(),
            thinking_text: None,
            tool_name: None,
            tool_use_id: None,
            tool_payload_json: None,
            is_error: false,
            created_at: OffsetDateTime::now_utc(),
            provider_id: None,
            sender_handle: None,
            starts_turn: false,
        }
    }

    fn call(name: &str, input: &str) -> Message {
        let mut m = msg(Role::ToolCall, "");
        m.tool_name = Some(name.into());
        m.tool_payload_json = Some(input.into());
        m
    }

    #[test]
    fn text_in_full_tool_calls_as_one_line_and_no_results() {
        let mut result = msg(Role::ToolResult, "boom");
        result.is_error = true;
        result.tool_payload_json = Some(r#"{"diff":"hidden"}"#.into());
        let t = transcript(&[
            msg(Role::User, "fix it\nplease"),
            call("Read", r#"{"file_path":"a.rs","limit":5}"#),
            msg(Role::ToolResult, "contents"),
            result,
            call(
                "Bash",
                r#"{"command":"cargo test\n  -p x","description":"d"}"#,
            ),
            msg(Role::Assistant, "done\nfor now"),
        ]);
        assert_eq!(
            t,
            format!(
                "{HEAD}[user] fix it\nplease\n[tool_call Read] a.rs\n\
                 [tool_call Bash] cargo test -p x\n[assistant] done\nfor now\n{TAIL}"
            )
        );
        assert!(!t.contains("hidden") && !t.contains("contents") && !t.contains("boom"));
    }

    #[test]
    fn the_target_is_the_first_known_key_else_nothing() {
        let line = |input: &str| transcript(&[call("T", input)]);
        let body = |s: String| s.lines().nth(3).unwrap_or_default().to_string();
        assert_eq!(
            body(line(r#"{"pattern":"fn x","path":"src"}"#)),
            "[tool_call T] src"
        );
        assert_eq!(body(line(r#"{"CommandLine":"ls"}"#)), "[tool_call T] ls");
        assert_eq!(
            body(line(r#"{"notebook_path":"n.ipynb"}"#)),
            "[tool_call T] n.ipynb"
        );
        assert_eq!(
            body(line(r#"{"url":"https://x.dev"}"#)),
            "[tool_call T] https://x.dev"
        );
        assert_eq!(body(line(r#"{"other":"x"}"#)), "[tool_call T]");
        assert_eq!(body(line(r#"{"path":5}"#)), "[tool_call T]");
        assert_eq!(body(line("not json")), "[tool_call T]");
        assert_eq!(
            body(transcript(&[msg(Role::ToolCall, "")])),
            "[tool_call tool]"
        );
    }

    #[test]
    fn skips_system_empty_and_delivery_tags() {
        let mut queued = msg(Role::User, "later");
        queued.tool_name = Some("queued".into());
        let mut steered = msg(Role::User, "now");
        steered.tool_name = Some("steered".into());
        let t = transcript(&[
            msg(Role::System, "secret system text"),
            msg(Role::Assistant, "   "),
            queued,
            steered,
        ]);
        assert!(t.contains("[user] later\n[user] now\n"));
        assert!(!t.contains("secret"));
        assert!(!t.contains("queued") && !t.contains("steered"));
        assert!(!t.contains("[assistant]"));
    }

    #[test]
    fn handoffs_keep_the_checks_block_verbatim() {
        let reply = "Done.\n\n```checks\nfail | e2e | Opens a session | npm run e2e\n```";
        let t = transcript(&[msg(Role::User, "go"), msg(Role::Assistant, reply)]);
        assert!(t.contains(&format!("[assistant] {reply}\n")));
    }

    #[test]
    fn nothing_to_send_is_empty() {
        assert_eq!(transcript(&[]), "");
        assert_eq!(transcript(&[msg(Role::System, "x")]), "");
        assert_eq!(transcript(&[msg(Role::ToolResult, "x")]), "");
    }

    #[test]
    fn nothing_is_capped() {
        let big = "é😀".repeat(100_000);
        let mut ms = vec![msg(Role::User, "THE TASK")];
        ms.extend((0..50).map(|_| msg(Role::Assistant, &big)));
        ms.push(call(
            "Bash",
            &format!(r#"{{"command":"{}"}}"#, "c".repeat(5000)),
        ));
        let t = transcript(&ms);
        assert_eq!(t.matches(&big).count(), 50);
        assert!(t.contains(&"c".repeat(5000)));
        assert!(t.contains("[user] THE TASK\n"));
        assert!(t.starts_with(HEAD) && t.ends_with(TAIL));
    }

    #[test]
    fn transcript_sections_labels_speakers_and_honors_sender_handle() {
        let mut overridden = msg(Role::Assistant, "original reply");
        overridden.sender_handle = Some("claude-opus-4-6".into());
        let seeded = vec![
            msg(Role::User, "start"),
            msg(Role::Assistant, "first reply"),
            overridden,
        ];
        let own = vec![
            msg(Role::User, "followup"),
            msg(Role::Assistant, "own reply"),
        ];
        let t = transcript_sections(&[(&seeded, "@opus-1"), (&own, "@neon-1")]);
        assert!(t.contains("[user] start\n[@opus-1] first reply\n[claude-opus-4-6] original reply\n[user] followup\n[@neon-1] own reply\n"));
        assert!(!t.contains("[assistant]"));
    }

    #[test]
    fn a_capped_refresh_transcript_keeps_the_first_user_and_newest_messages() {
        let first = msg(
            Role::User,
            &format!("FIRST_USER_MARKER {}", "f".repeat(200)),
        );
        let mut messages = vec![first.clone()];
        messages.extend(
            (0..80).map(|i| msg(Role::Assistant, &format!("middle {i} {}", "m".repeat(1000)))),
        );
        messages.push(msg(
            Role::Assistant,
            &format!("{} LAST_MESSAGE_END", "l".repeat(500)),
        ));
        let out = transcript_capped(&messages, "@opus-1", REFRESH_TRANSCRIPT_MAX_BYTES);
        assert!(
            out.len() <= REFRESH_TRANSCRIPT_MAX_BYTES,
            "{} bytes",
            out.len()
        );
        assert!(out.contains("FIRST_USER_MARKER"));
        assert!(out.contains("LAST_MESSAGE_END"));
        assert!(out.contains("older messages omitted"));
        assert!(!out.contains("middle 0 "));

        let huge = msg(
            Role::Assistant,
            &format!(
                "{} OVERSIZED_END_MARKER",
                "x".repeat(REFRESH_TRANSCRIPT_MAX_BYTES)
            ),
        );
        let out = transcript_capped(&[first, huge], "@opus-1", REFRESH_TRANSCRIPT_MAX_BYTES);
        assert!(
            out.len() <= REFRESH_TRANSCRIPT_MAX_BYTES,
            "{} bytes",
            out.len()
        );
        assert!(out.contains("FIRST_USER_MARKER"));
        assert!(out.contains("OVERSIZED_END_MARKER"));
    }

    fn row(seq: i64, role: Role, text: &str) -> Message {
        Message {
            seq,
            provider_id: Some(ProviderId::Claude),
            ..msg(role, text)
        }
    }

    #[test]
    fn a_switch_names_the_authors_and_keeps_tool_results() {
        let mut review = row(4, Role::Assistant, "looks fine");
        review.provider_id = Some(ProviderId::Grok);
        let mut failed = row(3, Role::ToolResult, "exit 1");
        failed.is_error = true;
        let rows = [
            row(1, Role::User, "fix it"),
            row(2, Role::Assistant, "on it"),
            failed,
            review,
        ];
        let h = switch_history(&rows, 0, ProviderId::Codex, Some("/f")).expect("history");
        assert_eq!((h.full, h.messages), (None, 3));
        assert!(
            h.prompt.ends_with(
                "ends.\n\n[user] fix it\n[claude] on it\n[tool_error] exit 1\n[grok] looks fine\n</previous_conversation>"
            ),
            "{}",
            h.prompt
        );
        assert!(!h.prompt.contains("/f"), "nothing was cut");
    }

    #[test]
    fn a_returning_provider_gets_only_what_it_missed() {
        let rows = [
            row(1, Role::User, "old"),
            row(2, Role::Assistant, "older answer"),
            row(3, Role::User, "new"),
        ];
        let h = switch_history(&rows, 2, ProviderId::Claude, None).expect("history");
        assert!(h.prompt.contains("Since your last answer"));
        assert!(h.prompt.contains("[user] new") && !h.prompt.contains("old"));
        assert_eq!(switch_history(&rows, 3, ProviderId::Claude, None), None);
    }

    #[test]
    fn a_long_tool_result_keeps_its_end_and_the_file_has_it_whole() {
        let long = format!("BEGIN{}\u{e9}nd", "\u{e9}".repeat(3_000));
        let rows = [row(1, Role::User, "run"), row(2, Role::ToolResult, &long)];
        let h = switch_history(&rows, 0, ProviderId::Codex, Some("/tmp/h.md")).expect("history");
        assert!(h.prompt.contains("in the file /tmp/h.md."));
        assert!(!h.prompt.contains('@'), "a mention would embed the file");
        assert!(h.prompt.contains("\u{e9}nd\n") && !h.prompt.contains("BEGIN"));
        assert!(h.full.expect("full").contains(&long));
    }

    #[test]
    fn a_history_too_long_keeps_the_ends_and_the_newest() {
        let mut rows = vec![row(1, Role::User, "FIRST REQUEST")];
        for seq in 2..200 {
            rows.push(row(
                seq,
                Role::Assistant,
                &format!("mid{seq} {}", "x".repeat(2_000)),
            ));
        }
        rows.push(row(200, Role::User, "LAST REQUEST"));
        // A turn of tool calls long enough to push the request out by itself.
        for seq in 201..400 {
            rows.push(row(
                seq,
                Role::ToolResult,
                &format!("out{seq} {}", "y".repeat(1_900)),
            ));
        }
        let h = switch_history(&rows, 0, ProviderId::Codex, None).expect("history");
        assert!(h.prompt.len() <= SWITCH_MAX_BYTES);
        assert!(h.prompt.len() > SWITCH_MAX_BYTES - 5_000, "uses its room");
        for want in ["FIRST REQUEST", "LAST REQUEST", "mid199", "out399"] {
            assert!(h.prompt.contains(want), "{want}");
        }
        assert!(!h.prompt.contains("mid100 ") && !h.prompt.contains("out201 "));
        let local = switch_history(&rows, 0, ProviderId::Local, None).expect("history");
        assert!(local.prompt.len() <= SWITCH_MAX_BYTES_LOCAL);
        assert!(local.prompt.contains("LAST REQUEST"));
    }

    #[test]
    fn one_huge_message_is_cut_in_its_middle_at_a_character() {
        let huge = format!("BEGIN{}FINISH", "\u{1f600}".repeat(60_000));
        let rows = [row(1, Role::User, &huge)];
        let h = switch_history(&rows, 0, ProviderId::Codex, None).expect("history");
        assert!(h.prompt.len() <= SWITCH_MAX_BYTES);
        assert!(h.prompt.contains("[user] BEGIN") && h.prompt.contains("FINISH\n"));
    }
}
