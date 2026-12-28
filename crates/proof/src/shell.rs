//! Shell command parsing helpers for the proof engine.

use std::borrow::Cow;

use crate::detect::DENIED_PROGRAMS;

/// Whether a tool runs shell commands, in any provider's naming.
pub fn is_shell_tool(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "bash"
            | "shell"
            | "sh"
            | "zsh"
            | "powershell"
            | "pwsh"
            | "cmd"
            | "run_command"
            | "run_shell_command"
            | "shell_command"
            | "execute_command"
            | "executecommand"
            | "terminal"
            | "command"
            | "exec"
            | "execute"
    )
}

/// The command in a shell tool call's payload.
pub fn shell_command(payload: &serde_json::Value) -> Option<&str> {
    ["command", "cmd", "CommandLine"]
        .into_iter()
        .find_map(|key| payload.get(key).and_then(serde_json::Value::as_str))
        .map(str::trim)
        .filter(|c| !c.is_empty())
}

/// The shell command and background flag of a tool call payload.
pub fn call_command(_tool: &str, payload_json: &str) -> Option<(String, bool)> {
    let payload: serde_json::Value = serde_json::from_str(payload_json).ok()?;
    let raw = shell_command(&payload)?;
    let command = unwrap_shell(raw).into_owned();
    let background = payload
        .get("run_in_background")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    Some((command, background))
}

/// The check command a foreground tool call runs or reports: a shell tool's check command,
/// or the `xade check <paths>` command of a `xade_check` MCP call, quoted like the tool's
/// `Report as:` line. `None` for other tools and commands, background shell calls, malformed
/// `paths`, and real `xade check` shell calls on Windows.
pub fn check_command(tool: &str, payload_json: &str) -> Option<String> {
    if xade_core::is_check_tool(tool) {
        return xade_check_command(payload_json);
    }
    if !is_shell_tool(tool) {
        return None;
    }
    let (command, background) = call_command(tool, payload_json)?;
    (!background && crate::detect::is_check(&command)).then_some(command)
}

/// The `xade check <paths>` command for a `xade_check` call, with the same quoting and text
/// sanitizing as `xade-tools`' `Report as:` line.
fn xade_check_command(payload_json: &str) -> Option<String> {
    let payload: serde_json::Value = serde_json::from_str(payload_json).ok()?;
    let paths = payload.get("paths")?.as_array()?;
    if paths.is_empty() {
        return None;
    }
    let mut quoted = Vec::with_capacity(paths.len());
    for path in paths {
        quoted.push(path.as_str()?.to_string());
    }
    Some(xade_core::check_command(&quoted))
}

pub(crate) fn starts_comment(bytes: &[u8], i: usize) -> bool {
    bytes.get(i) == Some(&b'#')
        && (i == 0
            || bytes[i - 1].is_ascii_whitespace()
            || matches!(bytes[i - 1], b';' | b'|' | b'&' | b'(' | b')' | b'<' | b'>'))
}

/// Everything before an unquoted `#` that starts a word.
pub(crate) fn strip_comment(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if q == b'"' && b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'\\' => i += 2,
            b'\'' | b'"' => {
                quote = Some(b);
                i += 1;
            }
            b'#' if starts_comment(bytes, i) => return &text[..i],
            _ => i += 1,
        }
    }
    text
}

/// Normalized tokens of one shell segment: no redirections, env assignments or launcher prefix.
pub(crate) fn matching_tokens(command: &str) -> Vec<String> {
    let tokens = command_tokens(strip_comment(command));
    if tokens.is_empty() {
        return tokens;
    }
    let start = command_start(&tokens).unwrap_or(0);
    tokens[start..]
        .iter()
        .filter(|word| !is_env_assignment(word))
        .cloned()
        .collect()
}

pub fn starts_with_ci(s: &str, prefix: &str) -> bool {
    s.as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

/// The command's shell-like tokens without redirections, joined by spaces.
pub(crate) fn normalize_command(command: &str) -> String {
    command_tokens(command).join(" ")
}

/// Shell-like words with redirection operators and their targets removed.
pub(crate) fn command_tokens(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut skip_target = false;
    for word in shell_words(command) {
        if skip_target {
            skip_target = false;
            continue;
        }
        if is_redirection(&word) {
            if redirection_needs_target(&word) {
                skip_target = true;
            }
            continue;
        }
        out.push(word);
    }
    out
}

pub(crate) fn redirection_body(word: &str) -> &str {
    word.trim_start_matches(|c: char| c.is_ascii_digit())
}

pub(crate) fn is_redirection(word: &str) -> bool {
    let body = redirection_body(word);
    body.starts_with('>') || body.starts_with('<') || body.starts_with("&>")
}

pub(crate) fn redirection_needs_target(word: &str) -> bool {
    matches!(
        redirection_body(word),
        ">" | ">>" | "<" | "<<" | "<<<" | "<>" | ">&" | "<&" | "&>" | "&>>" | ">|"
    )
}

/// Whether a shell segment is a real command, not text in arguments of grep, sed or git
/// (except an explicit `git diff --check`).
pub(crate) fn is_command_segment(raw: &str) -> bool {
    let trimmed = raw.trim_start();
    if trimmed.starts_with('\'')
        || trimmed.starts_with('"')
        || trimmed.starts_with("$'")
        || trimmed.starts_with("$\"")
    {
        return false;
    }
    let words = shell_words(raw);
    let Some(start) = command_start(&words) else {
        return false;
    };
    let Some(program_word) = words.get(start) else {
        return false;
    };
    let program = program_name(program_word);
    if DENIED_PROGRAMS
        .iter()
        .any(|denied| program.eq_ignore_ascii_case(denied))
    {
        return program.eq_ignore_ascii_case("git")
            && words.get(start + 1).is_some_and(|word| word == "diff")
            && words.iter().skip(start + 2).any(|word| word == "--check");
    }
    true
}

/// Splits a shell command on `&&`, `||`, `;`, `|` and newlines, keeping quoted text together
/// and dropping heredoc bodies and their delimiters.
pub(crate) fn split_segments(command: &str) -> Vec<&str> {
    let bytes = command.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    let mut quote: Option<u8> = None;
    let mut heredocs: Vec<(String, bool)> = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && q == b'"' {
                i = (i + 2).min(bytes.len());
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'#' if starts_comment(bytes, i) => {
                while i < bytes.len() && !matches!(bytes[i], b'\n' | b'\r') {
                    i += 1;
                }
            }
            b'\\' => i = (i + 2).min(bytes.len()),
            b'\'' | b'"' => {
                quote = Some(b);
                i += 1;
            }
            b'<' if bytes.get(i + 1) == Some(&b'<') && bytes.get(i + 2) != Some(&b'<') => {
                let mut j = i + 2;
                let strip_tabs = bytes.get(j) == Some(&b'-');
                if strip_tabs {
                    j += 1;
                }
                while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
                let mut delim = String::new();
                let mut dq: Option<u8> = None;
                while j < bytes.len() {
                    let c = bytes[j];
                    if let Some(q) = dq {
                        if c == q {
                            dq = None;
                            j += 1;
                        } else if c == b'\\' && q == b'"' && j + 1 < bytes.len() {
                            delim.push(bytes[j + 1] as char);
                            j += 2;
                        } else {
                            delim.push(c as char);
                            j += 1;
                        }
                        continue;
                    }
                    match c {
                        b'\'' | b'"' => {
                            dq = Some(c);
                            j += 1;
                        }
                        b'\\' if j + 1 < bytes.len() => {
                            delim.push(bytes[j + 1] as char);
                            j += 2;
                        }
                        b' ' | b'\t' | b'\r' | b'\n' | b';' | b'&' | b'|' | b')' | b'<' | b'>' => {
                            break
                        }
                        _ => {
                            delim.push(c as char);
                            j += 1;
                        }
                    }
                }
                if delim.is_empty() {
                    i += 2;
                } else {
                    heredocs.push((delim, strip_tabs));
                    i = j;
                }
            }
            b'&' if bytes.get(i + 1) == Some(&b'&') => {
                out.push(&command[start..i]);
                i += 2;
                start = i;
            }
            b'|' => {
                out.push(&command[start..i]);
                i += if bytes.get(i + 1) == Some(&b'|') {
                    2
                } else {
                    1
                };
                start = i;
            }
            b';' | b'\n' | b'\r' => {
                out.push(&command[start..i]);
                i += 1;
                if b == b'\r' && bytes.get(i) == Some(&b'\n') {
                    i += 1;
                }
                start = i;
                if !heredocs.is_empty() {
                    let mut pos = i;
                    while !heredocs.is_empty() {
                        let (delim, strip_tabs) = heredocs.remove(0);
                        while pos < bytes.len() {
                            let line_end = bytes[pos..]
                                .iter()
                                .position(|&c| c == b'\n')
                                .map_or(bytes.len(), |p| pos + p);
                            let line = &command[pos..line_end];
                            let line = line.strip_suffix('\r').unwrap_or(line);
                            let cmp = if strip_tabs {
                                line.trim_start_matches('\t')
                            } else {
                                line
                            };
                            pos = if line_end < bytes.len() {
                                line_end + 1
                            } else {
                                bytes.len()
                            };
                            if cmp == delim {
                                break;
                            }
                        }
                    }
                    i = pos;
                    start = pos;
                }
            }
            _ => i += 1,
        }
    }
    out.push(&command[start..]);
    out.into_iter().filter(|s| !s.trim().is_empty()).collect()
}

/// Shell-like word splitting of one segment, stripping quotes and handling escapes.
pub(crate) fn shell_words(segment: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut quote: Option<char> = None;
    let mut chars = segment.chars();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
                has = true;
            } else if c == '\\' && q == '"' {
                if let Some(next) = chars.next() {
                    cur.push(next);
                    has = true;
                }
            } else {
                cur.push(c);
                has = true;
            }
        } else {
            match c {
                '\'' | '"' => {
                    quote = Some(c);
                    has = true;
                }
                '\\' => {
                    if let Some(next) = chars.next() {
                        cur.push(next);
                        has = true;
                    }
                }
                '(' | ')' => {
                    if has {
                        words.push(std::mem::take(&mut cur));
                        has = false;
                    }
                }
                c if c.is_whitespace() => {
                    if has {
                        words.push(std::mem::take(&mut cur));
                        has = false;
                    }
                }
                _ => {
                    cur.push(c);
                    has = true;
                }
            }
        }
    }
    if has {
        words.push(cur);
    }
    words
}

pub(crate) fn program_name(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

pub fn is_env_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Where the actual command starts after assignments (`PATH=...`) and launcher prefixes
/// (`timeout`, `env`, `systemd-run ... --`, `npx`).
pub(crate) fn command_start(words: &[String]) -> Option<usize> {
    let mut i = 0;
    loop {
        while i < words.len() && is_env_assignment(&words[i]) {
            i += 1;
        }
        let word = words.get(i)?;
        let program = program_name(word);
        if matches!(program, "do" | "then" | "{" | "}" | "(" | ")") {
            i += 1;
            continue;
        }
        if program == "time" {
            i += 1;
            while i < words.len() && words[i].starts_with('-') {
                i += 1;
            }
            continue;
        }
        if program.eq_ignore_ascii_case("timeout") {
            i += 1;
            while i < words.len() {
                match words[i].as_str() {
                    "-k" | "--kill-after" | "-s" | "--signal" => {
                        i = (i + 2).min(words.len());
                    }
                    word if word.starts_with('-') => i += 1,
                    _ => break,
                }
            }
            if i < words.len() {
                i += 1;
            }
            continue;
        }
        if program.eq_ignore_ascii_case("env") {
            i += 1;
            while i < words.len() && (words[i].starts_with('-') || is_env_assignment(&words[i])) {
                i += 1;
            }
            continue;
        }
        if program.eq_ignore_ascii_case("exec") {
            i += 1;
            continue;
        }
        if ["npx", "bunx", "pnpx"]
            .iter()
            .any(|name| program.eq_ignore_ascii_case(name))
        {
            i += 1;
            while i < words.len() && words[i].starts_with('-') {
                i += 1;
            }
            continue;
        }
        if (program.eq_ignore_ascii_case("pnpm")
            && words
                .get(i + 1)
                .is_some_and(|word| matches!(word.as_str(), "exec" | "dlx")))
            || (program.eq_ignore_ascii_case("yarn")
                && words.get(i + 1).is_some_and(|word| word == "dlx"))
        {
            i += 2;
            while i < words.len() && words[i].starts_with('-') {
                i += 1;
            }
            continue;
        }
        if program.eq_ignore_ascii_case("uv") && words.get(i + 1).is_some_and(|word| word == "run")
        {
            i += 2;
            while i < words.len() && words[i].starts_with('-') {
                let flag = words[i].as_str();
                i += 1;
                if matches!(
                    flag,
                    "--with" | "--python" | "-p" | "--extra" | "--group" | "--package"
                ) && i < words.len()
                {
                    i += 1;
                }
            }
            continue;
        }
        if (program.eq_ignore_ascii_case("poetry")
            && words.get(i + 1).is_some_and(|word| word == "run"))
            || (program.eq_ignore_ascii_case("bundle")
                && words.get(i + 1).is_some_and(|word| word == "exec"))
        {
            i += 2;
            while i < words.len() && words[i].starts_with('-') {
                i += 1;
            }
            continue;
        }
        if program.eq_ignore_ascii_case("nix")
            && words.get(i + 1).is_some_and(|word| word == "develop")
        {
            i += 2;
            while i < words.len() && !matches!(words[i].as_str(), "-c" | "--command") {
                i += 1;
            }
            if i < words.len() {
                i += 1;
            }
            continue;
        }
        if program.eq_ignore_ascii_case("systemd-run") {
            i += 1;
            while i < words.len() && words[i].starts_with('-') {
                let flag = words[i].as_str();
                i += 1;
                if flag == "--" {
                    break;
                }
                if matches!(
                    flag,
                    "-E" | "-p" | "-u" | "--setenv" | "--property" | "--unit"
                ) && i < words.len()
                {
                    i += 1;
                }
            }
            continue;
        }
        return Some(i);
    }
}

/// The unquoted operators joining a command's steps. Redirections (`2>&1`, `&>`, `&>>`, `<&`)
/// join nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Joins {
    pub(crate) pipe: bool,
    pub(crate) or: bool,
    pub(crate) sequence: bool,
    pub(crate) background: bool,
}

pub(crate) fn joins(command: &str) -> Joins {
    let bytes = command.trim().as_bytes();
    let mut out = Joins::default();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if q == b'"' && b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'#' if starts_comment(bytes, i) => {
                while i < bytes.len() && !matches!(bytes[i], b'\n' | b'\r') {
                    i += 1;
                }
            }
            b'\\' => i += 2,
            b'\'' | b'"' => {
                quote = Some(b);
                i += 1;
            }
            b'|' => {
                if bytes.get(i + 1) == Some(&b'|') {
                    out.or = true;
                    i += 2;
                } else {
                    out.pipe = true;
                    i += if bytes.get(i + 1) == Some(&b'&') {
                        2
                    } else {
                        1
                    };
                }
            }
            b'>' if bytes.get(i + 1) == Some(&b'|') => {
                out.pipe = true;
                i += 2;
            }
            b';' | b'\n' | b'\r' => {
                out.sequence = true;
                i += 1;
            }
            b'&' => {
                if bytes.get(i + 1) == Some(&b'&') {
                    i += 2;
                } else if bytes.get(i + 1) == Some(&b'>') {
                    i += if bytes.get(i + 2) == Some(&b'>') {
                        3
                    } else {
                        2
                    };
                } else if i > 0 && matches!(bytes[i - 1], b'>' | b'<') {
                    i += 1;
                } else {
                    out.background = true;
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    if quote.is_some() {
        out.sequence = true;
    }
    out
}

/// The script of a command that is only `bash -c '<script>'`; any other command unchanged.
pub(crate) fn unwrap_shell(command: &str) -> Cow<'_, str> {
    let j = joins(command);
    if j.pipe || j.or || j.sequence || j.background {
        return Cow::Borrowed(command);
    }
    let tokens = command_tokens(command);
    if tokens.len() != 3 {
        return Cow::Borrowed(command);
    }
    if !["bash", "sh", "zsh"]
        .iter()
        .any(|shell| program_name(&tokens[0]).eq_ignore_ascii_case(shell))
    {
        return Cow::Borrowed(command);
    }
    if !matches!(tokens[1].as_str(), "-c" | "-lc") {
        return Cow::Borrowed(command);
    }
    if tokens[2].contains('$') || tokens[2].contains('`') {
        return Cow::Borrowed(command);
    }
    Cow::Owned(tokens[2].clone())
}
