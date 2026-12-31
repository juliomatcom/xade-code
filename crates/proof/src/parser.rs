//! `brush-parser` adapter: structured shell segments, operators and control-flow flags.

use std::borrow::Cow;
use std::io::BufReader;

use brush_parser::ast::{self, CompoundCommand, SeparatorOperator, SourceLocation as _};
use brush_parser::{tokenize_str, unquote_str, Parser, ParserOptions, Token};

use crate::shell::{command_start, is_env_assignment, program_name};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ParsedOperator {
    And,
    Or,
    Pipe,
    Sequence,
    Background,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ParseFlags {
    pub has_and: bool,
    pub has_or: bool,
    pub has_pipe: bool,
    pub has_sequence: bool,
    pub has_background: bool,
    pub has_control_flow: bool,
    pub has_subshell: bool,
    pub has_function: bool,
    pub has_negation: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedSegment {
    /// Normalized command tokens: no redirections, environment assignments or launcher prefix.
    pub tokens: Vec<String>,
    /// Subshell nesting depth of the segment.
    pub depth: i32,
    /// Byte span of the segment in the source command, when known.
    pub span: Option<(usize, usize)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ParsedCommand {
    pub segments: Vec<ParsedSegment>,
    pub operators: Vec<ParsedOperator>,
    pub flags: ParseFlags,
}

impl ParsedCommand {
    /// A single simple pipeline with no joining operators, control flow, subshell, function or
    /// negation.
    pub(crate) fn is_single_simple(&self) -> bool {
        self.segments.len() == 1
            && self.operators.is_empty()
            && !self.flags.has_and
            && !self.flags.has_or
            && !self.flags.has_pipe
            && !self.flags.has_sequence
            && !self.flags.has_background
            && !self.flags.has_control_flow
            && !self.flags.has_subshell
            && !self.flags.has_function
            && !self.flags.has_negation
    }

    /// No pipe, `||`, semicolon, lone `&`, control flow, subshell, function or negation.
    pub(crate) fn is_unmasked(&self) -> bool {
        !self.flags.has_pipe
            && !self.flags.has_or
            && !self.flags.has_sequence
            && !self.flags.has_background
            && !self.flags.has_control_flow
            && !self.flags.has_subshell
            && !self.flags.has_function
            && !self.flags.has_negation
    }

    /// A chain of simple commands joined only by `&&` (no pipes, sequences, `||`, `&`, control
    /// flow or negation).
    pub(crate) fn is_and_only_chain(&self) -> bool {
        self.flags.has_and
            && self.segments.len() > 1
            && !self.flags.has_or
            && !self.flags.has_pipe
            && !self.flags.has_sequence
            && !self.flags.has_background
            && !self.flags.has_control_flow
            && !self.flags.has_subshell
            && !self.flags.has_function
            && !self.flags.has_negation
            && self
                .operators
                .iter()
                .all(|operator| matches!(operator, ParsedOperator::And))
    }
}

pub(crate) fn parse_command(command: &str) -> Result<ParsedCommand, brush_parser::ParseError> {
    let mut parser = Parser::new(
        BufReader::new(command.as_bytes()),
        &ParserOptions::default(),
    );
    let program = parser.parse_program()?;
    Ok(parsed_from_program(&program))
}

/// Parses `command`; an invalid command falls back to its tokenized words and operators.
pub(crate) fn parse_command_or_fallback(command: &str) -> ParsedCommand {
    parse_command(command).unwrap_or_else(|_| fallback_parsed(command))
}

fn operator_effect(operator: &str, parsed: &mut ParsedCommand) -> bool {
    match operator {
        "&&" => {
            parsed.flags.has_and = true;
            parsed.operators.push(ParsedOperator::And);
        }
        "||" => {
            parsed.flags.has_or = true;
            parsed.operators.push(ParsedOperator::Or);
        }
        "|" => {
            parsed.flags.has_pipe = true;
            parsed.operators.push(ParsedOperator::Pipe);
        }
        "&" => {
            parsed.flags.has_background = true;
            parsed.operators.push(ParsedOperator::Background);
        }
        ";" | "\n" => {
            parsed.flags.has_sequence = true;
            parsed.operators.push(ParsedOperator::Sequence);
        }
        "(" | ")" => parsed.flags.has_subshell = true,
        other if other.contains('<') || other.contains('>') => {}
        _ => return false,
    }
    true
}

fn is_redirection_operator(operator: &str) -> bool {
    operator.contains('<') || operator.contains('>')
}

fn redirection_needs_target(operator: &str) -> bool {
    let body = operator.trim_start_matches(|c: char| c.is_ascii_digit());
    matches!(
        body,
        ">" | ">>" | "<" | "<<" | "<<<" | "<>" | ">&" | "<&" | "&>" | "&>>" | ">|"
    )
}

fn fallback_parsed(command: &str) -> ParsedCommand {
    let Ok(tokens) = tokenize_str(command) else {
        return ParsedCommand::default();
    };
    let mut parsed = ParsedCommand::default();
    let mut current: Vec<String> = Vec::new();
    let mut start = None;
    let mut end = None;
    let mut skip_target = false;
    let flush = |parsed: &mut ParsedCommand,
                 current: &mut Vec<String>,
                 start: &mut Option<usize>,
                 end: &mut Option<usize>| {
        if !current.is_empty() {
            let offset = command_start(current).unwrap_or(0);
            let tokens: Vec<String> = current[offset..]
                .iter()
                .filter(|word| !is_env_assignment(word))
                .cloned()
                .collect();
            if !tokens.is_empty() {
                parsed.segments.push(ParsedSegment {
                    tokens,
                    depth: 0,
                    span: start.zip(*end),
                });
            }
        }
        current.clear();
        *start = None;
        *end = None;
    };
    for token in &tokens {
        match token {
            Token::Operator(operator, location) => {
                if skip_target {
                    skip_target = false;
                    continue;
                }
                if is_redirection_operator(operator) {
                    skip_target = redirection_needs_target(operator);
                    continue;
                }
                flush(&mut parsed, &mut current, &mut start, &mut end);
                if !operator_effect(operator, &mut parsed) {
                    let _ = location;
                }
            }
            Token::Word(raw, location) => {
                if skip_target {
                    skip_target = false;
                    continue;
                }
                if start.is_none() {
                    start = Some(location.start.byte_offset);
                }
                end = Some(location.end.byte_offset);
                current.push(unquote_str(raw));
            }
        }
    }
    flush(&mut parsed, &mut current, &mut start, &mut end);
    parsed
}

/// Normalized command tokens joined by spaces.
pub(crate) fn normalize_command(command: &str) -> String {
    matching_tokens(command).join(" ")
}

/// Normalized command tokens of all segments, for report/observation token matching.
pub(crate) fn matching_tokens(command: &str) -> Vec<String> {
    parse_command_or_fallback(command)
        .segments
        .into_iter()
        .flat_map(|segment| segment.tokens)
        .collect()
}

/// The script of a command that is only `bash -c '<script>'`; any other command unchanged.
pub(crate) fn unwrap_shell(command: &str) -> Cow<'_, str> {
    let Ok(tokens) = tokenize_str(command) else {
        return Cow::Borrowed(command);
    };
    let mut words = Vec::new();
    let mut skip_target = false;
    for token in &tokens {
        match token {
            Token::Operator(operator, _) => {
                if skip_target {
                    skip_target = false;
                    continue;
                }
                if is_redirection_operator(operator) {
                    skip_target = redirection_needs_target(operator);
                    continue;
                }
                return Cow::Borrowed(command);
            }
            Token::Word(raw, _) => {
                if skip_target {
                    skip_target = false;
                    continue;
                }
                words.push(unquote_str(raw));
            }
        }
    }
    if words.len() != 3 {
        return Cow::Borrowed(command);
    }
    if !["bash", "sh", "zsh", "dash"]
        .iter()
        .any(|shell| program_name(&words[0]).eq_ignore_ascii_case(shell))
    {
        return Cow::Borrowed(command);
    }
    if !matches!(words[1].as_str(), "-c" | "-lc") {
        return Cow::Borrowed(command);
    }
    if words[2].contains('$') || words[2].contains('`') {
        return Cow::Borrowed(command);
    }
    Cow::Owned(words.remove(2))
}

pub(crate) fn parsed_from_program(program: &ast::Program) -> ParsedCommand {
    let mut walker = Walker::default();
    walker.walk_program(program);
    walker.command
}

#[derive(Default)]
struct Walker {
    command: ParsedCommand,
}

fn word_word(word: &ast::Word) -> String {
    unquote_str(&word.value)
}

fn redirect_flags(redirect: &ast::IoRedirect, flags: &mut ParseFlags) {
    let mut flag_target = |target: &ast::IoFileRedirectTarget| {
        if matches!(target, ast::IoFileRedirectTarget::ProcessSubstitution(..)) {
            flags.has_subshell = true;
        }
    };
    match redirect {
        ast::IoRedirect::File(_, _, target) => flag_target(target),
        ast::IoRedirect::OutputAndError(..)
        | ast::IoRedirect::HereString(..)
        | ast::IoRedirect::HereDocument(..) => {}
    }
}

fn collect_items(
    items: &[ast::CommandPrefixOrSuffixItem],
    words: &mut Vec<String>,
    flags: &mut ParseFlags,
) {
    for item in items {
        match item {
            ast::CommandPrefixOrSuffixItem::Word(word)
            | ast::CommandPrefixOrSuffixItem::AssignmentWord(_, word) => {
                words.push(word_word(word));
            }
            ast::CommandPrefixOrSuffixItem::IoRedirect(redirect) => {
                redirect_flags(redirect, flags);
            }
            ast::CommandPrefixOrSuffixItem::ProcessSubstitution(..) => {
                flags.has_subshell = true;
            }
        }
    }
}

fn simple_tokens(simple: &ast::SimpleCommand, flags: &mut ParseFlags) -> Vec<String> {
    let mut words = Vec::new();
    if let Some(prefix) = &simple.prefix {
        collect_items(&prefix.0, &mut words, flags);
    }
    if let Some(word) = &simple.word_or_name {
        words.push(word_word(word));
    }
    if let Some(suffix) = &simple.suffix {
        collect_items(&suffix.0, &mut words, flags);
    }
    let start = command_start(&words).unwrap_or(0);
    words[start..]
        .iter()
        .filter(|word| !is_env_assignment(word))
        .cloned()
        .collect()
}

impl Walker {
    fn walk_program(&mut self, program: &ast::Program) {
        if program.complete_commands.len() > 1 {
            self.command.flags.has_sequence = true;
        }
        for (index, complete) in program.complete_commands.iter().enumerate() {
            if index > 0 {
                self.command.operators.push(ParsedOperator::Sequence);
            }
            self.walk_compound_list(complete, 0);
        }
    }

    fn walk_compound_list(&mut self, list: &ast::CompoundList, depth: i32) {
        if list.0.len() > 1 {
            self.command.flags.has_sequence = true;
        }
        for (index, ast::CompoundListItem(andor, separator)) in list.0.iter().enumerate() {
            self.walk_and_or(andor, depth);
            if matches!(separator, SeparatorOperator::Async) {
                self.command.flags.has_background = true;
                self.command.operators.push(ParsedOperator::Background);
            } else if index + 1 < list.0.len() {
                self.command.operators.push(ParsedOperator::Sequence);
            }
        }
    }

    fn walk_and_or(&mut self, and_or: &ast::AndOrList, depth: i32) {
        self.walk_pipeline(&and_or.first, depth);
        for item in &and_or.additional {
            match item {
                ast::AndOr::And(pipeline) => {
                    self.command.flags.has_and = true;
                    self.command.operators.push(ParsedOperator::And);
                    self.walk_pipeline(pipeline, depth);
                }
                ast::AndOr::Or(pipeline) => {
                    self.command.flags.has_or = true;
                    self.command.operators.push(ParsedOperator::Or);
                    self.walk_pipeline(pipeline, depth);
                }
            }
        }
    }

    fn walk_pipeline(&mut self, pipeline: &ast::Pipeline, depth: i32) {
        if pipeline.bang {
            self.command.flags.has_negation = true;
        }
        for (index, command) in pipeline.seq.iter().enumerate() {
            if index > 0 {
                self.command.flags.has_pipe = true;
                self.command.operators.push(ParsedOperator::Pipe);
            }
            self.walk_command(command, depth);
        }
    }

    fn walk_command(&mut self, command: &ast::Command, depth: i32) {
        match command {
            ast::Command::Simple(simple) => {
                let tokens = simple_tokens(simple, &mut self.command.flags);
                if !tokens.is_empty() {
                    let span = simple
                        .location()
                        .map(|location| (location.start.byte_offset, location.end.byte_offset));
                    self.command.segments.push(ParsedSegment {
                        tokens,
                        depth,
                        span,
                    });
                }
            }
            ast::Command::Compound(compound, _) => {
                self.command.flags.has_control_flow = true;
                self.walk_compound(compound, depth);
            }
            ast::Command::Function(function) => {
                self.command.flags.has_function = true;
                self.command.flags.has_control_flow = true;
                self.walk_compound(&function.body.0, depth);
            }
        }
    }

    fn walk_compound(&mut self, compound: &CompoundCommand, depth: i32) {
        match compound {
            CompoundCommand::Arithmetic(_) | CompoundCommand::ExtendedTest(_) => {}
            CompoundCommand::BraceGroup(group) => self.walk_compound_list(&group.list, depth),
            CompoundCommand::Subshell(subshell) => {
                self.command.flags.has_subshell = true;
                self.walk_compound_list(&subshell.list, depth + 1);
            }
            CompoundCommand::ForClause(clause) => {
                self.walk_compound_list(&clause.body.list, depth);
            }
            CompoundCommand::ArithmeticForClause(clause) => {
                self.walk_compound_list(&clause.body.list, depth);
            }
            CompoundCommand::CaseClause(clause) => {
                for case in &clause.cases {
                    if let Some(list) = &case.cmd {
                        self.walk_compound_list(list, depth);
                    }
                }
            }
            CompoundCommand::IfClause(clause) => {
                self.walk_compound_list(&clause.condition, depth);
                self.walk_compound_list(&clause.then, depth);
                if let Some(elses) = &clause.elses {
                    for branch in elses {
                        if let Some(condition) = &branch.condition {
                            self.walk_compound_list(condition, depth);
                        }
                        self.walk_compound_list(&branch.body, depth);
                    }
                }
            }
            CompoundCommand::WhileClause(clause) | CompoundCommand::UntilClause(clause) => {
                self.walk_compound_list(&clause.0, depth);
                self.walk_compound_list(&clause.1.list, depth);
            }
            CompoundCommand::Coprocess(coprocess) => {
                self.command.flags.has_subshell = true;
                self.walk_command(&coprocess.body, depth + 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_simple_pipeline_and_operator_shapes() {
        let parsed = parse_command("cargo test").unwrap();
        assert_eq!(parsed.segments.len(), 1);
        assert_eq!(parsed.segments[0].tokens, ["cargo", "test"]);
        assert!(parsed.operators.is_empty());
        assert!(parsed.is_single_simple());
        assert!(!parsed.is_and_only_chain());

        let chain = parse_command("cd sub && cargo test && echo done").unwrap();
        assert_eq!(chain.segments.len(), 3);
        assert_eq!(chain.segments[0].tokens, ["cd", "sub"]);
        assert_eq!(chain.segments[1].tokens, ["cargo", "test"]);
        assert_eq!(chain.operators, [ParsedOperator::And, ParsedOperator::And]);
        assert!(chain.flags.has_and);
        assert!(!chain.is_single_simple());
        assert!(chain.is_and_only_chain());

        let or = parse_command("a || b").unwrap();
        assert_eq!(or.operators, [ParsedOperator::Or]);
        assert!(or.flags.has_or);
        assert!(!or.is_and_only_chain());

        let pipe = parse_command("cargo test | tail -5").unwrap();
        assert_eq!(pipe.operators, [ParsedOperator::Pipe]);
        assert!(pipe.flags.has_pipe);
        assert_eq!(pipe.segments.len(), 2);
        assert!(!pipe.is_single_simple());
        assert!(!pipe.is_and_only_chain());

        let sequence = parse_command("cd x; cargo test").unwrap();
        assert_eq!(sequence.operators, [ParsedOperator::Sequence]);
        assert!(sequence.flags.has_sequence);

        let background = parse_command("cargo test &").unwrap();
        assert!(background.flags.has_background);
        assert!(background.operators.contains(&ParsedOperator::Background));
    }

    #[test]
    fn parses_control_flow_subshell_and_function_flags() {
        let looped = parse_command("for i in 1 2; do echo $i; done").unwrap();
        assert!(looped.flags.has_control_flow);
        assert!(looped.segments.iter().any(|s| s.tokens == ["echo", "$i"]));
        assert!(!looped.is_single_simple());

        let subshell = parse_command("(cd sub && cargo test)").unwrap();
        assert!(subshell.flags.has_subshell);
        assert!(subshell.flags.has_control_flow);
        assert!(!subshell.is_and_only_chain());

        let function = parse_command("check() { cargo test; }").unwrap();
        assert!(function.flags.has_function);
        assert!(function.flags.has_control_flow);
        assert!(function
            .segments
            .iter()
            .any(|s| s.tokens == ["cargo", "test"]));

        let negated = parse_command("! cargo test").unwrap();
        assert!(negated.flags.has_negation);
        assert!(!negated.is_single_simple());
    }

    #[test]
    fn strips_launchers_and_env_assignments_and_reports_parse_errors() {
        let parsed = parse_command("FOO=1 timeout 5 cargo test").unwrap();
        assert_eq!(parsed.segments[0].tokens, ["cargo", "test"]);
        let parse_error = parse_command("echo 'unterminated");
        assert!(parse_error.is_err());
    }
}
