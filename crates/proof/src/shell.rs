//! Shell command parsing helpers for the proof engine.

use crate::detect::DENIED_PROGRAMS;
use crate::parser;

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

pub fn starts_with_ci(s: &str, prefix: &str) -> bool {
    s.as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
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
    let command = parser::unwrap_shell(raw).into_owned();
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

/// Whether shell tokens name a real command, not text in arguments of grep, sed or git
/// (except an explicit `git diff --check`).
pub(crate) fn is_command_tokens(tokens: &[String]) -> bool {
    let Some(first) = tokens.first() else {
        return false;
    };
    let program = program_name(first);
    if DENIED_PROGRAMS
        .iter()
        .any(|denied| program.eq_ignore_ascii_case(denied))
    {
        return program.eq_ignore_ascii_case("git")
            && tokens.get(1).is_some_and(|word| word == "diff")
            && tokens.iter().skip(2).any(|word| word == "--check");
    }
    true
}

pub(crate) fn program_name(word: &str) -> &str {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let Some(stem_len) = name.len().checked_sub(4) else {
        return name;
    };
    let (Some(stem), Some(extension)) = (name.get(..stem_len), name.get(stem_len..)) else {
        return name;
    };
    if [".exe", ".cmd", ".bat"]
        .iter()
        .any(|suffix| extension.eq_ignore_ascii_case(suffix))
    {
        stem
    } else {
        name
    }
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
