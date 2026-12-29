//! The file panel: the selected file's header, why it is flagged, the review actions and its diff.
//! A draggable divider sets how much room the review block gets against the diff.

use egui::{vec2, Align, Layout, Rect, RichText, Sense, Ui, UiBuilder, WidgetInfo};

use super::state::{ChangesReviewState, DiffEntry, Focus};
use super::treemap_view::{reason_text, risk_color, risk_word, role_word, status_word};
use super::{ai_ui, AiJob, Opts, ViewAction};
use crate::i18n;
use crate::settings::theme;
use crate::ui::splitter::{self, Axis, Drag};
use crate::ui::{controls, icons};
use crate::workspace::changes_review::ai::{FileVerdict, Finding};
use crate::workspace::changes_review::{ChangeStatus, ReviewFile};
use crate::workspace::diff::modal::{unified_body_with_marks, LineMark};

/// Smallest height of the review block and of the diff.
pub const MIN_BLOCK: f32 = 90.0;
const PAD: egui::Vec2 = vec2(10.0, 8.0);

/// Most of the panel's height the review block takes by default; it takes less when its content
/// is shorter.
const BLOCK_SHARE: f32 = 0.5;

pub fn show(
    ui: &mut Ui,
    rect: Rect,
    state: &mut ChangesReviewState,
    opts: &Opts,
) -> Option<ViewAction> {
    ui.painter()
        .rect_filled(rect, theme::pane_bottom_radius(), theme::bg_file());
    let t = &i18n::t().windows;
    let Some(file) = state
        .selected
        .as_deref()
        .and_then(|p| state.review.as_ref().and_then(|r| r.file(p)))
        .cloned()
    else {
        super::centered_label(ui, rect, t.pr_pick_file, theme::text_muted());
        return None;
    };
    let risk = state.risk_of(&file);
    let reviewed = state.is_reviewed(&file.path);
    let line = match (state.diff(&file.path), focused_line(state, &file.path)) {
        (_, Some(line)) => Some(line),
        (Some(DiffEntry::Ready(d)), None) => Some(d.first_changed_line),
        _ => None,
    };
    let mut action = None;

    // The window's own close button, in the top right corner; the header keeps to its left.
    let close_rect = Rect::from_min_size(
        egui::pos2(rect.right() - PAD.x - 22.0, rect.top() + PAD.y - 2.0),
        vec2(22.0, 22.0),
    );
    let closed = ui
        .scope_builder(UiBuilder::new().max_rect(close_rect), |ui| {
            controls::window_button(ui, icons::CLOSE, t.pr_close_file, "").clicked()
        })
        .inner;
    if closed {
        state.selected = None;
        return None;
    }
    let mut head = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_max(
                rect.min + PAD,
                egui::pos2(close_rect.left() - 6.0, rect.max.y - PAD.y),
            ))
            .layout(Layout::top_down(Align::Min)),
    );
    head.set_clip_rect(rect.intersect(ui.clip_rect()));
    head.add(egui::Label::new(RichText::new(&file.path).monospace().strong()).truncate())
        .on_hover_text(&file.path);
    head.add_space(2.0);
    head.horizontal(|ui| {
        ui.label(RichText::new(status_word(file.status)).color(theme::text_muted()));
        controls::badge(ui, risk_word(risk), risk_color(risk));
        ui.label(RichText::new(format!("+{}", file.added)).color(theme::ok()));
        ui.label(RichText::new(format!("\u{2212}{}", file.removed)).color(theme::danger()));
        ui.label(
            RichText::new(role_word(file.role))
                .small()
                .color(theme::text_muted()),
        );
    });
    head.add_space(4.0);
    head.horizontal(|ui| {
        let label = if reviewed {
            icons::with(icons::APPROVE, t.pr_unmark_reviewed)
        } else {
            t.pr_mark_reviewed.to_string()
        };
        if controls::toggle(ui, reviewed, &label).clicked() {
            state.toggle_reviewed(&file.path);
        }
        // The editor opens the file on disk: the working tree's, not another revision's.
        let on_disk = state
            .review
            .as_ref()
            .is_some_and(|r| r.source_label.is_empty());
        let mut open = ui.add_enabled(
            on_disk && file.status != ChangeStatus::Deleted,
            controls::secondary_button(icons::with(icons::VSCODE, t.pr_open_editor)),
        );
        if !on_disk {
            open = open.on_disabled_hover_text(t.pr_open_editor_tree_only);
        }
        if open.clicked() {
            action = Some(ViewAction::OpenEditor {
                path: file.path.clone(),
                line,
            });
        }
    });
    let top = head.min_rect().bottom() + 8.0;
    ui.painter().hline(
        rect.x_range(),
        top - 0.5,
        egui::Stroke::new(1.0, theme::border()),
    );
    let rest = Rect::from_min_max(egui::pos2(rect.left(), top), rect.max);
    if rest.height() <= 0.0 {
        return action;
    }

    let total = rest.height();
    // The block's content height, as the last frame laid it out (the first one has none yet).
    let content_id = ui.scope_id().with(("pr_block_content", &file.path));
    let content: Option<f32> = ui.data(|d| d.get_temp(content_id));
    let default_h = content.map_or(total * BLOCK_SHARE, |h| {
        (h + 2.0 * PAD.y).min(total * BLOCK_SHARE)
    });
    let block_h = splitter::fit(state.split_y, default_h, total, MIN_BLOCK, MIN_BLOCK);
    let line_y = rest.top() + block_h;
    let divider = Rect::from_min_max(
        egui::pos2(rest.left(), line_y),
        egui::pos2(rest.right(), line_y),
    );
    let block = Rect::from_min_max(rest.min, egui::pos2(rest.right(), line_y));
    let diff = Rect::from_min_max(egui::pos2(rest.left(), line_y + 1.0), rest.max);

    let mut review = ui.new_child(
        UiBuilder::new()
            .max_rect(block.shrink2(PAD))
            .layout(Layout::top_down(Align::Min)),
    );
    review.set_clip_rect(block.intersect(ui.clip_rect()));
    let (asked, content_h) = review_block(&mut review, state, &file, opts);
    action = action.or(asked);
    if content != Some(content_h) {
        ui.data_mut(|d| d.insert_temp(content_id, content_h));
        ui.ctx().request_repaint();
    }

    let mut body = ui.new_child(
        UiBuilder::new()
            .max_rect(diff)
            .layout(Layout::top_down(Align::Min)),
    );
    body.set_clip_rect(diff.intersect(ui.clip_rect()));
    diff_body(&mut body, diff, state, &file.path);

    // Drawn after both blocks, so it is above them and grabbable on either side of the line.
    match splitter::divider(
        ui,
        ui.scope_id().with("pr_split_y"),
        divider,
        Axis::Horizontal,
    ) {
        Drag::To(y) => {
            state.split_y = Some(splitter::fit(
                Some(y - rest.top()),
                0.0,
                total,
                MIN_BLOCK,
                MIN_BLOCK,
            ));
        }
        Drag::Reset => state.split_y = None,
        Drag::None => {}
    }
    action
}

/// The line of `path` the user picked in a finding.
fn focused_line(state: &ChangesReviewState, path: &str) -> Option<usize> {
    state
        .focus
        .as_ref()
        .filter(|f| f.path == path)
        .map(|f| f.line)
}

/// The model's review of the file, then why the heuristic flagged it.
fn review_block(
    ui: &mut Ui,
    state: &mut ChangesReviewState,
    file: &ReviewFile,
    opts: &Opts,
) -> (Option<ViewAction>, f32) {
    let t = &i18n::t().windows;
    let mut action = None;
    let out = egui::ScrollArea::vertical()
        .id_salt("pr_review_block")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            action = ai_review(ui, state, file, opts);
            ui.label(
                RichText::new(t.pr_why_flagged)
                    .small()
                    .strong()
                    .color(theme::text_muted()),
            );
            if file.reasons.is_empty() {
                ui.label(RichText::new(t.pr_nothing_unusual).color(theme::text_muted()));
            }
            for reason in &file.reasons {
                ui.add(egui::Label::new(reason_text(*reason)).wrap());
            }
        });
    (action, out.content_size.y)
}

/// The AI part of the block: the button, who answered, the verdict and its findings, or why a
/// run gave nothing.
fn ai_review(
    ui: &mut Ui,
    state: &mut ChangesReviewState,
    file: &ReviewFile,
    opts: &Opts,
) -> Option<ViewAction> {
    let t = &i18n::t().windows;
    let path = &file.path;
    let verdict = state.verdicts.get(path).cloned();
    let running = state.ai.running.contains(path);
    let error = state.ai.errors.get(path).cloned();
    if opts.ai_providers.is_empty() && verdict.is_none() {
        return None;
    }
    let mut action = None;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(t.pr_ai_block)
                .small()
                .strong()
                .color(theme::text_muted()),
        );
        if running {
            crate::ui::spinner(ui, 12.0);
            ui.label(
                RichText::new(t.pr_ai_running)
                    .small()
                    .color(theme::text_muted()),
            );
            if ui.add(controls::stop_button(t.pr_ai_cancel)).clicked() {
                action = Some(ViewAction::CancelAi);
            }
        } else {
            let label = if state.has_deep_review(path) {
                t.pr_ai_rerun
            } else {
                t.pr_ai_file
            };
            action = ui
                .add_enabled_ui(!state.loading, |ui| {
                    ai_ui::launch(ui, label, AiJob::File(path.clone()), state, opts)
                })
                .inner;
        }
        if let Some((provider, model)) = state.ai.reviewers.get(path) {
            ai_ui::reviewer(ui, *provider, model, opts);
        }
    });
    if let Some(why) = &error {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new((t.pr_ai_failed)(why)).color(theme::danger()));
            if !running {
                let retry =
                    ai_ui::launch(ui, t.pr_ai_retry, AiJob::File(path.clone()), state, opts);
                action = action.take().or(retry);
            }
        });
    }
    if let Some(v) = &verdict {
        verdict_view(ui, state, v);
    }
    ui.add_space(6.0);
    action
}

fn verdict_view(ui: &mut Ui, state: &mut ChangesReviewState, v: &FileVerdict) {
    if !v.why.is_empty() {
        ui.add(egui::Label::new(&v.why).wrap());
    }
    if let Some(tests) = v.tests {
        ui.label(
            RichText::new(super::summary::tests_line(tests))
                .small()
                .color(theme::text_muted()),
        );
    }
    if v.findings.is_empty() {
        return;
    }
    let t = &i18n::t().windows;
    let page = ai_ui::pager(
        ui,
        ui.make_persistent_id(("pr_findings_page", &v.path)),
        v.findings.len(),
        &(t.pr_findings_title)(v.findings.len()),
    );
    for i in page {
        let row = finding_row(ui, state, &v.path, i, &v.findings[i]);
        if let Some(line) = row.picked {
            state.focus = Some(Focus {
                path: v.path.clone(),
                line,
                scroll: true,
            });
        }
        if let (true, Some(line)) = (row.comment, v.findings[i].line) {
            state.open_comment(&v.path, line, &v.findings[i].text);
        }
    }
}

/// What a finding's row was asked: its line when the row was clicked and it has one, and whether
/// its comment icon was.
struct FindingRow {
    picked: Option<usize>,
    comment: bool,
}

/// One numbered finding. With a line, on a PR, its comment icon sits at the right edge.
fn finding_row(
    ui: &mut Ui,
    state: &ChangesReviewState,
    path: &str,
    index: usize,
    f: &Finding,
) -> FindingRow {
    let t = &i18n::t().windows;
    let color = ai_ui::severity_color(f.severity);
    let focused = f.line.is_some() && focused_line(state, path) == f.line;
    let commentable = f.line.is_some() && state.can_comment();
    let full = ui.available_width();
    let row = ui.horizontal_top(|ui| {
        if commentable {
            ui.set_max_width(full - super::comment::ROOM);
        }
        let (chip, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
        ui.painter().rect_filled(chip, 0.0, color);
        ui.painter().text(
            chip.center(),
            egui::Align2::CENTER_CENTER,
            (index + 1).to_string(),
            egui::FontId::proportional(11.0),
            theme::bg_terminal(),
        );
        ui.vertical(|ui| {
            let mut head = ai_ui::severity_word(f.severity).to_string();
            if let Some(line) = f.line {
                head = format!("{head} \u{b7} {}", (t.pr_finding_line)(line));
            }
            ui.label(RichText::new(head).small().color(color));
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
    let none = FindingRow {
        picked: None,
        comment: false,
    };
    let Some(line) = f.line else {
        return none;
    };
    let id = ui.scope_id().with(("pr_finding", path, index));
    let resp = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, &f.text));
    if focused {
        ui.painter()
            .rect_filled(rect, 0.0, theme::bg_row_selected().gamma_multiply(0.5));
    } else if resp.hovered() {
        ui.painter()
            .rect_filled(rect, 0.0, theme::text().gamma_multiply(0.06));
    }
    let picked = resp.clicked().then_some(line);
    // After the row's own click area, so the icon is the one under the pointer.
    let comment = commentable
        && super::comment::button(
            ui,
            rect,
            id.with("comment"),
            state.is_posted(path, line, &f.text),
        );
    FindingRow { picked, comment }
}

fn diff_body(ui: &mut Ui, rect: Rect, state: &mut ChangesReviewState, path: &str) {
    let t = &i18n::t().windows;
    match state.diff(path) {
        Some(DiffEntry::Ready(data)) => {
            let marks: Vec<LineMark> = state
                .verdicts
                .get(path)
                .map(|v| {
                    v.findings
                        .iter()
                        .enumerate()
                        .filter_map(|(i, f)| {
                            Some(LineMark {
                                line: f.line?,
                                number: u8::try_from(i + 1).ok()?,
                                color: ai_ui::severity_color(f.severity),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let focus = focused_line(state, path);
            let scroll = state
                .focus
                .as_ref()
                .is_some_and(|f| f.path == path && f.scroll);
            unified_body_with_marks(ui, data, &marks, focus, scroll, theme::pane_bottom_radius());
            // The scroll to a picked finding happens once, on the frame the diff was there to do it.
            if let Some(f) = state.focus.as_mut() {
                f.scroll = false;
            }
        }
        Some(DiffEntry::Failed(why)) => {
            ui.painter()
                .rect_filled(rect, theme::pane_bottom_radius(), theme::bg_terminal());
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                ui.add_space(10.0);
                ui.label(RichText::new(why).color(theme::danger()));
            });
        }
        Some(DiffEntry::Loading) | None => {
            ui.painter()
                .rect_filled(rect, theme::pane_bottom_radius(), theme::bg_terminal());
            let row = Rect::from_center_size(rect.center(), vec2(160.0, 20.0));
            let mut inner = ui.new_child(
                UiBuilder::new()
                    .max_rect(row)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            crate::ui::spinner(&mut inner, 12.0);
            inner.label(RichText::new(t.pr_diff_loading).color(theme::text_muted()));
        }
    }
}
