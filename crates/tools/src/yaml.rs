//! YAML parsing with duplicate keys, `<<` merge keys, and bounded anchor/alias resolution.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use saphyr_parser::{Event, Parser, Span};

use crate::{Finding, Pos};

/// The most nodes aliases may add to a document before resolution fails.
pub(crate) const MAX_ALIAS_EXPANSION_NODES: usize = 100_000;

#[derive(Debug, Clone)]
pub(crate) enum YamlKind {
    Null,
    Scalar(String),
    Sequence(Vec<Rc<YamlValue>>),
    Mapping(Vec<YamlEntry>),
}

#[derive(Debug, Clone)]
pub(crate) struct YamlValue {
    pub(crate) kind: YamlKind,
    pub(crate) pos: Pos,
}

#[derive(Debug, Clone)]
pub(crate) struct YamlEntry {
    pub(crate) key: String,
    pub(crate) key_pos: Pos,
    pub(crate) value: Rc<YamlValue>,
}

pub(crate) struct ParsedYaml {
    pub(crate) roots: Vec<Rc<YamlValue>>,
    pub(crate) findings: Vec<Finding>,
    pub(crate) syntax_error: bool,
}

pub(crate) fn check(text: &str) -> Vec<Finding> {
    check_with_offset(text, 0)
}

pub(crate) fn check_with_offset(text: &str, line_offset: usize) -> Vec<Finding> {
    dedupe(parse(text, line_offset).findings)
}

pub(crate) fn dedupe(findings: Vec<Finding>) -> Vec<Finding> {
    let mut seen = HashSet::new();
    findings
        .into_iter()
        .filter(|finding| seen.insert((finding.line, finding.column, finding.message.clone())))
        .collect()
}

pub(crate) fn parse(text: &str, line_offset: usize) -> ParsedYaml {
    let mut parser = Parser::new_from_str(text);
    let mut roots = Vec::new();
    let mut findings = Vec::new();
    let mut syntax_error = false;
    let mut stack: Vec<Frame> = Vec::new();
    let mut anchors: HashMap<usize, Rc<YamlValue>> = HashMap::new();
    let mut alias_budget = MAX_ALIAS_EXPANSION_NODES;

    while let Some(next) = parser.next_event() {
        let (event, span) = match next {
            Ok(event) => event,
            Err(error) => {
                let marker = error.marker();
                findings.push(Finding::new(
                    marker.line() + line_offset,
                    marker.col() + 1,
                    format!("YAML syntax error: {}", error.info()),
                ));
                syntax_error = true;
                break;
            }
        };
        let pos = span_pos(span, line_offset);
        match event {
            Event::StreamStart | Event::StreamEnd | Event::DocumentEnd => {}
            Event::DocumentStart(_) => anchors.clear(),
            Event::MappingStart(anchor, _) => stack.push(Frame::Map {
                pos,
                anchor,
                entries: Vec::new(),
                seen: HashSet::new(),
                pending: None,
            }),
            Event::SequenceStart(anchor, _) => stack.push(Frame::Seq {
                pos,
                anchor,
                items: Vec::new(),
            }),
            Event::MappingEnd => {
                if let Some(Frame::Map {
                    pos,
                    anchor,
                    entries,
                    ..
                }) = stack.pop()
                {
                    let value = Rc::new(YamlValue {
                        kind: YamlKind::Mapping(entries),
                        pos,
                    });
                    push_value(
                        value,
                        anchor,
                        &mut stack,
                        &mut roots,
                        &mut anchors,
                        &mut findings,
                    );
                }
            }
            Event::SequenceEnd => {
                if let Some(Frame::Seq { pos, anchor, items }) = stack.pop() {
                    let value = Rc::new(YamlValue {
                        kind: YamlKind::Sequence(items),
                        pos,
                    });
                    push_value(
                        value,
                        anchor,
                        &mut stack,
                        &mut roots,
                        &mut anchors,
                        &mut findings,
                    );
                }
            }
            Event::Scalar(content, _, anchor, _) => {
                let value = Rc::new(YamlValue {
                    kind: YamlKind::Scalar(content.into_owned()),
                    pos,
                });
                push_value(
                    value,
                    anchor,
                    &mut stack,
                    &mut roots,
                    &mut anchors,
                    &mut findings,
                );
            }
            Event::Alias(anchor_id) => {
                let resolved = anchors.get(&anchor_id).cloned();
                let value = match resolved {
                    Some(anchor_value) => {
                        let count = node_count(&anchor_value);
                        if count > alias_budget {
                            findings
                                .push(Finding::at(pos, "YAML alias expansion exceeds size limit"));
                            Rc::new(YamlValue {
                                kind: YamlKind::Null,
                                pos,
                            })
                        } else {
                            alias_budget -= count;
                            anchor_value
                        }
                    }
                    None => {
                        findings.push(Finding::at(pos, "unknown YAML alias"));
                        Rc::new(YamlValue {
                            kind: YamlKind::Null,
                            pos,
                        })
                    }
                };
                attach(value, &mut stack, &mut roots, &mut findings);
            }
            _ => {}
        }
    }

    ParsedYaml {
        roots,
        findings,
        syntax_error,
    }
}

enum Frame {
    Seq {
        pos: Pos,
        anchor: usize,
        items: Vec<Rc<YamlValue>>,
    },
    Map {
        pos: Pos,
        anchor: usize,
        entries: Vec<YamlEntry>,
        seen: HashSet<String>,
        pending: Option<(String, Pos, bool)>,
    },
}

fn span_pos(span: Span, line_offset: usize) -> Pos {
    Pos::new(span.start.line() + line_offset, span.start.col() + 1)
}

fn push_value(
    value: Rc<YamlValue>,
    anchor: usize,
    stack: &mut [Frame],
    roots: &mut Vec<Rc<YamlValue>>,
    anchors: &mut HashMap<usize, Rc<YamlValue>>,
    findings: &mut Vec<Finding>,
) {
    if anchor > 0 {
        anchors.insert(anchor, Rc::clone(&value));
    }
    attach(value, stack, roots, findings);
}

fn attach(
    value: Rc<YamlValue>,
    stack: &mut [Frame],
    roots: &mut Vec<Rc<YamlValue>>,
    findings: &mut Vec<Finding>,
) {
    if let Some(frame) = stack.last_mut() {
        match frame {
            Frame::Seq { items, .. } => items.push(value),
            Frame::Map {
                entries,
                seen,
                pending,
                ..
            } => {
                if let Some((key, key_pos, scalar_key)) = pending.take() {
                    if scalar_key && key != "<<" && !seen.insert(key.clone()) {
                        findings.push(Finding::at(
                            key_pos,
                            format!("duplicate mapping key '{key}'"),
                        ));
                    }
                    entries.push(YamlEntry {
                        key,
                        key_pos,
                        value,
                    });
                } else {
                    let position = value.pos;
                    match scalar_key(&value) {
                        Some(key) => *pending = Some((key, position, true)),
                        None => *pending = Some((String::new(), position, false)),
                    }
                }
            }
        }
    } else {
        roots.push(value);
    }
}

fn scalar_key(value: &YamlValue) -> Option<String> {
    match &value.kind {
        YamlKind::Scalar(text) => Some(text.clone()),
        YamlKind::Null => Some(String::new()),
        YamlKind::Sequence(_) | YamlKind::Mapping(_) => None,
    }
}

pub(crate) fn scalar_text(value: &YamlValue) -> Option<&str> {
    match &value.kind {
        YamlKind::Scalar(text) => Some(text.as_str()),
        _ => None,
    }
}

/// The value of `key` in `entries` (explicit keys only; merge keys are not expanded).
pub(crate) fn mapping_get<'a>(entries: &'a [YamlEntry], key: &str) -> Option<&'a YamlValue> {
    entries
        .iter()
        .find(|entry| entry.key == key)
        .map(|entry| entry.value.as_ref())
}

fn node_count(root: &YamlValue) -> usize {
    let mut count = 0usize;
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        count = count.saturating_add(1);
        if count > MAX_ALIAS_EXPANSION_NODES {
            return count;
        }
        match &node.kind {
            YamlKind::Sequence(items) => stack.extend(items.iter().map(Rc::as_ref)),
            YamlKind::Mapping(entries) => {
                stack.extend(entries.iter().map(|entry| entry.value.as_ref()));
            }
            YamlKind::Null | YamlKind::Scalar(_) => {}
        }
    }
    count
}
