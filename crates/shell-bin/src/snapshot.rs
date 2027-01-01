//! Safety checks for Claude shell snapshots.
//!
//! Before running a script that sources a snapshot, reject snapshots whose
//! constructs our brush integration gets wrong so the whole call runs in the
//! host shell instead of returning a wrong exit code or acting mid-command.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::Path;

use brush_parser::ast;
use brush_parser::word::{
    self, Parameter, ParameterExpr, TildeExpr, WordPiece, WordPieceWithSource,
};
use brush_parser::ParserOptions;

use crate::gate::parse_program;

fn expand_pieces(pieces: &[WordPieceWithSource]) -> Option<String> {
    let mut out = String::new();
    for piece in pieces {
        match &piece.piece {
            WordPiece::Text(text)
            | WordPiece::SingleQuotedText(text)
            | WordPiece::AnsiCQuotedText(text)
            | WordPiece::EscapeSequence(text) => out.push_str(text),
            WordPiece::DoubleQuotedSequence(inner)
            | WordPiece::GettextDoubleQuotedSequence(inner) => {
                out.push_str(&expand_pieces(inner)?);
            }
            WordPiece::TildeExpansion(TildeExpr::Home) => {
                out.push_str(&std::env::var("HOME").ok()?);
            }
            WordPiece::ParameterExpansion(ParameterExpr::Parameter {
                parameter: Parameter::Named(name),
                indirect: false,
            }) => {
                out.push_str(&std::env::var(name).ok()?);
            }
            _ => return None,
        }
    }
    if out == "~" || out.starts_with("~/") {
        let home = std::env::var("HOME").ok()?;
        out = format!("{home}{}", &out[1..]);
    }
    Some(out)
}

fn expand_word(word: &ast::Word) -> Option<String> {
    let pieces = word::parse(&word.value, &ParserOptions::default()).ok()?;
    expand_pieces(&pieces)
}

fn simple_command_words(simple: &ast::SimpleCommand) -> Vec<String> {
    let mut words = Vec::new();
    if let Some(name) = &simple.word_or_name {
        words.push(brush_parser::unquote_str(&name.value));
    }
    if let Some(suffix) = &simple.suffix {
        for item in &suffix.0 {
            if let ast::CommandPrefixOrSuffixItem::Word(word) = item {
                words.push(brush_parser::unquote_str(&word.value));
            }
        }
    }
    words
}

fn exec_options_supported(simple: &ast::SimpleCommand) -> bool {
    let Some(suffix) = &simple.suffix else {
        return true;
    };
    for item in &suffix.0 {
        let ast::CommandPrefixOrSuffixItem::Word(word) = item else {
            continue;
        };
        let arg = brush_parser::unquote_str(&word.value);
        if arg == "--" {
            return true;
        }
        if !arg.starts_with('-') || arg == "-" {
            return true;
        }
        for c in arg[1..].chars() {
            match c {
                'a' => return true,
                'c' | 'l' => {}
                _ => return false,
            }
        }
    }
    true
}

#[derive(Default)]
struct FlowInfo {
    unsupported: bool,
    has_trap: bool,
    /// Called function name -> bit 1 for a direct call, bit 2 for a call in a
    /// subshell (a pipeline stage, `( ... )`, `$(...)` or `<(...)`).
    calls: HashMap<String, u8>,
}

fn record_call(info: &mut FlowInfo, name: String, in_subshell: bool) {
    if name.is_empty() {
        return;
    }
    let bit = if in_subshell { 2 } else { 1 };
    *info.calls.entry(name).or_insert(0) |= bit;
}

fn merge_calls(dst: &mut HashMap<String, u8>, src: &HashMap<String, u8>) {
    for (name, mask) in src {
        *dst.entry(name.clone()).or_insert(0) |= *mask;
    }
}

struct SnapshotScan {
    defs: HashMap<String, FlowInfo>,
    roots: HashMap<String, u8>,
}

fn analyze_word(
    word: &ast::Word,
    info: &mut FlowInfo,
    defs: &mut HashMap<String, FlowInfo>,
    source_paths: &mut Option<&mut Vec<String>>,
) {
    let Ok(pieces) = word::parse(&word.value, &ParserOptions::default()) else {
        return;
    };
    analyze_word_pieces(&pieces, info, defs, source_paths);
}

fn analyze_word_pieces(
    pieces: &[WordPieceWithSource],
    info: &mut FlowInfo,
    defs: &mut HashMap<String, FlowInfo>,
    source_paths: &mut Option<&mut Vec<String>>,
) {
    for piece in pieces {
        match &piece.piece {
            WordPiece::DoubleQuotedSequence(inner)
            | WordPiece::GettextDoubleQuotedSequence(inner) => {
                analyze_word_pieces(inner, info, defs, source_paths);
            }
            WordPiece::CommandSubstitution(command)
            | WordPiece::BackquotedCommandSubstitution(command) => {
                if let Ok(program) = parse_program(command) {
                    analyze_program(&program, info, defs, source_paths, true);
                }
            }
            _ => {}
        }
    }
}

fn analyze_item(
    item: &ast::CommandPrefixOrSuffixItem,
    info: &mut FlowInfo,
    defs: &mut HashMap<String, FlowInfo>,
    source_paths: &mut Option<&mut Vec<String>>,
) {
    match item {
        ast::CommandPrefixOrSuffixItem::Word(word)
        | ast::CommandPrefixOrSuffixItem::AssignmentWord(_, word) => {
            analyze_word(word, info, defs, source_paths);
        }
        ast::CommandPrefixOrSuffixItem::ProcessSubstitution(_, subshell) => {
            analyze_list(&subshell.list, info, defs, source_paths, true);
        }
        ast::CommandPrefixOrSuffixItem::IoRedirect(ast::IoRedirect::File(
            _,
            _,
            ast::IoFileRedirectTarget::ProcessSubstitution(_, subshell),
        )) => {
            analyze_list(&subshell.list, info, defs, source_paths, true);
        }
        _ => {}
    }
}

fn analyze_simple(
    simple: &ast::SimpleCommand,
    info: &mut FlowInfo,
    defs: &mut HashMap<String, FlowInfo>,
    source_paths: &mut Option<&mut Vec<String>>,
    in_subshell: bool,
) {
    for item in simple
        .prefix
        .iter()
        .flat_map(|p| p.0.iter())
        .chain(simple.suffix.iter().flat_map(|s| s.0.iter()))
    {
        analyze_item(item, info, defs, source_paths);
    }
    let words = simple_command_words(simple);
    let Some(raw_name) = words.first().cloned() else {
        return;
    };
    let (name, args_start) = if (raw_name == "builtin" || raw_name == "command") && words.len() > 1
    {
        (words[1].clone(), 2)
    } else {
        (raw_name.clone(), 1)
    };

    if name == "coproc" {
        info.unsupported = true;
    }
    if name == "exec" && !exec_options_supported(simple) {
        info.unsupported = true;
    }
    if name == "trap" {
        if in_subshell {
            info.unsupported = true;
        } else {
            info.has_trap = true;
        }
    }
    if name == "source" || name == "." {
        if let (Some(paths), Some(arg)) = (source_paths.as_mut(), words.get(args_start)) {
            let word = simple.suffix.as_ref().and_then(|suffix| {
                suffix
                    .0
                    .iter()
                    .filter_map(|item| match item {
                        ast::CommandPrefixOrSuffixItem::Word(word) => Some(word),
                        _ => None,
                    })
                    .nth(args_start - 1)
            });
            if let Some(word) = word {
                if let Some(path) = expand_word(word) {
                    paths.push(path);
                }
            } else if !arg.is_empty() {
                paths.push(arg.clone());
            }
        }
    } else if raw_name != "builtin" && raw_name != "command" && raw_name != "exec" {
        record_call(info, name, in_subshell);
    }
}

fn analyze_list(
    list: &ast::CompoundList,
    info: &mut FlowInfo,
    defs: &mut HashMap<String, FlowInfo>,
    source_paths: &mut Option<&mut Vec<String>>,
    in_subshell: bool,
) {
    for item in &list.0 {
        analyze_and_or(&item.0, info, defs, source_paths, in_subshell);
    }
}

fn analyze_and_or(
    list: &ast::AndOrList,
    info: &mut FlowInfo,
    defs: &mut HashMap<String, FlowInfo>,
    source_paths: &mut Option<&mut Vec<String>>,
    in_subshell: bool,
) {
    analyze_pipeline(&list.first, info, defs, source_paths, in_subshell);
    for next in &list.additional {
        match next {
            ast::AndOr::And(pipeline) | ast::AndOr::Or(pipeline) => {
                analyze_pipeline(pipeline, info, defs, source_paths, in_subshell)
            }
        }
    }
}

fn analyze_pipeline(
    pipeline: &ast::Pipeline,
    info: &mut FlowInfo,
    defs: &mut HashMap<String, FlowInfo>,
    source_paths: &mut Option<&mut Vec<String>>,
    in_subshell: bool,
) {
    let pipeline_subshell = in_subshell || pipeline.seq.len() > 1;
    for command in &pipeline.seq {
        analyze_command(command, info, defs, source_paths, pipeline_subshell);
    }
}

fn analyze_command(
    command: &ast::Command,
    info: &mut FlowInfo,
    defs: &mut HashMap<String, FlowInfo>,
    source_paths: &mut Option<&mut Vec<String>>,
    in_subshell: bool,
) {
    match command {
        ast::Command::Simple(simple) => {
            analyze_simple(simple, info, defs, source_paths, in_subshell);
        }
        ast::Command::Compound(compound, _) => {
            analyze_compound(compound, info, defs, source_paths, in_subshell);
        }
        ast::Command::Function(definition) => {
            let name = brush_parser::unquote_str(&definition.fname.value);
            let mut body_info = FlowInfo::default();
            analyze_compound(&definition.body.0, &mut body_info, defs, &mut None, false);
            defs.insert(name, body_info);
        }
    }
}

fn analyze_compound(
    compound: &ast::CompoundCommand,
    info: &mut FlowInfo,
    defs: &mut HashMap<String, FlowInfo>,
    source_paths: &mut Option<&mut Vec<String>>,
    in_subshell: bool,
) {
    match compound {
        ast::CompoundCommand::Arithmetic(_) | ast::CompoundCommand::ExtendedTest(_) => {}
        ast::CompoundCommand::ArithmeticForClause(clause) => {
            analyze_list(&clause.body.list, info, defs, source_paths, in_subshell);
        }
        ast::CompoundCommand::BraceGroup(group) => {
            analyze_list(&group.list, info, defs, source_paths, in_subshell);
        }
        ast::CompoundCommand::Subshell(subshell) => {
            analyze_list(&subshell.list, info, defs, source_paths, true);
        }
        ast::CompoundCommand::ForClause(clause) => {
            analyze_list(&clause.body.list, info, defs, source_paths, in_subshell);
        }
        ast::CompoundCommand::CaseClause(clause) => {
            for case in &clause.cases {
                if let Some(cmd) = &case.cmd {
                    analyze_list(cmd, info, defs, source_paths, in_subshell);
                }
            }
        }
        ast::CompoundCommand::IfClause(clause) => {
            analyze_list(&clause.condition, info, defs, source_paths, in_subshell);
            analyze_list(&clause.then, info, defs, source_paths, in_subshell);
            if let Some(elses) = &clause.elses {
                for else_clause in elses {
                    if let Some(condition) = &else_clause.condition {
                        analyze_list(condition, info, defs, source_paths, in_subshell);
                    }
                    analyze_list(&else_clause.body, info, defs, source_paths, in_subshell);
                }
            }
        }
        ast::CompoundCommand::WhileClause(clause) | ast::CompoundCommand::UntilClause(clause) => {
            analyze_list(&clause.0, info, defs, source_paths, in_subshell);
            analyze_list(&clause.1.list, info, defs, source_paths, in_subshell);
        }
        ast::CompoundCommand::Coprocess(_) => {
            info.unsupported = true;
        }
    }
}

fn analyze_program(
    program: &ast::Program,
    info: &mut FlowInfo,
    defs: &mut HashMap<String, FlowInfo>,
    source_paths: &mut Option<&mut Vec<String>>,
    in_subshell: bool,
) {
    for complete in &program.complete_commands {
        analyze_list(complete, info, defs, source_paths, in_subshell);
    }
}

impl SnapshotScan {
    fn process_sources(&mut self, paths: Vec<String>) -> bool {
        let mut seen = HashSet::new();
        let mut queue = paths;
        while !queue.is_empty() {
            let path = queue.remove(0);
            let resolved = Path::new(&path);
            if !resolved.is_file() {
                continue;
            }
            match fs::read_to_string(resolved) {
                Ok(text) => {
                    let Ok(program) = parse_program(&text) else {
                        return false;
                    };
                    let mut info = FlowInfo::default();
                    let mut nested = Vec::new();
                    analyze_program(
                        &program,
                        &mut info,
                        &mut self.defs,
                        &mut Some(&mut nested),
                        false,
                    );
                    if info.unsupported {
                        return false;
                    }
                    merge_calls(&mut self.roots, &info.calls);
                    for path in nested {
                        if seen.insert(path.clone()) {
                            queue.push(path);
                        }
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(_) => return false,
            }
        }
        true
    }

    fn reachable_supported(&self) -> bool {
        let mut visited = HashSet::new();
        let mut queue = Vec::new();
        for (name, mask) in &self.roots {
            if mask & 1 != 0 {
                queue.push((name.clone(), false));
            }
            if mask & 2 != 0 {
                queue.push((name.clone(), true));
            }
        }
        while let Some((name, in_subshell)) = queue.pop() {
            if !visited.insert((name.clone(), in_subshell)) {
                continue;
            }
            let Some(info) = self.defs.get(&name) else {
                continue;
            };
            if info.unsupported {
                return false;
            }
            if info.has_trap && in_subshell {
                return false;
            }
            for (call, mask) in &info.calls {
                if mask & 1 != 0 && !visited.contains(&(call.clone(), in_subshell)) {
                    queue.push((call.clone(), in_subshell));
                }
                if mask & 2 != 0 && !visited.contains(&(call.clone(), true)) {
                    queue.push((call.clone(), true));
                }
            }
        }
        true
    }
}

/// Checks all scripts (usually the snapshot prefix and user command together)
/// for statically resolvable `.`/`source` files. Only constructs that run at
/// source time or inside functions reachable from these scripts can force a
/// host fallback.
pub fn scripts_supported(scripts: &[&str]) -> bool {
    let mut scan = SnapshotScan {
        defs: HashMap::new(),
        roots: HashMap::new(),
    };
    let mut source_paths = Vec::new();
    for script in scripts {
        let Ok(program) = parse_program(script) else {
            return false;
        };
        let mut info = FlowInfo::default();
        analyze_program(
            &program,
            &mut info,
            &mut scan.defs,
            &mut Some(&mut source_paths),
            false,
        );
        if info.unsupported {
            return false;
        }
        merge_calls(&mut scan.roots, &info.calls);
    }
    if !scan.process_sources(source_paths) {
        return false;
    }
    scan.reachable_supported()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brush_unsupported_constructs_are_scoped_correctly() {
        assert!(scripts_supported(&["echo hi"]));
        assert!(!scripts_supported(&["(trap 'exit 0' TERM)"]));
        assert!(scripts_supported(&["trap 'exit 0' TERM"]));
        assert!(!scripts_supported(&["f() { coproc cat; }; f"]));
        assert!(scripts_supported(&["f() { cat <(echo hi); }; echo hi"]));
        assert!(!scripts_supported(&["(exec -z cmd)"]));
        assert!(scripts_supported(&["f() { coproc cat; }; echo hi"]));
        assert!(!scripts_supported(&["echo $(coproc cat)"]));
    }

    #[test]
    fn trap_in_subshell_is_tracked_through_calls() {
        let direct = "t(){ trap 'exit 3' EXIT; true; }; t";
        let unused = "t(){ trap 'exit 3' EXIT; true; }; echo hi";
        let wrapped = "t(){ trap 'exit 3' EXIT; true; }; wrap(){ (t); }; wrap";
        let pipeline = "t(){ trap 'exit 3' EXIT; true; }; t | tail -1";
        let command_sub = "t(){ trap 'exit 3' EXIT; true; }; x=$(t); echo $?";
        assert!(scripts_supported(&[direct]));
        assert!(scripts_supported(&[unused]));
        assert!(!scripts_supported(&[wrapped]));
        assert!(!scripts_supported(&[pipeline]));
        assert!(!scripts_supported(&[command_sub]));
    }
}
