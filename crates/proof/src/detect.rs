//! Detecting and classifying shell checks.

use xade_core::ProviderId;

use crate::observe::{exit_verdict, structured_exit_code};
use crate::shell::{
    command_start, is_env_assignment, is_shell_tool, joins, program_name, shell_command,
    shell_words, split_segments, strip_comment, unwrap_shell,
};

/// What a shell command was checking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CheckKind {
    Build,
    Tests,
}

/// What the command itself said, before freshness is considered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CheckOutcome {
    Failed,
    Passed,
    Ran,
    /// A background command that has not ended.
    Running,
    /// A background command that ended with no result: interrupted, or its session closed.
    Stopped,
}

/// Classifies a shell tool invocation as a build/test check. `None` for other tools, commands
/// outside the categories, or a payload without a command.
pub(crate) fn classify_check(
    provider: ProviderId,
    tool_name: &str,
    payload_json: &str,
    result_text: &str,
    is_error: bool,
) -> Option<(CheckKind, CheckOutcome, String)> {
    classify_check_structured(
        provider,
        tool_name,
        payload_json,
        result_text,
        is_error,
        None,
    )
}

pub(crate) fn classify_check_structured(
    provider: ProviderId,
    tool_name: &str,
    payload_json: &str,
    result_text: &str,
    is_error: bool,
    structured_json: Option<&str>,
) -> Option<(CheckKind, CheckOutcome, String)> {
    if !is_shell_tool(tool_name) {
        return None;
    }
    let payload: serde_json::Value = serde_json::from_str(payload_json).ok()?;
    let raw = shell_command(&payload)?;
    let command = unwrap_shell(raw).into_owned();
    let background = payload
        .get("run_in_background")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let (kind, runner) = detect_command(&command)?;
    if is_error || structured_exit_code(structured_json).is_some_and(|code| code != 0) {
        return Some((kind, CheckOutcome::Failed, command));
    }
    if background || xade_core::is_background_result(structured_json) {
        return Some((kind, CheckOutcome::Ran, command));
    }
    if let Some(outcome) = exit_verdict(provider, &command, result_text, structured_json) {
        return Some((kind, outcome, command));
    }
    let outcome = if has_failure_marker(runner, result_text) {
        CheckOutcome::Failed
    } else if has_success_marker(kind, runner, result_text) {
        CheckOutcome::Passed
    } else {
        CheckOutcome::Ran
    };
    Some((kind, outcome, command))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Runner {
    Cargo,
    Pytest,
    JsTest,
    Go,
    Unknown,
}

pub(crate) const DENIED_PROGRAMS: &[&str] = &[
    "rg", "grep", "echo", "cat", "sed", "git", "printf", "awk", "perl", "find", "ls", "head",
    "tail", "tee", "cut", "sort", "tr", "xargs",
];

pub(crate) fn detected_segment(command: &str) -> Option<(&str, (CheckKind, Runner))> {
    let mut first = None;
    let mut tests = None;
    for segment in split_segments(command) {
        let Some(found) = segment_detect(segment) else {
            continue;
        };
        if found.0 == CheckKind::Tests && tests.is_none() {
            tests = Some((segment, found));
        }
        if first.is_none() {
            first = Some((segment, found));
        }
    }
    tests.or(first)
}

pub(crate) fn detect_command(command: &str) -> Option<(CheckKind, Runner)> {
    detected_segment(command).map(|(_, found)| found)
}

/// Whether the command runs a recognizable check.
pub fn is_check(command: &str) -> bool {
    detect_command(command).is_some()
}

/// The shell segment holding the detected check, for row names.
pub(crate) fn detected_check_segment(command: &str) -> Option<&str> {
    detected_segment(command).map(|(segment, _)| segment)
}

/// The check kind and runner of one shell segment, if it is a build/test command.
pub(crate) fn segment_detect(segment: &str) -> Option<(CheckKind, Runner)> {
    let segment = strip_comment(segment);
    let trimmed = segment.trim_start();
    if trimmed.starts_with('\'')
        || trimmed.starts_with('"')
        || trimmed.starts_with("$'")
        || trimmed.starts_with("$\"")
    {
        return None;
    }
    let words = shell_words(segment);
    let start = command_start(&words)?;
    let program_word = words.get(start)?;
    let program = program_name(program_word);
    if DENIED_PROGRAMS
        .iter()
        .any(|denied| program.eq_ignore_ascii_case(denied))
    {
        return None;
    }
    let segment_words = &words[start..];
    // Real shell calls to the app's own CLI are not checks on Windows; MCP-synthesized
    // `xade check` observations are marked by the observer directly.
    if cfg!(windows) && xade_cli_check(segment_words).is_some() {
        return None;
    }
    segment_check(segment_words)
}

/// The check kind of an `xade check` or `xade fmt --check` CLI call.
fn xade_cli_check(words: &[String]) -> Option<CheckKind> {
    let at = |i: usize| words.get(i).map(String::as_str);
    if !at(0).is_some_and(|word| program_name(word).eq_ignore_ascii_case("xade")) {
        return None;
    }
    let subcommand = at(1)?;
    if subcommand == "check" {
        let mut options_done = false;
        let mut paths = 0usize;
        for word in words.iter().skip(2) {
            if !options_done {
                if word == "--" {
                    options_done = true;
                    continue;
                }
                if word == "-h" || word == "--help" {
                    return None;
                }
                if word.starts_with('-') && word != "-" {
                    return None;
                }
            }
            paths += 1;
        }
        return (paths > 0).then_some(CheckKind::Build);
    }
    if subcommand == "fmt" {
        let mut check_only = false;
        let mut options_done = false;
        let mut paths = 0usize;
        for word in words.iter().skip(2) {
            if !options_done {
                if word == "--" {
                    options_done = true;
                    continue;
                }
                if word == "-h" || word == "--help" {
                    return None;
                }
                if word == "--check" {
                    check_only = true;
                    continue;
                }
                if word.starts_with('-') && word != "-" {
                    return None;
                }
            }
            paths += 1;
        }
        return (check_only && paths > 0).then_some(CheckKind::Build);
    }
    None
}

/// Whether `bash`/`sh` with `-n` syntax-checks a script path (never `-c` or bare `-n`).
fn shell_syntax_check(words: &[String]) -> bool {
    let mut i = 1;
    let mut noexec = false;
    while let Some(word) = words.get(i) {
        if word == "--" {
            i += 1;
            break;
        }
        let Some(flags) = word.strip_prefix('-') else {
            break;
        };
        if flags.is_empty() {
            break;
        }
        if flags.starts_with('-') {
            i += 1;
            continue;
        }
        if flags.contains('c') {
            return false;
        }
        if flags.contains('n') {
            noexec = true;
        }
        i += 1;
    }
    noexec && words.len() > i
}

pub(crate) fn segment_check(words: &[String]) -> Option<(CheckKind, Runner)> {
    if words
        .iter()
        .any(|word| matches!(word.as_str(), "--version" | "--help"))
    {
        return None;
    }
    let at = |i: usize| words.get(i).map(String::as_str);
    let is = |i: usize, word: &str| at(i).is_some_and(|t| t.eq_ignore_ascii_case(word));
    let has = |name: &str| words.iter().skip(1).any(|word| word == name);
    let has_any = |names: &[&str]| names.iter().any(|name| has(name));
    let script_kind = |index: usize| match at(index)?.to_ascii_lowercase().as_str() {
        "test" | "e2e" => Some(CheckKind::Tests),
        "build" | "lint" | "typecheck" | "check" | "format:check" => Some(CheckKind::Build),
        _ => None,
    };
    let program = program_name(at(0)?);
    if program.eq_ignore_ascii_case("cargo") {
        let mut j = 1;
        while at(j).is_some_and(|word| word.starts_with('+')) {
            j += 1;
        }
        if is(j, "test") {
            return Some((CheckKind::Tests, Runner::Cargo));
        }
        if is(j, "nextest") && is(j + 1, "run") {
            return Some((CheckKind::Tests, Runner::Cargo));
        }
        if ["build", "check", "clippy"]
            .into_iter()
            .any(|word| is(j, word))
        {
            return Some((CheckKind::Build, Runner::Cargo));
        }
        if is(j, "fmt") && has("--check") {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("pytest") {
        return Some((CheckKind::Tests, Runner::Pytest));
    } else if program.eq_ignore_ascii_case("jest") || program.eq_ignore_ascii_case("vitest") {
        return Some((CheckKind::Tests, Runner::JsTest));
    } else if program.starts_with("python") && is(1, "-m") {
        if is(2, "pytest") {
            return Some((CheckKind::Tests, Runner::Pytest));
        }
        if is(2, "jest") || is(2, "vitest") {
            return Some((CheckKind::Tests, Runner::JsTest));
        }
        if is(2, "unittest") {
            return Some((CheckKind::Tests, Runner::Unknown));
        }
        if words.len() > 2 {
            return segment_check(&words[2..]);
        }
    } else if program.eq_ignore_ascii_case("unittest") {
        return Some((CheckKind::Tests, Runner::Unknown));
    } else if ["npm", "pnpm", "yarn", "bun"]
        .iter()
        .any(|name| program.eq_ignore_ascii_case(name))
    {
        let lower = program.to_ascii_lowercase();
        if is(1, "run") {
            if let Some(kind) = script_kind(2) {
                return Some((kind, Runner::Unknown));
            }
        } else if (lower == "bun" || lower == "npm") && is(1, "test") {
            return Some((CheckKind::Tests, Runner::Unknown));
        } else if lower == "pnpm" || lower == "yarn" {
            if let Some(kind) = script_kind(1) {
                return Some((kind, Runner::Unknown));
            }
        }
    } else if ["rspec", "phpunit", "playwright", "cypress"]
        .into_iter()
        .any(|word| program.eq_ignore_ascii_case(word))
        || (program.eq_ignore_ascii_case("gh")
            // Without `--exit-status`, `gh run watch` exits 0 for a failed run.
            && ((is(1, "run") && is(2, "watch") && words.iter().any(|w| w == "--exit-status"))
                || (is(1, "pr") && is(2, "checks"))))
    {
        return Some((CheckKind::Tests, Runner::Unknown));
    } else if program.eq_ignore_ascii_case("go") {
        if is(1, "test") {
            return Some((CheckKind::Tests, Runner::Go));
        }
        if is(1, "build") {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("deno") {
        if is(1, "test") {
            return Some((CheckKind::Tests, Runner::Unknown));
        }
        if ["check", "lint"].into_iter().any(|word| is(1, word)) || (is(1, "fmt") && has("--check"))
        {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("eslint") {
        if !has("--fix") {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("biome") {
        if ["check", "lint", "ci"].into_iter().any(|word| is(1, word))
            && !has_any(&["--write", "--fix", "--apply", "--apply-unsafe"])
        {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("prettier") {
        if (has("--check") || has("-c")) && !has_any(&["--write", "-w"]) {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("ruff") {
        if is(1, "check") && !has("--fix") && !has("--exit-zero") {
            return Some((CheckKind::Build, Runner::Unknown));
        }
        if is(1, "format") && (has("--check") || has("--diff")) {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if ["mypy", "pyright"]
        .iter()
        .any(|name| program.eq_ignore_ascii_case(name))
    {
        return Some((CheckKind::Build, Runner::Unknown));
    } else if program.eq_ignore_ascii_case("golangci-lint") {
        if is(1, "run") && !has("--fix") {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("rubocop") {
        if !has_any(&["-a", "-A", "--autocorrect", "--autocorrect-all"]) {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if ["dotnet", "bazel", "swift"]
        .iter()
        .any(|name| program.eq_ignore_ascii_case(name))
    {
        if is(1, "test") {
            return Some((CheckKind::Tests, Runner::Unknown));
        }
        if is(1, "build") {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("mix") {
        if is(1, "test") {
            return Some((CheckKind::Tests, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("zig") {
        if is(1, "test") {
            return Some((CheckKind::Tests, Runner::Unknown));
        }
        if is(1, "build") {
            let kind = if words.iter().skip(2).any(|word| word == "test") {
                CheckKind::Tests
            } else {
                CheckKind::Build
            };
            return Some((kind, Runner::Unknown));
        }
    } else if ["mvn", "mvnw"]
        .iter()
        .any(|name| program.eq_ignore_ascii_case(name))
    {
        if words
            .iter()
            .skip(1)
            .any(|word| matches!(word.as_str(), "test" | "verify"))
        {
            return Some((CheckKind::Tests, Runner::Unknown));
        }
        if words
            .iter()
            .skip(1)
            .any(|word| matches!(word.as_str(), "package" | "compile"))
        {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if ["gradle", "gradlew"]
        .iter()
        .any(|name| program.eq_ignore_ascii_case(name))
    {
        if words
            .iter()
            .skip(1)
            .any(|word| matches!(word.as_str(), "test" | "check"))
        {
            return Some((CheckKind::Tests, Runner::Unknown));
        }
        if words.iter().skip(1).any(|word| word == "build") {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("just") {
        if let Some(recipe) = words.iter().skip(1).find(|word| !word.starts_with('-')) {
            let recipe = recipe.to_ascii_lowercase();
            if matches!(recipe.as_str(), "test" | "e2e") {
                return Some((CheckKind::Tests, Runner::Unknown));
            }
            if matches!(
                recipe.as_str(),
                "lint" | "check" | "build" | "typecheck" | "fmt-check"
            ) {
                return Some((CheckKind::Build, Runner::Unknown));
            }
        }
    } else if program.eq_ignore_ascii_case("xade") {
        if let Some(kind) = xade_cli_check(words) {
            return Some((kind, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("actionlint") {
        if !has_any(&["-version", "-h", "-help", "-init-config"]) {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("shellcheck") {
        if !has_any(&["-V", "--list-optional"]) {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("rumdl") {
        let fail_on_never = words
            .windows(2)
            .any(|pair| pair[0] == "--fail-on" && pair[1].eq_ignore_ascii_case("never"))
            || words.iter().skip(1).any(|word| {
                word.strip_prefix("--fail-on=")
                    .is_some_and(|value| value.eq_ignore_ascii_case("never"))
            });
        if is(1, "check") && !has_any(&["--fix", "-h"]) && !fail_on_never {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if ["bash", "sh"]
        .iter()
        .any(|name| program.eq_ignore_ascii_case(name))
    {
        if shell_syntax_check(words) {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if ["tsc", "make", "rustc", "xcodebuild"]
        .into_iter()
        .any(|word| program.eq_ignore_ascii_case(word))
        || (program.eq_ignore_ascii_case("cmake") && is(1, "--build"))
    {
        return Some((CheckKind::Build, Runner::Unknown));
    }
    None
}

pub(crate) fn nonzero_failed_in_line(line: &str) -> bool {
    let bytes = line.as_bytes();
    let needle = b"failed";
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] != needle {
            i += 1;
            continue;
        }
        let after = i + needle.len();
        // `failed:` is prose (`kill: ... failed: No such process`), not a count.
        let mut after_spaces = after;
        while after_spaces < bytes.len() && matches!(bytes[after_spaces], b' ' | b'\t') {
            after_spaces += 1;
        }
        if bytes.get(after) == Some(&b':') || bytes.get(after_spaces) == Some(&b':') {
            i = after;
            continue;
        }
        // If `failed` is followed by a number (`failed 2`, `failed=0`), that number belongs to it.
        let mut j = after_spaces;
        if bytes.get(j) == Some(&b'=') {
            j += 1;
        }
        if j < bytes.len() && bytes[j].is_ascii_digit() {
            let start = j;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            let count = std::str::from_utf8(&bytes[start..j])
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            if count > 0 {
                return true;
            }
            i = after;
            continue;
        }
        // Otherwise use the number before `failed` (`10 failed`, `0 failed`).
        let mut j = i;
        while j > 0 && matches!(bytes[j - 1], b' ' | b'\t') {
            j -= 1;
        }
        let end = j;
        while j > 0 && bytes[j - 1].is_ascii_digit() {
            j -= 1;
        }
        if j < end {
            let count = std::str::from_utf8(&bytes[j..end])
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            if count > 0 {
                return true;
            }
        }
        i = after;
    }
    false
}

pub(crate) fn nonzero_failed(text: &str) -> bool {
    text.lines().any(nonzero_failed_in_line)
}

pub(crate) fn line_has_nonzero_failed(text: &str, prefix: &str) -> bool {
    text.lines()
        .any(|line| line.contains(prefix) && nonzero_failed_in_line(line))
}

pub(crate) fn has_uppercase_failed(text: &str) -> bool {
    text.split_whitespace()
        .any(|word| word.trim_matches(|c: char| !c.is_ascii_alphanumeric()) == "FAILED")
}

pub(crate) fn has_error_line(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim_start();
        line.starts_with("error:") || line.starts_with("error[")
    })
}

pub(crate) fn has_failure_marker(runner: Runner, text: &str) -> bool {
    match runner {
        Runner::Cargo => {
            has_error_line(text)
                || text.contains("test result: FAILED")
                || has_uppercase_failed(text)
                || text.contains("could not compile")
                || text.contains("error: could not compile")
                || text.contains("error: test failed")
                || text.contains("error[E")
                || text.contains("error: aborting due to")
                || nonzero_failed(text)
        }
        Runner::Pytest => {
            text.contains("=== FAILURES ===")
                || text.contains("FAILED ")
                || has_uppercase_failed(text)
                || nonzero_failed(text)
        }
        Runner::JsTest => {
            text.contains("FAIL ")
                || line_has_nonzero_failed(text, "Test Files")
                || line_has_nonzero_failed(text, "Tests:")
        }
        Runner::Go | Runner::Unknown => false,
    }
}

pub(crate) fn has_success_marker(kind: CheckKind, runner: Runner, text: &str) -> bool {
    match runner {
        Runner::Cargo => match kind {
            CheckKind::Build => text.contains("Finished "),
            CheckKind::Tests => {
                text.contains("test result: ok.")
                    && !nonzero_failed(text)
                    && !text.contains("panicked at")
            }
        },
        Runner::Pytest => text.contains(" passed") && !nonzero_failed(text),
        Runner::JsTest => {
            !nonzero_failed(text)
                && (line_has(text, "Test Files", " passed") || line_has(text, "Tests:", " passed"))
        }
        Runner::Go | Runner::Unknown => false,
    }
}

pub(crate) fn ran_zero_tests(runner: Runner, output: &str) -> bool {
    match runner {
        Runner::Cargo => {
            let mut lines = 0usize;
            let mut passed = 0u64;
            for line in output.lines().filter(|line| line.contains("test result:")) {
                lines += 1;
                let tail = line
                    .split_once("test result:")
                    .map_or(line, |(_, tail)| tail);
                let Some(count) = tail.split_once(" passed").and_then(|(before, _)| {
                    let digits: String = before
                        .trim_end()
                        .chars()
                        .rev()
                        .take_while(|c| c.is_ascii_digit())
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect();
                    (!digits.is_empty())
                        .then(|| digits.parse::<u64>().ok())
                        .flatten()
                }) else {
                    return false;
                };
                passed += count;
            }
            lines > 0 && passed == 0
        }
        Runner::Go => {
            let mut zero = false;
            for line in output.lines() {
                if line.contains("[no tests to run]") || line.contains("[no test files]") {
                    zero = true;
                }
                if line.starts_with("ok") && !line.contains("[no tests to run]") {
                    return false;
                }
            }
            zero
        }
        Runner::Pytest | Runner::JsTest | Runner::Unknown => false,
    }
}

pub(crate) fn line_has(text: &str, prefix: &str, needle: &str) -> bool {
    text.lines()
        .any(|line| line.contains(prefix) && line.contains(needle))
}

pub(crate) fn step_hides_exit(step: &str) -> bool {
    let words = shell_words(step);
    let Some(start) = command_start(&words) else {
        return false;
    };
    let Some(program_word) = words.get(start) else {
        return false;
    };
    if program_word == "!" {
        return true;
    }
    let program = program_name(program_word);
    if ["eval", "ssh", "cmd", "powershell", "pwsh"]
        .iter()
        .any(|name| program.eq_ignore_ascii_case(name))
    {
        return true;
    }
    for (i, word) in words.iter().enumerate() {
        let name = program_name(word);
        if ["bash", "sh", "zsh", "dash", "fish"]
            .iter()
            .any(|shell| name.eq_ignore_ascii_case(shell))
            && words[i + 1..].iter().any(|later| {
                later.starts_with('-')
                    && !later.starts_with("--")
                    && later.len() > 1
                    && later[1..].chars().any(|c| c == 'c')
            })
        {
            return true;
        }
    }
    false
}

/// Whether the command's one recognized check is its last step, reached by `;`, `&&` or newlines,
/// so the command's exit code is that check's.
pub(crate) fn ends_in_its_only_check(command: &str) -> bool {
    let j = joins(command);
    if j.pipe || j.or || j.background {
        return false;
    }
    match split_segments(command).split_last() {
        Some((last, earlier)) => {
            segment_detect(last).is_some()
                && earlier.iter().all(|step| segment_detect(step).is_none())
        }
        None => false,
    }
}

/// No pipe, `||`, semicolon, lone ampersand, newline or exit-hiding step; `&&` is allowed.
pub(crate) fn unmasked(command: &str) -> bool {
    let j = joins(command);
    if j.pipe || j.or || j.sequence || j.background {
        return false;
    }
    split_segments(command)
        .into_iter()
        .all(|step| !step_hides_exit(step))
}

/// A short form of a shell command, for an observed check with no model name: the detected
/// check segment, past env assignments and wrappers.
pub fn short_command(command: &str) -> String {
    let segment = detected_check_segment(command)
        .unwrap_or_else(|| command.split('|').next().unwrap_or(command))
        .trim();
    let words = shell_words(segment);
    let start = command_start(&words).unwrap_or(0);
    let mut words = words[start..]
        .iter()
        .filter(|word| !is_env_assignment(word));
    let Some(first) = words.next() else {
        return String::new();
    };
    let program = first.rsplit('/').next().unwrap_or(first);
    let mut parts = vec![first.to_string()];
    let next = words.next();
    match program {
        "npm" | "pnpm" | "yarn" | "bun" => match next.map(String::as_str) {
            Some("run") => {
                parts.push("run".into());
                if let Some(script) = words.next() {
                    parts.push(script.to_string());
                }
            }
            Some(other) => parts.push(other.to_string()),
            None => {}
        },
        "python" | "python3" if next.map(String::as_str) == Some("-m") => {
            if let Some(module) = words.next() {
                return module.to_string();
            }
        }
        _ => {
            if let Some(word) = next.filter(|word| !word.starts_with('-')) {
                parts.push(word.to_string());
            }
        }
    }
    parts.join(" ")
}
