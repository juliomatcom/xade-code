//! Detecting and classifying shell checks.

use crate::parser;
use crate::shell::{is_command_tokens, program_name};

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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Runner {
    Cargo,
    Pytest,
    Unittest,
    JsTest,
    Go,
    Unknown,
}

pub(crate) const DENIED_PROGRAMS: &[&str] = &[
    "rg", "grep", "echo", "cat", "sed", "git", "printf", "awk", "perl", "find", "ls", "head",
    "tail", "tee", "cut", "sort", "tr", "xargs",
];

fn detected_command(command: &str) -> Option<(Vec<String>, (CheckKind, Runner))> {
    let parsed = parser::parse_command_or_fallback(command);
    let mut first = None;
    let mut tests = None;
    for segment in parsed.segments {
        if !is_command_tokens(&segment.tokens) {
            continue;
        }
        // Real shell calls to the app's own CLI are not checks on Windows; MCP `xade_check`
        // observations are marked by the observer directly.
        if cfg!(windows) && xade_cli_check(&segment.tokens).is_some() {
            continue;
        }
        let Some(found) = segment_check(&segment.tokens) else {
            continue;
        };
        if found.0 == CheckKind::Tests && tests.is_none() {
            tests = Some((segment.tokens, found));
            continue;
        }
        if first.is_none() {
            first = Some((segment.tokens, found));
        }
    }
    tests.or(first)
}

pub(crate) fn detect_command(command: &str) -> Option<(CheckKind, Runner)> {
    detected_command(command).map(|(_, found)| found)
}

/// Whether the command runs a recognizable check.
pub fn is_check(command: &str) -> bool {
    detect_command(command).is_some()
}

/// Whether the command runs a recognizable test check.
pub fn is_test_command(command: &str) -> bool {
    detect_command(command).is_some_and(|(kind, _)| kind == CheckKind::Tests)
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
            return Some((CheckKind::Tests, Runner::Unittest));
        }
        if words.len() > 2 {
            return segment_check(&words[2..]);
        }
    } else if program.eq_ignore_ascii_case("unittest") {
        return Some((CheckKind::Tests, Runner::Unittest));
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

fn result_count(tail: &str, label: &str) -> Option<u64> {
    let needle = format!(" {label}");
    let (before, _) = tail.split_once(&needle)?;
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
}

pub(crate) fn ran_zero_tests(runner: Runner, output: &str) -> bool {
    match runner {
        Runner::Cargo => {
            let mut lines = 0usize;
            let mut passed = 0u64;
            let mut failed = 0u64;
            for line in output.lines().filter(|line| line.contains("test result:")) {
                lines += 1;
                let tail = line
                    .split_once("test result:")
                    .map_or(line, |(_, tail)| tail);
                let Some(passed_count) = result_count(tail, "passed") else {
                    return false;
                };
                let Some(failed_count) = result_count(tail, "failed") else {
                    return false;
                };
                passed += passed_count;
                failed += failed_count;
            }
            lines > 0 && passed == 0 && failed == 0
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
        Runner::Unittest => output
            .lines()
            .any(|line| line.trim_start().starts_with("Ran 0 tests")),
        Runner::Pytest | Runner::JsTest | Runner::Unknown => false,
    }
}

/// A short form of a shell command, for an observed check with no model name: the detected
/// check segment, past env assignments and wrappers.
pub fn short_command(command: &str) -> String {
    let words = detected_command(command)
        .map(|(tokens, _)| tokens)
        .or_else(|| {
            parser::parse_command_or_fallback(command)
                .segments
                .into_iter()
                .next()
                .map(|segment| segment.tokens)
        })
        .unwrap_or_default();
    let Some(first) = words.first() else {
        return String::new();
    };
    let program = program_name(first);
    let mut parts = vec![first.clone()];
    let mut words = words[1..].iter();
    let next = words.next();
    match program {
        "npm" | "pnpm" | "yarn" | "bun" => match next.map(String::as_str) {
            Some("run") => {
                parts.push("run".into());
                if let Some(script) = words.next() {
                    parts.push(script.clone());
                }
            }
            Some(other) => parts.push(other.to_string()),
            None => {}
        },
        "python" | "python3" if next.map(String::as_str) == Some("-m") => {
            if let Some(module) = words.next() {
                return module.clone();
            }
        }
        _ => {
            if let Some(word) = next.filter(|word| !word.starts_with('-')) {
                parts.push(word.clone());
            }
        }
    }
    parts.join(" ")
}
