//! Handwritten GitHub Actions workflow checks on top of the YAML checker.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::expr;
use crate::yaml::{self, YamlKind, YamlValue};
use crate::{Finding, Pos};

pub(crate) fn check(text: &str) -> Vec<Finding> {
    let parsed = yaml::parse(text, 0);
    let mut findings = parsed.findings;
    if !parsed.syntax_error {
        validate(&parsed.roots, &mut findings);
    }
    yaml::dedupe(findings)
}

fn validate(roots: &[Rc<YamlValue>], findings: &mut Vec<Finding>) {
    scan_merge_keys(roots, findings);
    if roots.is_empty() {
        findings.push(Finding::new(1, 1, "missing top-level 'on'"));
        findings.push(Finding::new(1, 1, "missing top-level 'jobs'"));
        return;
    }
    if roots.len() > 1 {
        findings.push(Finding::at(
            roots[1].pos,
            "workflow must be a single document",
        ));
    }
    let root = roots[0].as_ref();
    let YamlKind::Mapping(entries) = &root.kind else {
        findings.push(Finding::at(root.pos, "workflow must be a mapping"));
        return;
    };
    if yaml::mapping_get(entries, "on").is_none() {
        findings.push(Finding::at(root.pos, "missing top-level 'on'"));
    }
    if let Some(jobs) = yaml::mapping_get(entries, "jobs") {
        validate_jobs(jobs, findings);
    } else {
        findings.push(Finding::at(root.pos, "missing top-level 'jobs'"));
    }
    scan_expressions(roots, findings);
}

fn scan_merge_keys(roots: &[Rc<YamlValue>], findings: &mut Vec<Finding>) {
    let mut stack: Vec<&YamlValue> = roots.iter().map(Rc::as_ref).collect();
    while let Some(node) = stack.pop() {
        match &node.kind {
            YamlKind::Mapping(entries) => {
                for entry in entries {
                    if entry.key == "<<" {
                        findings.push(Finding::at(
                            entry.key_pos,
                            "merge keys are not supported by GitHub Actions",
                        ));
                    }
                    stack.push(entry.value.as_ref());
                }
            }
            YamlKind::Sequence(items) => stack.extend(items.iter().map(Rc::as_ref)),
            YamlKind::Null | YamlKind::Scalar(_) => {}
        }
    }
}

fn validate_jobs(jobs_node: &YamlValue, findings: &mut Vec<Finding>) {
    let YamlKind::Mapping(job_entries) = &jobs_node.kind else {
        findings.push(Finding::at(jobs_node.pos, "'jobs' must be a mapping"));
        return;
    };
    let mut job_names: HashSet<&str> = HashSet::new();
    let mut job_positions: HashMap<&str, Pos> = HashMap::new();
    let mut jobs: Vec<(&str, &YamlValue)> = Vec::new();
    for entry in job_entries.iter().filter(|entry| entry.key != "<<") {
        let name = entry.key.as_str();
        job_names.insert(name);
        job_positions.entry(name).or_insert(entry.value.pos);
        jobs.push((name, entry.value.as_ref()));
    }
    let mut edges: HashMap<&str, Vec<&str>> = HashMap::new();
    for &(name, job) in &jobs {
        let YamlKind::Mapping(entries) = &job.kind else {
            findings.push(Finding::at(
                job.pos,
                format!("job '{name}' must be a mapping"),
            ));
            continue;
        };
        let has_runs_on = yaml::mapping_get(entries, "runs-on").is_some();
        let has_uses = yaml::mapping_get(entries, "uses").is_some();
        if !has_runs_on && !has_uses {
            findings.push(Finding::at(
                job.pos,
                format!("job '{name}' must define 'runs-on' or 'uses'"),
            ));
        }
        if let Some(steps) = yaml::mapping_get(entries, "steps") {
            match &steps.kind {
                YamlKind::Sequence(items) => {
                    for item in items {
                        let YamlKind::Mapping(step) = &item.kind else {
                            findings.push(Finding::at(item.pos, "step must be a mapping"));
                            continue;
                        };
                        let has_run = yaml::mapping_get(step, "run").is_some();
                        let has_step_uses = yaml::mapping_get(step, "uses").is_some();
                        if has_run && has_step_uses {
                            findings.push(Finding::at(
                                item.pos,
                                "step cannot define both 'run' and 'uses'",
                            ));
                        } else if !has_run && !has_step_uses {
                            findings.push(Finding::at(
                                item.pos,
                                "step must define either 'run' or 'uses'",
                            ));
                        }
                    }
                }
                _ => findings.push(Finding::at(
                    steps.pos,
                    format!("job '{name}' steps must be a sequence"),
                )),
            }
        }
        if let Some(needs) = yaml::mapping_get(entries, "needs") {
            let mut targets = Vec::new();
            match &needs.kind {
                YamlKind::Scalar(text) => {
                    let target = text.trim();
                    if !target.is_empty() {
                        targets.push(target);
                    }
                }
                YamlKind::Sequence(items) => {
                    for item in items {
                        match yaml::scalar_text(item) {
                            Some(text) => {
                                let target = text.trim();
                                if !target.is_empty() {
                                    targets.push(target);
                                }
                            }
                            None => findings
                                .push(Finding::at(item.pos, "'needs' entries must be job names")),
                        }
                    }
                }
                _ => findings.push(Finding::at(
                    needs.pos,
                    "'needs' must be a job name or a list of job names",
                )),
            }
            let mut existing = Vec::new();
            for target in targets {
                if job_names.contains(target) {
                    existing.push(target);
                } else {
                    findings.push(Finding::at(
                        needs.pos,
                        format!("job '{name}' needs unknown job '{target}'"),
                    ));
                }
            }
            edges.insert(name, existing);
        }
    }
    detect_cycles(&jobs, &edges, &job_positions, findings);
}

fn detect_cycles(
    jobs: &[(&str, &YamlValue)],
    edges: &HashMap<&str, Vec<&str>>,
    positions: &HashMap<&str, Pos>,
    findings: &mut Vec<Finding>,
) {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Color {
        White,
        Gray,
        Black,
    }
    let mut color: HashMap<&str, Color> = HashMap::new();
    for &(start, _) in jobs {
        if color.get(start).copied().unwrap_or(Color::White) != Color::White {
            continue;
        }
        let mut path: Vec<&str> = vec![start];
        let mut stack: Vec<(&str, usize)> = vec![(start, 0)];
        color.insert(start, Color::Gray);
        while !stack.is_empty() {
            let last = stack.len() - 1;
            let (node, next) = stack[last];
            let deps: &[&str] = match edges.get(node) {
                Some(list) => list.as_slice(),
                None => &[],
            };
            if next < deps.len() {
                stack[last].1 = next + 1;
                let dep = deps[next];
                match color.get(dep).copied().unwrap_or(Color::White) {
                    Color::Gray => {
                        if let Some(&pos) = positions.get(dep) {
                            let start_index =
                                path.iter().position(|name| *name == dep).unwrap_or(0);
                            let mut cycle = path[start_index..].to_vec();
                            cycle.push(dep);
                            findings.push(Finding::at(
                                pos,
                                format!("dependency cycle: {}", cycle.join(" -> ")),
                            ));
                        }
                    }
                    Color::White => {
                        color.insert(dep, Color::Gray);
                        path.push(dep);
                        stack.push((dep, 0));
                    }
                    Color::Black => {}
                }
            } else {
                color.insert(node, Color::Black);
                path.pop();
                stack.pop();
            }
        }
    }
}

fn scan_expressions(roots: &[Rc<YamlValue>], findings: &mut Vec<Finding>) {
    let mut stack: Vec<(&YamlValue, bool)> = roots
        .iter()
        .rev()
        .map(|root| (root.as_ref(), false))
        .collect();
    while let Some((node, is_if)) = stack.pop() {
        match &node.kind {
            YamlKind::Scalar(text) => {
                if is_if && !text.contains("${{") {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        if let Err(error) = expr::parse(trimmed) {
                            findings.push(Finding::at(
                                node.pos,
                                format!("invalid expression: {error}"),
                            ));
                        }
                    }
                }
                findings.extend(expr::scan_template(text, node.pos));
            }
            YamlKind::Null => {}
            YamlKind::Sequence(items) => {
                for item in items.iter().rev() {
                    stack.push((item.as_ref(), false));
                }
            }
            YamlKind::Mapping(entries) => {
                for entry in entries.iter().rev() {
                    stack.push((entry.value.as_ref(), entry.key == "if"));
                }
            }
        }
    }
}
