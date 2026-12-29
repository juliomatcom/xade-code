//! The banner under the stats row: the model's summary of the change with its overall risk, the
//! actions that carry it elsewhere, and a note when part of the triage failed.

use egui::{vec2, Align, Layout, Rect, RichText, Sense, Ui, UiBuilder};
use egui_commonmark::CommonMarkCache;

use super::state::{ChangesReviewState, Focus};
use super::treemap_view::{risk_color, risk_word};
use super::{ai_ui, Opts, ViewAction};
use crate::i18n;
use crate::settings::theme;
use crate::ui::splitter::{self, Axis, Drag};
use crate::ui::{controls, icons};
use crate::workspace::changes_review::ai::{self, FileVerdict, Finding, Summary, TestsStatus};
use crate::workspace::changes_review::Risk;

/// How long "Copied" replaces the Copy button's label, in seconds.
const COPIED_FOR: f64 = 1.5;
/// The least the banner can be dragged to, and the room it leaves the map below.
const MIN_BANNER: f32 = 44.0;
const MIN_BELOW: f32 = 160.0;
/// The banner's inner margin, and its height until its content has been measured.
const MARGIN: egui::Vec2 = vec2(10.0, 6.0);
const FIRST_H: f32 = 90.0;
/// How much of the window the banner takes by itself while it shows a PR description.
const MAX_BODY_SHARE: f32 = 0.4;

pub fn show(
    ui: &mut Ui,
    state: &mut ChangesReviewState,
    opts: &Opts,
    md: &mut CommonMarkCache,
) -> Option<ViewAction> {
    let findings = all_findings(state);
    let line_id = ui.make_persistent_id("pr_banner_line");
    // A PR's description is there from the first reading, before any AI review.
    let body: &str = state.review.as_ref().map_or("", |r| r.pr_body.as_str());
    if state.summary.is_none()
        && state.ai.triage_failed.is_none()
        && findings.is_empty()
        && body.is_empty()
    {
        ui.data_mut(|d| d.insert_temp(line_id, None::<(Rect, f32, f32)>));
        return None;
    }
    let t = &i18n::t().windows;
    let now = ui.input(|i| i.time);
    let copied = now < state.ai.copied_until;
    let summary = state.summary.clone();
    let failed = state.ai.triage_failed.clone();
    let (mut action, mut copy) = (None, false);
    let mut picked: Option<(String, Option<usize>)> = None;
    let mut commenting: Option<(String, usize, String)> = None;
    // As tall as its content unless the user dragged its bottom border; it scrolls when shorter.
    let content_id = ui.make_persistent_id("pr_banner_content");
    let content: Option<f32> = ui.data(|d| d.get_temp(content_id));
    let max_h = (ui.available_height() - MIN_BELOW).max(MIN_BANNER);
    // A long description does not push the map away: it scrolls, or is dragged taller.
    let natural = content.unwrap_or(FIRST_H);
    let natural = if body.is_empty() {
        natural
    } else {
        natural.min(ui.available_height() * MAX_BODY_SHARE)
    };
    let height = splitter::fit(state.banner_h, natural, max_h, MIN_BANNER, 0.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme::bg_file());
    let mut inner = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink2(MARGIN))
            .layout(Layout::top_down(Align::Min)),
    );
    inner.set_clip_rect(rect.intersect(ui.clip_rect()));
    let scrolled = egui::ScrollArea::vertical()
        .id_salt("pr_banner")
        .auto_shrink([false, false])
        .show(&mut inner, |ui| {
            ui.set_width(ui.available_width());
            if let Some(s) = &summary {
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    if let Some(chat) = opts.chat_target {
                        let ask = ui
                            .add(egui::Button::new(t.pr_ai_ask_chat))
                            .on_hover_text((t.pr_ai_ask_in)(chat));
                        if ask.clicked() {
                            action = Some(ViewAction::AskInChat(chat_prompt(state)));
                        }
                    }
                    // The copy icon, whose name shows on hover; a check says it worked.
                    let (glyph, tip) = if copied {
                        (icons::APPROVE, t.pr_ai_copied)
                    } else {
                        (icons::COPY, t.pr_ai_copy_md)
                    };
                    let side = ui.spacing().interact_size.y;
                    let btn = ui.add(egui::Button::new("").min_size(vec2(side, side)));
                    let size = egui::TextStyle::Button.resolve(ui.style()).size;
                    controls::paint_centered_glyph(ui, btn.rect, glyph, size, theme::text());
                    btn.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
                    copy = btn.on_hover_text(tip).clicked();
                    ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
                        controls::badge(
                            ui,
                            &(t.pr_tip_risk)(risk_word(s.overall)),
                            risk_color(s.overall),
                        );
                        ui.add(egui::Label::new(&s.text).wrap())
                            .on_hover_text(t.pr_ai_not_sure);
                    });
                });
            }
            if let Some((n, total, why)) = &failed {
                ui.add(
                    egui::Label::new(
                        RichText::new((t.pr_ai_triage_failed)(*n, *total, why))
                            .small()
                            .color(theme::warn()),
                    )
                    .wrap(),
                );
            }
            if !findings.is_empty() {
                ui.add_space(4.0);
                let page = ai_ui::pager(
                    ui,
                    ui.make_persistent_id("pr_all_findings_page"),
                    findings.len(),
                    &(t.pr_findings_title)(findings.len()),
                );
                let can_comment = state.can_comment();
                for (path, f) in &findings[page] {
                    let posted = f.line.is_some_and(|l| state.is_posted(path, l, &f.text));
                    let (click, comment) = finding_line(ui, path, f, can_comment, posted);
                    if click {
                        picked = Some((path.clone(), f.line));
                    }
                    if let (true, Some(line)) = (comment, f.line) {
                        commenting = Some((path.clone(), line, f.text.clone()));
                    }
                }
            }
            if !body.is_empty() {
                if summary.is_some() || failed.is_some() || !findings.is_empty() {
                    ui.add_space(6.0);
                }
                ui.label(
                    RichText::new(t.pr_description)
                        .small()
                        .strong()
                        .color(theme::text_muted()),
                );
                crate::chat::rich::markdown::markdown(ui, md, "pr_body", body);
            }
        });
    let content_h = scrolled.content_size.y + 2.0 * MARGIN.y;
    if content != Some(content_h) {
        ui.data_mut(|d| d.insert_temp(content_id, content_h));
        ui.ctx().request_repaint();
    }
    // The bottom border is the divider, drawn by `divider` once the map below is.
    let line = Rect::from_min_max(
        egui::pos2(rect.left(), rect.bottom() - 0.5),
        egui::pos2(rect.right(), rect.bottom() - 0.5),
    );
    ui.data_mut(|d| d.insert_temp(line_id, Some((line, rect.top(), max_h))));
    if let Some((path, line)) = picked {
        state.focus = line.map(|line| Focus {
            path: path.clone(),
            line,
            scroll: true,
        });
        state.selected = Some(path);
    }
    if let Some((path, line, text)) = commenting {
        state.open_comment(&path, line, &text);
    }
    if copy {
        ui.ctx().copy_text(markdown(state));
        state.ai.copied_until = now + COPIED_FOR;
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(COPIED_FOR));
    }
    action
}

/// The banner's bottom border, as a divider: drags its height, double click resets it. Drawn after
/// everything below the banner, so it is above it and grabbable on both sides of the line.
pub fn divider(ui: &mut Ui, state: &mut ChangesReviewState) {
    let id = ui.make_persistent_id("pr_banner_line");
    let Some((line, top, max_h)) = ui
        .data(|d| d.get_temp::<Option<(Rect, f32, f32)>>(id))
        .flatten()
    else {
        return;
    };
    match splitter::divider(ui, id.with("split"), line, Axis::Horizontal) {
        Drag::To(y) => {
            state.banner_h = Some(splitter::fit(Some(y - top), 0.0, max_h, MIN_BANNER, 0.0));
        }
        Drag::Reset => state.banner_h = None,
        Drag::None => {}
    }
}

/// Every finding of the model, the worst first; the ones of a riskier file first among equals.
pub fn all_findings(state: &ChangesReviewState) -> Vec<(String, Finding)> {
    let Some(review) = &state.review else {
        return Vec::new();
    };
    let verdicts: Vec<FileVerdict> = state.verdicts.values().cloned().collect();
    let mut out = Vec::new();
    for path in ai::review_order(review, &verdicts) {
        if let Some(v) = state.verdicts.get(&path) {
            out.extend(v.findings.iter().map(|f| (path.clone(), f.clone())));
        }
    }
    // Stable: the order of the files is kept within a severity.
    out.sort_by_key(|(_, f)| f.severity);
    out
}

/// One finding of the banner: severity, where, and what. Returns whether the row was clicked and
/// whether its comment icon was; the icon is at the right edge of a finding with a line, on a PR.
fn finding_line(
    ui: &mut Ui,
    path: &str,
    f: &Finding,
    can_comment: bool,
    posted: bool,
) -> (bool, bool) {
    let color = ai_ui::severity_color(f.severity);
    let at = f.line.map(|l| format!(":{l}")).unwrap_or_default();
    let commentable = can_comment && f.line.is_some();
    let full = ui.available_width();
    // The whole text is shown, wrapped under its place: cut short it can not be understood.
    let row = ui.horizontal_top(|ui| {
        if commentable {
            ui.set_max_width(full - super::comment::ROOM);
        }
        let (chip, _) = ui.allocate_exact_size(egui::vec2(10.0, 16.0), egui::Sense::hover());
        ui.painter().rect_filled(
            Rect::from_center_size(chip.center(), egui::vec2(10.0, 10.0)),
            0.0,
            color,
        );
        ui.vertical(|ui| {
            ui.label(
                RichText::new(format!("{path}{at}"))
                    .small()
                    .monospace()
                    .color(theme::text_muted()),
            );
            ui.add(egui::Label::new(&f.text).wrap());
        });
    });
    let rect = if commentable {
        Rect::from_min_size(
            row.response.rect.min,
            vec2(full, row.response.rect.height()),
        )
    } else {
        row.response.rect
    };
    let id = ui.make_persistent_id(("pr_banner_finding", path, &f.text));
    let resp = ui
        .interact(rect, id, egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(ai_ui::severity_word(f.severity));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &f.text));
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, 0.0, theme::text().gamma_multiply(0.06));
    }
    let clicked = resp.clicked();
    let comment = commentable && super::comment::button(ui, rect, id.with("comment"), posted);
    (clicked, comment)
}

/// The reviewed files the model rates at least `min`, riskiest first, with their verdicts.
fn flagged(state: &ChangesReviewState, min: Risk) -> Vec<(String, Risk, &FileVerdict)> {
    let Some(review) = &state.review else {
        return Vec::new();
    };
    let verdicts: Vec<FileVerdict> = state.verdicts.values().cloned().collect();
    ai::review_order(review, &verdicts)
        .into_iter()
        .filter_map(|p| {
            let file = review.file(&p)?;
            let v = state.verdicts.get(&p)?;
            let risk = ai::effective_risk(file, Some(v));
            (risk >= min).then_some((p, risk, v))
        })
        .collect()
}

fn tests_word(tests: TestsStatus) -> &'static str {
    let t = &i18n::t().windows;
    match tests {
        TestsStatus::Covered => t.pr_tests_covered,
        TestsStatus::Partial => t.pr_tests_partial,
        TestsStatus::None => t.pr_tests_none,
        TestsStatus::NotApplicable => t.pr_tests_na,
    }
}

pub fn tests_line(tests: TestsStatus) -> String {
    (i18n::t().windows.pr_tests)(tests_word(tests))
}

/// The summary and every Medium or High file with its why, tests and findings, as Markdown.
pub fn markdown(state: &ChangesReviewState) -> String {
    use std::fmt::Write as _;
    let t = &i18n::t().windows;
    let mut out = format!("## {}\n\n", t.pr_md_title);
    if let Some(Summary { text, overall, .. }) = &state.summary {
        let _ = write!(
            out,
            "{text}\n\n{}\n",
            (t.pr_md_overall)(risk_word(*overall))
        );
    }
    for (path, risk, v) in flagged(state, Risk::Medium) {
        let _ = write!(out, "\n### `{path}` ({})\n", risk_word(risk));
        if !v.why.is_empty() {
            let _ = writeln!(out, "{}", v.why);
        }
        if let Some(tests) = v.tests {
            let _ = writeln!(out, "{}", tests_line(tests));
        }
        for f in &v.findings {
            let at = f.line.map(|l| (t.pr_at_line)(l)).unwrap_or_default();
            let _ = writeln!(
                out,
                "- {}{at}: {}",
                ai_ui::severity_word(f.severity),
                f.text
            );
        }
    }
    out
}

/// What `Ask in chat` puts in the message box: the summary and the files rated High.
pub fn chat_prompt(state: &ChangesReviewState) -> String {
    let t = &i18n::t().windows;
    let summary = state
        .summary
        .as_ref()
        .map(|s| {
            s.text
                .lines()
                .map(|l| format!("> {l}"))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    let files: Vec<String> = flagged(state, Risk::High)
        .into_iter()
        .map(|(path, _, v)| {
            if v.why.is_empty() {
                format!("- {path}")
            } else {
                format!("- {path}: {}", v.why)
            }
        })
        .collect();
    let files = if files.is_empty() {
        t.pr_md_none.to_string()
    } else {
        files.join("\n")
    };
    (t.pr_chat_prompt)(&summary, &files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::changes_review::ai::{Finding, Severity};
    use crate::workspace::changes_review::source::DiffSource;
    use crate::workspace::changes_review::{
        ChangeStatus, CompareSpec, FileRole, Review, ReviewFile,
    };

    fn file(path: &str, lines: usize, risk: Risk) -> ReviewFile {
        ReviewFile {
            path: path.into(),
            from: None,
            status: ChangeStatus::Modified,
            added: lines,
            removed: 0,
            role: FileRole::Source,
            risk,
            reasons: Vec::new(),
        }
    }

    fn verdict(path: &str, risk: Risk, why: &str, findings: Vec<Finding>) -> FileVerdict {
        FileVerdict {
            path: path.into(),
            risk,
            why: why.into(),
            tests: Some(TestsStatus::Partial),
            findings,
        }
    }

    fn state() -> ChangesReviewState {
        let mut s = ChangesReviewState::default();
        let gen = s.start(&CompareSpec::WorkingTree);
        let review = Review {
            repo_root: "/r".into(),
            analyzed_dir: "/r".into(),
            source_label: String::new(),
            pr_state: None,
            pr_url: String::new(),
            pr_head: String::new(),
            pr_approved: None,
            context: String::new(),
            pr_body: String::new(),
            files: vec![
                file("a.rs", 5, Risk::Low),
                file("b.rs", 50, Risk::Low),
                file("c.rs", 9, Risk::Low),
            ],
            hidden: Vec::new(),
            diffs: DiffSource::default(),
        };
        s.finish(gen, Ok(review));
        s.verdicts.insert(
            "a.rs".into(),
            verdict("a.rs", Risk::Low, "Just a rename.", Vec::new()),
        );
        s.verdicts.insert(
            "b.rs".into(),
            verdict(
                "b.rs",
                Risk::High,
                "Drops the auth check.",
                vec![Finding {
                    line: Some(42),
                    severity: Severity::Critical,
                    text: "Anyone can call this.".into(),
                }],
            ),
        );
        s.verdicts.insert(
            "c.rs".into(),
            verdict("c.rs", Risk::Medium, "New retry loop.", Vec::new()),
        );
        s.summary = Some(Summary {
            text: "Moves the auth check.\nCould break logins.".into(),
            overall: Risk::High,
            order: Vec::new(),
        });
        s
    }

    #[test]
    fn all_findings_list_the_worst_first_and_the_riskier_file_first_among_equals() {
        let mut s = state();
        let f = |severity, text: &str| Finding {
            line: None,
            severity,
            text: text.into(),
        };
        s.verdicts.get_mut("c.rs").unwrap().findings = vec![
            f(Severity::Minor, "c minor"),
            f(Severity::Critical, "c critical"),
        ];
        s.verdicts
            .get_mut("b.rs")
            .unwrap()
            .findings
            .push(f(Severity::Minor, "b minor"));
        let order: Vec<String> = all_findings(&s).into_iter().map(|(_, f)| f.text).collect();
        // b is rated High, c Medium: b's critical, then c's, then b's minor before c's.
        assert_eq!(
            order,
            ["Anyone can call this.", "c critical", "b minor", "c minor"]
        );
        assert!(all_findings(&ChangesReviewState::default()).is_empty());
    }

    #[test]
    fn the_markdown_has_the_summary_and_only_medium_and_high_files_riskiest_first() {
        let md = markdown(&state());
        assert!(
            md.starts_with("## Review summary\n\nMoves the auth check."),
            "{md}"
        );
        assert!(md.contains("Overall risk: high"));
        let (b, c) = (md.find("### `b.rs` (high)"), md.find("### `c.rs` (medium)"));
        assert!(b.is_some() && c.is_some() && b < c, "{md}");
        assert!(!md.contains("a.rs"), "a low file is left out");
        assert!(md.contains("Drops the auth check.\nTests: partial\n"));
        assert!(md.contains("- critical (line 42): Anyone can call this."));
    }

    #[test]
    fn the_chat_prompt_quotes_the_summary_and_lists_the_high_files() {
        let p = chat_prompt(&state());
        assert!(
            p.contains("> Moves the auth check.\n> Could break logins."),
            "{p}"
        );
        assert!(p.contains("- b.rs: Drops the auth check."));
        assert!(!p.contains("c.rs"), "medium files are not in it");
        let mut none = state();
        none.verdicts.remove("b.rs");
        assert!(chat_prompt(&none).contains(i18n::t().windows.pr_md_none));
    }

    #[test]
    fn a_prs_description_is_there_from_the_first_reading_and_is_formatted() {
        use egui_kittest::kittest::Queryable;
        use egui_kittest::Harness;
        struct Window {
            state: ChangesReviewState,
            md: CommonMarkCache,
        }
        let open = |body: &str| {
            // Before any AI answer: no summary, no findings.
            let mut state = state();
            state.summary = None;
            state.verdicts.clear();
            if let Some(r) = state.review.as_mut() {
                r.pr_body = body.into();
            }
            let window = Window {
                state,
                md: CommonMarkCache::default(),
            };
            let mut h = Harness::builder().with_size([700.0, 500.0]).build_ui_state(
                |ui, w: &mut Window| {
                    show(ui, &mut w.state, &Opts::default(), &mut w.md);
                },
                window,
            );
            h.run();
            h
        };
        let h = open("## Why\nIt is **faster**.\n\n- one\n- two");
        let t = &i18n::t().windows;
        assert!(h.query_by_label(t.pr_description).is_some());
        // Rendered, not shown as markdown source.
        assert!(h.query_by_label_contains("Why").is_some());
        assert!(h.query_by_label_contains("##").is_none());
        assert!(h.query_by_label_contains("**").is_none());
        // No description and no AI answer: no banner at all.
        let h = open("");
        assert!(h.query_by_label(t.pr_description).is_none());
    }

    #[test]
    fn a_finding_with_a_line_on_a_pr_has_a_comment_button_that_opens_the_popup() {
        use egui_kittest::kittest::Queryable;
        use egui_kittest::Harness;
        struct Window {
            state: ChangesReviewState,
            md: CommonMarkCache,
        }
        let open = |pr: bool| {
            let mut state = state();
            state.summary = None;
            if let Some(r) = state.review.as_mut().filter(|_| pr) {
                r.pr_url = "https://github.com/o/r/pull/7".into();
                r.pr_head = "a".repeat(40);
            }
            // A second finding with no line to put a comment on.
            state.verdicts.insert(
                "c.rs".into(),
                verdict(
                    "c.rs",
                    Risk::Medium,
                    "New retry loop.",
                    vec![Finding {
                        line: None,
                        severity: Severity::Minor,
                        text: "Naming.".into(),
                    }],
                ),
            );
            // The app's theme and fonts, from the first frame: the icon is drawn by its own font.
            let mut h = Harness::builder()
                .with_size([700.0, 500.0])
                .with_context_setup(crate::settings::theme::apply)
                .build_ui_state(
                    |ui, w: &mut Window| {
                        show(ui, &mut w.state, &Opts::default(), &mut w.md);
                    },
                    Window {
                        state,
                        md: CommonMarkCache::default(),
                    },
                );
            h.run();
            h
        };
        let tip = i18n::t().windows.pr_comment_tip;
        // Not a PR: no button at all.
        assert!(open(false).query_by_label(tip).is_none());
        let mut h = open(true);
        // One finding has a line (the other has none), so one button.
        assert_eq!(h.query_all_by_label(tip).count(), 1);
        assert!(h.state().state.comment.is_none());
        h.get_by_label(tip).click();
        h.run();
        let draft = h.state().state.comment.clone().unwrap();
        assert_eq!(
            (draft.path.as_str(), draft.line, draft.text.as_str()),
            ("b.rs", 42, "Anyone can call this.")
        );
    }
}
