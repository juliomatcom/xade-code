//! Command-line shape and AST gate: only flat `bash -c <script>` (including Claude's known
//! `source ... && eval ... && pwd -P >| ...` envelope) runs in brush; everything else runs in
//! the host shell.

use std::ffi::OsString;

use brush_parser::ast::{self, SourceLocation as _};
use brush_parser::word::{WordPiece, WordPieceWithSource};
use brush_parser::{tokenize_str, unquote_str, Parser, ParserOptions, Token};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellKind {
    Bash,
    Zsh,
}

impl ShellKind {
    pub fn from_argv0(argv0: &std::ffi::OsStr) -> Self {
        let name = std::path::Path::new(argv0)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if name == "zsh" {
            Self::Zsh
        } else {
            Self::Bash
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Zsh => "zsh",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Envelope {
    pub user_cmd: String,
    pub prefix_stage: Option<String>,
    pub pwd_stage: String,
    pub eval_stdin_null: bool,
}

#[derive(Clone, Debug)]
pub enum Action {
    BrushNormal { script: String },
    BrushEnvelope(Envelope),
    Host { record_cmd: String },
}

pub fn host_record_command(args: &[OsString]) -> String {
    for (index, arg) in args.iter().enumerate() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if text.starts_with('-') && !text.starts_with("--") && text[1..].contains('c') {
            if let Some(next) = args.get(index + 1) {
                return next.to_string_lossy().into_owned();
            }
        }
    }
    args.iter()
        .map(|arg| arg.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn classify(kind: ShellKind, args: &[OsString]) -> Action {
    if kind != ShellKind::Bash {
        return Action::Host {
            record_cmd: host_record_command(args),
        };
    }
    let mut index = 0usize;
    while let Some(flag) = args.get(index).and_then(|arg| arg.to_str()) {
        if flag == "--norc" || flag == "--noprofile" {
            index += 1;
        } else {
            break;
        }
    }
    let [flag, script_os] = &args[index..] else {
        return Action::Host {
            record_cmd: host_record_command(args),
        };
    };
    if flag != "-c" {
        return Action::Host {
            record_cmd: host_record_command(args),
        };
    }
    let Some(script) = script_os.to_str() else {
        return Action::Host {
            record_cmd: host_record_command(args),
        };
    };
    let Ok(program) = parse_program(script) else {
        return Action::Host {
            record_cmd: script.to_owned(),
        };
    };

    if let Some(envelope) = extract_envelope(&program, script) {
        let record_cmd = envelope.user_cmd.clone();
        let flat = parse_program(&envelope.user_cmd).is_ok_and(|program| is_flat(&program));
        let mut scripts = Vec::with_capacity(2);
        if let Some(prefix) = envelope.prefix_stage.as_deref() {
            scripts.push(prefix);
        }
        scripts.push(envelope.user_cmd.as_str());
        let snapshots_ok = crate::snapshot::scripts_supported(&scripts);
        if flat && snapshots_ok {
            return Action::BrushEnvelope(envelope);
        }
        return Action::Host { record_cmd };
    }

    if is_flat(&program) && crate::snapshot::scripts_supported(&[script]) {
        Action::BrushNormal {
            script: script.to_owned(),
        }
    } else {
        Action::Host {
            record_cmd: script.to_owned(),
        }
    }
}

pub fn parse_program(source: &str) -> Result<ast::Program, brush_parser::ParseError> {
    let mut parser = Parser::new(
        std::io::BufReader::new(source.as_bytes()),
        &ParserOptions::default(),
    );
    parser.parse_program()
}

fn simple_name(simple: &ast::SimpleCommand) -> Option<String> {
    let word = simple.word_or_name.as_ref()?;
    Some(unquote_str(&word.value))
}

fn simple_has_process_substitution(simple: &ast::SimpleCommand) -> bool {
    fn items_have(items: &[ast::CommandPrefixOrSuffixItem]) -> bool {
        items.iter().any(|item| {
            matches!(
                item,
                ast::CommandPrefixOrSuffixItem::ProcessSubstitution(..)
                    | ast::CommandPrefixOrSuffixItem::IoRedirect(ast::IoRedirect::File(
                        _,
                        _,
                        ast::IoFileRedirectTarget::ProcessSubstitution(..),
                    ))
            )
        })
    }
    simple
        .prefix
        .as_ref()
        .is_some_and(|prefix| items_have(&prefix.0))
        || simple
            .suffix
            .as_ref()
            .is_some_and(|suffix| items_have(&suffix.0))
}

fn is_flat_simple(simple: &ast::SimpleCommand) -> bool {
    if simple_has_process_substitution(simple) {
        return false;
    }
    !matches!(simple_name(simple).as_deref(), Some("eval" | "trap"))
}

fn is_flat_command(command: &ast::Command) -> bool {
    match command {
        ast::Command::Simple(simple) => is_flat_simple(simple),
        ast::Command::Compound(..) | ast::Command::Function(..) => false,
    }
}

fn is_flat_pipeline(pipeline: &ast::Pipeline) -> bool {
    pipeline.timed.is_none() && !pipeline.seq.is_empty() && pipeline.seq.iter().all(is_flat_command)
}

pub fn is_flat(program: &ast::Program) -> bool {
    for complete in &program.complete_commands {
        for ast::CompoundListItem(andor, separator) in &complete.0 {
            if matches!(separator, ast::SeparatorOperator::Async) {
                return false;
            }
            if !is_flat_pipeline(&andor.first) {
                return false;
            }
            for next in &andor.additional {
                let pipeline = match next {
                    ast::AndOr::And(pipeline) | ast::AndOr::Or(pipeline) => pipeline,
                };
                if !is_flat_pipeline(pipeline) {
                    return false;
                }
            }
        }
    }
    true
}

fn single_simple(pipeline: &ast::Pipeline) -> Option<&ast::SimpleCommand> {
    if pipeline.timed.is_some() || pipeline.bang || pipeline.seq.len() != 1 {
        return None;
    }
    match &pipeline.seq[0] {
        ast::Command::Simple(simple) => Some(simple),
        _ => None,
    }
}

fn pieces_are_static(pieces: &[WordPieceWithSource]) -> bool {
    pieces.iter().all(|piece| match &piece.piece {
        WordPiece::Text(_)
        | WordPiece::SingleQuotedText(_)
        | WordPiece::AnsiCQuotedText(_)
        | WordPiece::EscapeSequence(_) => true,
        WordPiece::DoubleQuotedSequence(inner) => pieces_are_static(inner),
        _ => false,
    })
}

fn word_is_static(raw: &str) -> bool {
    brush_parser::word::parse(raw, &ParserOptions::default())
        .is_ok_and(|pieces| pieces_are_static(&pieces))
}

fn allowed_eval_redirect(redirect: &ast::IoRedirect) -> bool {
    matches!(
        redirect,
        ast::IoRedirect::File(
            fd,
            ast::IoFileRedirectKind::Read,
            ast::IoFileRedirectTarget::Filename(word)
        ) if matches!(fd, None | Some(0)) && unquote_str(&word.value) == "/dev/null"
    )
}

fn eval_command(simple: &ast::SimpleCommand) -> Option<(String, bool)> {
    if simple_name(simple).as_deref() != Some("eval") {
        return None;
    }
    let mut stdin_null = false;
    let mut redirects = 0usize;
    if let Some(prefix) = &simple.prefix {
        for item in &prefix.0 {
            match item {
                ast::CommandPrefixOrSuffixItem::IoRedirect(redirect)
                    if allowed_eval_redirect(redirect) =>
                {
                    redirects += 1;
                    stdin_null = true;
                }
                _ => return None,
            }
        }
    }
    let mut words = Vec::new();
    if let Some(suffix) = &simple.suffix {
        for item in &suffix.0 {
            match item {
                ast::CommandPrefixOrSuffixItem::Word(word) => words.push(word),
                ast::CommandPrefixOrSuffixItem::IoRedirect(redirect)
                    if allowed_eval_redirect(redirect) =>
                {
                    redirects += 1;
                    stdin_null = true;
                }
                _ => return None,
            }
        }
    }
    if redirects > 1 || words.len() != 1 {
        return None;
    }
    let word = words[0];
    if !word_is_static(&word.value) {
        return None;
    }
    Some((unquote_str(&word.value), stdin_null))
}

fn pwd_stage_ok(simple: &ast::SimpleCommand) -> bool {
    if simple_name(simple).as_deref() != Some("pwd")
        || simple
            .prefix
            .as_ref()
            .is_some_and(|prefix| !prefix.0.is_empty())
    {
        return false;
    }
    let Some(suffix) = &simple.suffix else {
        return false;
    };
    let mut dash_p = false;
    let mut clobber = false;
    for item in &suffix.0 {
        match item {
            ast::CommandPrefixOrSuffixItem::Word(word) if unquote_str(&word.value) == "-P" => {
                if dash_p {
                    return false;
                }
                dash_p = true;
            }
            ast::CommandPrefixOrSuffixItem::IoRedirect(ast::IoRedirect::File(
                fd,
                ast::IoFileRedirectKind::Clobber,
                ast::IoFileRedirectTarget::Filename(_),
            )) if matches!(fd, None | Some(1)) && !clobber => {
                clobber = true;
            }
            _ => return false,
        }
    }
    dash_p && clobber
}

fn slice_token_range(script: &str, tokens: &[Token], start: usize, end: usize) -> Option<String> {
    let start_offset = tokens.get(start)?.location().start.byte_offset;
    let end_offset = tokens.get(end)?.location().end.byte_offset;
    script.get(start_offset..end_offset).map(str::to_owned)
}

fn extract_envelope(program: &ast::Program, script: &str) -> Option<Envelope> {
    let complete = program.complete_commands.last()?;
    let ast::CompoundListItem(andor, separator) = complete.0.last()?;
    if matches!(separator, ast::SeparatorOperator::Async) {
        return None;
    }
    let pwd_pipeline = match andor.additional.last()? {
        ast::AndOr::And(pipeline) => pipeline,
        ast::AndOr::Or(_) => return None,
    };
    let before_pwd = &andor.additional[..andor.additional.len() - 1];
    let eval_pipeline = if let Some(previous) = before_pwd.last() {
        match previous {
            ast::AndOr::And(pipeline) => pipeline,
            ast::AndOr::Or(_) => return None,
        }
    } else {
        &andor.first
    };
    let eval_simple = single_simple(eval_pipeline)?;
    let pwd_simple = single_simple(pwd_pipeline)?;
    let (user_cmd, eval_stdin_null) = eval_command(eval_simple)?;
    if !pwd_stage_ok(pwd_simple) {
        return None;
    }

    let tokens = tokenize_str(script).ok()?;
    let eval_start = eval_simple
        .word_or_name
        .as_ref()?
        .location()?
        .start
        .byte_offset;
    let ands = tokens
        .iter()
        .enumerate()
        .filter_map(|(index, token)| {
            matches!(token, Token::Operator(op, _) if op == "&&").then_some(index)
        })
        .collect::<Vec<_>>();
    let last_and = *ands.last()?;
    let pwd_start = last_and + 1;
    let mut pwd_end = tokens.len().checked_sub(1)?;
    while pwd_end > pwd_start
        && matches!(&tokens[pwd_end], Token::Operator(op, _) if op == "\n" || op == "\r\n")
    {
        pwd_end -= 1;
    }
    let pwd_stage = slice_token_range(script, &tokens, pwd_start, pwd_end)?;

    let prefix_and = ands
        .iter()
        .copied()
        .rev()
        .find(|index| tokens[*index].location().start.byte_offset < eval_start);
    let prefix_stage = match prefix_and {
        Some(index) if index > 0 => Some(slice_token_range(script, &tokens, 0, index - 1)?),
        _ => None,
    };
    Some(Envelope {
        user_cmd,
        prefix_stage,
        pwd_stage,
        eval_stdin_null,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classify_script(script: &str) -> Action {
        classify(
            ShellKind::Bash,
            &[OsString::from("-c"), OsString::from(script)],
        )
    }

    fn escape_single(text: &str) -> String {
        format!("'{}'", text.replace('\'', "'\\''"))
    }

    #[test]
    fn flat_scripts_and_control_syntax_are_split_correctly() {
        assert!(matches!(
            classify_script("echo hi | cat"),
            Action::BrushNormal { .. }
        ));
        assert!(matches!(
            classify_script("sleep 1 & echo hi"),
            Action::Host { .. }
        ));
        assert!(matches!(
            classify_script("for i in 1 2; do echo $i; done"),
            Action::Host { .. }
        ));
        assert!(matches!(
            classify_script("f() { echo hi; }; f"),
            Action::Host { .. }
        ));
        assert!(matches!(classify_script("(echo hi)"), Action::Host { .. }));
        assert!(matches!(
            classify_script("eval 'echo hi'"),
            Action::Host { .. }
        ));
        assert!(matches!(
            classify_script("trap 'echo bye' EXIT"),
            Action::Host { .. }
        ));
        assert!(matches!(
            classify(
                ShellKind::Zsh,
                &[OsString::from("-c"), OsString::from("echo hi")]
            ),
            Action::Host { .. }
        ));
    }

    #[test]
    fn copilot_runtime_flags_before_dash_c_are_skipped() {
        for args in [
            vec!["--norc", "-c", "echo hi"],
            vec!["--noprofile", "-c", "echo hi"],
            vec!["--norc", "--noprofile", "-c", "echo hi"],
            vec!["--noprofile", "--norc", "-c", "echo hi"],
        ] {
            let args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
            match classify(ShellKind::Bash, &args) {
                Action::BrushNormal { script } => assert_eq!(script, "echo hi"),
                other => panic!("expected brush normal for {args:?}, got {other:?}"),
            }
        }
        for args in [
            vec!["-l", "-c", "echo hi"],
            vec!["--norc", "-l", "-c", "echo hi"],
        ] {
            let args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
            assert!(
                matches!(classify(ShellKind::Bash, &args), Action::Host { .. }),
                "login shell should stay on host: {args:?}"
            );
        }
    }

    #[test]
    fn claude_envelope_extracts_the_eval_command() {
        let user_cmd = "echo 'hi' | tr a-z A-Z";
        let script = format!(
            "source /tmp/snapshot.sh && eval {} < /dev/null && pwd -P >| /tmp/cwd\n",
            escape_single(user_cmd)
        );
        match classify_script(&script) {
            Action::BrushEnvelope(envelope) => {
                assert_eq!(envelope.user_cmd, user_cmd);
                assert_eq!(
                    envelope.prefix_stage.as_deref(),
                    Some("source /tmp/snapshot.sh")
                );
                assert_eq!(envelope.pwd_stage, "pwd -P >| /tmp/cwd");
                assert!(envelope.eval_stdin_null);
            }
            other => panic!("expected envelope, got {other:?}"),
        }
    }

    #[test]
    fn claude_envelope_matches_from_end_with_opaque_prefix() {
        let user_cmd = "echo hi";
        let script = format!(
            "source /tmp/snap.sh 2>/dev/null || true && \\builtin shopt -u extglob failglob 2>/dev/null || true && {{ \\builtin unalias -- x; \\builtin unset -f -- x; }} >/dev/null 2>&1 || true && eval {} < /dev/null && pwd -P >| /tmp/cwd",
            escape_single(user_cmd)
        );
        match classify_script(&script) {
            Action::BrushEnvelope(envelope) => {
                assert_eq!(envelope.user_cmd, user_cmd);
                assert!(envelope
                    .prefix_stage
                    .as_deref()
                    .unwrap()
                    .contains("source /tmp/snap.sh 2>/dev/null || true"));
                assert_eq!(envelope.pwd_stage, "pwd -P >| /tmp/cwd");
            }
            other => panic!("expected envelope, got {other:?}"),
        }

        for bad_eval in [
            "eval \"$CMDX\" && pwd -P >| /tmp/cwd",
            "eval 'echo hi' > /tmp/out && pwd -P >| /tmp/cwd",
            "eval 'echo hi' 2>/dev/null && pwd -P >| /tmp/cwd",
            "eval 'echo hi' && pwd -P >| /tmp/cwd > /tmp/other",
        ] {
            let script = format!("source /tmp/snap.sh && {bad_eval}");
            assert!(
                matches!(classify_script(&script), Action::Host { .. }),
                "{bad_eval}"
            );
        }
    }

    #[test]
    fn claude_envelope_with_non_flat_user_command_falls_back_to_host() {
        let user_cmd = "sleep 1 & echo hi";
        let script = format!(
            "source /tmp/snapshot.sh && eval {} < /dev/null && pwd -P >| /tmp/cwd",
            escape_single(user_cmd)
        );
        match classify_script(&script) {
            Action::Host { record_cmd } => assert_eq!(record_cmd, user_cmd),
            other => panic!("expected host, got {other:?}"),
        }
    }
}
