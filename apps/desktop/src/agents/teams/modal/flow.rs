//! The small picture of who talks to whom: a pure layout with the tests and a painter.

use super::*;
use xade_core::{resolve_style, TeamStyle, LEAD_ROLE};

/// Room for three stacked chips inside a frame, the tallest picture.
pub(super) const HEIGHT: f32 = CHIP_HEIGHT * 3.0 + CHIP_GAP * 2.0 + FRAME_PAD * 2.0;

const CHIP_HEIGHT: f32 = 22.0;
const CHIP_PAD_X: f32 = 8.0;
const CHIP_GAP: f32 = 4.0;
const FRAME_PAD: f32 = 6.0;
const LINK_GAP: f32 = 24.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Chip {
    pub(super) label: String,
    pub(super) role: String,
    pub(super) tip: String,
    pub(super) lead: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Flow {
    Hub {
        lead: Chip,
        others: Vec<Chip>,
    },
    PlanFirst {
        planners: Vec<Chip>,
        rest: Vec<Chip>,
    },
    Open {
        all: Vec<Chip>,
    },
}

struct Item {
    label: String,
    raw_role: String,
    role: String,
    tip: String,
    handles: String,
    lead: bool,
    grouped: bool,
}

impl Item {
    fn normal(label: String, raw_role: &str, lead: bool) -> Self {
        let t = &crate::i18n::t().agents;
        let raw_role = raw_role.trim().to_string();
        let display = if raw_role.is_empty() {
            String::new()
        } else {
            role_display(&raw_role, t)
        };
        let role = if display.eq_ignore_ascii_case(&label) {
            String::new()
        } else {
            display
        };
        let tip = if role.is_empty() {
            label.clone()
        } else {
            format!("{label} {role}")
        };
        let handles = label.clone();
        Self {
            label,
            raw_role,
            role,
            tip,
            handles,
            lead,
            grouped: false,
        }
    }

    fn chip(self) -> Chip {
        Chip {
            label: self.label,
            role: self.role,
            tip: self.tip,
            lead: self.lead,
        }
    }
}

fn fit(mut items: Vec<Item>, limit: usize) -> Vec<Chip> {
    let t = &crate::i18n::t().agents;
    while items.len() > limit {
        let mut best: Option<(usize, Vec<usize>)> = None;
        for i in 0..items.len() {
            if items[i].lead
                || items[i].grouped
                || items[i].raw_role.is_empty()
                || items[i].raw_role.eq_ignore_ascii_case(LEAD_ROLE)
            {
                continue;
            }
            let indices: Vec<usize> = (i..items.len())
                .filter(|&j| {
                    !items[j].lead
                        && !items[j].grouped
                        && !items[j].raw_role.eq_ignore_ascii_case(LEAD_ROLE)
                        && items[j].raw_role.eq_ignore_ascii_case(&items[i].raw_role)
                })
                .collect();
            if indices.len() > 1 && best.as_ref().is_none_or(|(n, _)| indices.len() > *n) {
                best = Some((indices.len(), indices));
            }
        }
        let Some((count, indices)) = best else {
            break;
        };
        let first = indices[0];
        let role = role_display(&items[first].raw_role, t);
        let label = (t.teams_role_group)(&role, count);
        let tip = indices
            .iter()
            .map(|&i| items[i].label.clone())
            .collect::<Vec<_>>()
            .join(", ");
        for &i in indices.iter().rev() {
            items.remove(i);
        }
        items.insert(
            first,
            Item {
                label,
                raw_role: String::new(),
                role: String::new(),
                tip: tip.clone(),
                handles: tip,
                lead: false,
                grouped: true,
            },
        );
    }
    if items.len() > limit {
        let keep = limit.saturating_sub(1).min(items.len());
        let hidden = items.split_off(keep);
        let count = hidden.len();
        let tip = hidden
            .iter()
            .map(|item| item.handles.clone())
            .collect::<Vec<_>>()
            .join(", ");
        items.push(Item {
            label: format!("+{count}"),
            raw_role: String::new(),
            role: String::new(),
            tip: tip.clone(),
            handles: tip,
            lead: false,
            grouped: true,
        });
    }
    items.into_iter().map(Item::chip).collect()
}

/// Lays out a team's picture from its `(label, role)` members and saved style.
pub(super) fn flow(members: &[(String, String)], style: Option<TeamStyle>) -> Flow {
    let lead_index = members
        .iter()
        .position(|(_, role)| role.trim().eq_ignore_ascii_case(LEAD_ROLE));
    let resolved = resolve_style(style, lead_index.is_some());
    let items: Vec<Item> = members
        .iter()
        .enumerate()
        .map(|(i, (label, role))| Item::normal(label.clone(), role, Some(i) == lead_index))
        .collect();
    match (resolved, lead_index) {
        (Some(TeamStyle::LeadDirects), Some(lead)) => {
            let mut items = items;
            let lead = items.remove(lead).chip();
            Flow::Hub {
                lead,
                others: fit(items, 3),
            }
        }
        (Some(TeamStyle::PlanTogetherFirst), Some(lead)) => {
            let mut planner_items = Vec::new();
            let mut rest_items = Vec::new();
            let mut lead_item = None;
            for (i, item) in items.into_iter().enumerate() {
                if i == lead {
                    lead_item = Some(item);
                } else if item.raw_role.eq_ignore_ascii_case("Planner")
                    || item.raw_role.eq_ignore_ascii_case("Reviewer")
                {
                    planner_items.push(item);
                } else {
                    rest_items.push(item);
                }
            }
            let mut planners = Vec::new();
            if let Some(lead) = lead_item {
                planners.push(lead);
            }
            planners.extend(planner_items);
            Flow::PlanFirst {
                planners: fit(planners, 3),
                rest: fit(rest_items, 3),
            }
        }
        _ => {
            let mut items = items;
            if let Some(lead) = lead_index {
                let lead = items.remove(lead);
                items.insert(0, lead);
            }
            Flow::Open { all: fit(items, 6) }
        }
    }
}

fn star_width(ui: &egui::Ui) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(icons::STAR.into(), font, theme::accent());
    galley.size().x + 4.0
}

/// The chip's text and size, dropping the muted role before cutting the label.
fn chip_metrics(
    ui: &egui::Ui,
    chip: &Chip,
    max_width: f32,
) -> (std::sync::Arc<egui::Galley>, f32, f32) {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let star_w = if chip.lead { star_width(ui) } else { 0.0 };
    let inner = (max_width - CHIP_PAD_X * 2.0 - star_w).max(12.0);
    let label_w = ui
        .painter()
        .layout_no_wrap(chip.label.clone(), font.clone(), theme::text())
        .size()
        .x;
    let role_w = if chip.role.is_empty() {
        0.0
    } else {
        let space = ui
            .painter()
            .layout_no_wrap(" ".into(), font.clone(), theme::text_muted())
            .size()
            .x;
        space
            + ui.painter()
                .layout_no_wrap(chip.role.clone(), font.clone(), theme::text_muted())
                .size()
                .x
    };
    let show_role = !chip.role.is_empty() && label_w + role_w <= inner;
    let mut job = egui::text::LayoutJob::default();
    job.wrap = egui::text::TextWrapping::truncate_at_width(inner);
    job.append(
        &chip.label,
        0.0,
        egui::TextFormat::simple(font.clone(), theme::text()),
    );
    if show_role {
        job.append(
            " ",
            0.0,
            egui::TextFormat::simple(font.clone(), theme::text_muted()),
        );
        job.append(
            &chip.role,
            0.0,
            egui::TextFormat::simple(font.clone(), theme::text_muted()),
        );
    }
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let width = (galley.size().x + CHIP_PAD_X * 2.0 + star_w).min(max_width.max(24.0));
    (galley, width, star_w)
}

struct Placed<'a> {
    chip: &'a Chip,
    rect: egui::Rect,
    galley: std::sync::Arc<egui::Galley>,
    star_w: f32,
}

fn paint_chip(ui: &egui::Ui, p: &egui::Painter, placed: &Placed<'_>) {
    let stroke = if placed.chip.lead {
        theme::accent()
    } else {
        theme::border()
    };
    p.rect(
        placed.rect,
        egui::CornerRadius::same(theme::BUTTON_RADIUS),
        theme::bg_raised(),
        egui::Stroke::new(1.0, stroke),
        egui::StrokeKind::Inside,
    );
    let mut x = placed.rect.left() + CHIP_PAD_X;
    if placed.chip.lead {
        let font = egui::TextStyle::Button.resolve(ui.style());
        let star = p.layout_no_wrap(icons::STAR.into(), font, theme::accent());
        let pos = egui::pos2(x, placed.rect.center().y - star.size().y / 2.0);
        p.galley(pos, star, theme::accent());
        x += placed.star_w;
    }
    let pos = egui::pos2(x, placed.rect.center().y - placed.galley.size().y / 2.0);
    p.galley(pos, placed.galley.clone(), theme::text());
}

fn place(
    chip: &Chip,
    rect: egui::Rect,
    galley: std::sync::Arc<egui::Galley>,
    star_w: f32,
) -> Placed<'_> {
    Placed {
        chip,
        rect,
        galley,
        star_w,
    }
}

fn arrow_head(p: &egui::Painter, tip: egui::Pos2, from: egui::Pos2) {
    let delta = tip - from;
    let len = delta.length();
    if len < 1.0 {
        return;
    }
    let dir = delta / len;
    let side = egui::vec2(-dir.y, dir.x) * 3.0;
    let back = tip - dir * 5.0;
    p.add(egui::Shape::convex_polygon(
        vec![tip, back + side, back - side],
        theme::text_muted(),
        egui::Stroke::NONE,
    ));
}

fn arrow(p: &egui::Painter, from: egui::Pos2, to: egui::Pos2, both: bool) {
    if (to - from).length() < 1.0 {
        return;
    }
    p.line_segment([from, to], egui::Stroke::new(1.0, theme::text_muted()));
    arrow_head(p, to, from);
    if both {
        arrow_head(p, from, to);
    }
}

fn register_chip(ui: &egui::Ui, placed: &Placed<'_>, index: usize) {
    let resp = ui.interact(
        placed.rect,
        ui.scope_id().with(("flow_chip", index)),
        egui::Sense::hover(),
    );
    let tip = placed.chip.tip.clone();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, tip.clone()));
    resp.on_hover_text(tip);
}

/// Paints the team picture into `size` starting at the current cursor.
pub(super) fn draw(ui: &mut egui::Ui, size: egui::Vec2, flow: &Flow) {
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let p = ui.painter_at(rect);
    let mut placed: Vec<Placed<'_>> = Vec::new();
    match flow {
        Flow::Hub { lead, others } => {
            let lead_max = (size.x * 0.5).max(40.0);
            let (lead_g, lead_w, lead_star) = chip_metrics(ui, lead, lead_max);
            let others_max = (size.x - lead_w - LINK_GAP).max(40.0);
            let mut column = Vec::new();
            let mut column_w: f32 = 0.0;
            for chip in others {
                let (g, w, s) = chip_metrics(ui, chip, others_max);
                column_w = column_w.max(w);
                column.push((chip, g, w, s));
            }
            let column_h = if column.is_empty() {
                0.0
            } else {
                column.len() as f32 * CHIP_HEIGHT + (column.len() as f32 - 1.0) * CHIP_GAP
            };
            let total_w = lead_w
                + if column.is_empty() {
                    0.0
                } else {
                    LINK_GAP + column_w
                };
            let start_x = rect.left() + ((size.x - total_w) / 2.0).max(0.0);
            let lead_rect = egui::Rect::from_min_size(
                egui::pos2(start_x, rect.center().y - CHIP_HEIGHT / 2.0),
                egui::vec2(lead_w, CHIP_HEIGHT),
            );
            placed.push(place(lead, lead_rect, lead_g, lead_star));
            let others_x = lead_rect.right() + LINK_GAP;
            let others_top = rect.center().y - column_h / 2.0;
            for (i, (chip, g, w, s)) in column.into_iter().enumerate() {
                let y = others_top + i as f32 * (CHIP_HEIGHT + CHIP_GAP);
                let chip_rect =
                    egui::Rect::from_min_size(egui::pos2(others_x, y), egui::vec2(w, CHIP_HEIGHT));
                arrow(
                    &p,
                    egui::pos2(lead_rect.right(), lead_rect.center().y),
                    egui::pos2(chip_rect.left(), chip_rect.center().y),
                    true,
                );
                placed.push(place(chip, chip_rect, g, s));
            }
        }
        Flow::PlanFirst { planners, rest } => {
            let planners_max = ((size.x - LINK_GAP - FRAME_PAD * 2.0) * 0.5).max(40.0);
            let mut planner_column = Vec::new();
            let mut planners_w: f32 = 0.0;
            for chip in planners {
                let (g, w, s) = chip_metrics(ui, chip, planners_max);
                planners_w = planners_w.max(w);
                planner_column.push((chip, g, w, s));
            }
            let planners_h = if planner_column.is_empty() {
                0.0
            } else {
                planner_column.len() as f32 * CHIP_HEIGHT
                    + (planner_column.len() as f32 - 1.0) * CHIP_GAP
            };
            let frame_w = planners_w + FRAME_PAD * 2.0;
            let frame_h = planners_h + FRAME_PAD * 2.0;
            let rest_max = (size.x - frame_w - LINK_GAP).max(40.0);
            let mut rest_column = Vec::new();
            let mut rest_w: f32 = 0.0;
            for chip in rest {
                let (g, w, s) = chip_metrics(ui, chip, rest_max);
                rest_w = rest_w.max(w);
                rest_column.push((chip, g, w, s));
            }
            let rest_h = if rest_column.is_empty() {
                0.0
            } else {
                rest_column.len() as f32 * CHIP_HEIGHT + (rest_column.len() as f32 - 1.0) * CHIP_GAP
            };
            let total_w = frame_w
                + if rest_column.is_empty() {
                    0.0
                } else {
                    LINK_GAP + rest_w
                };
            let start_x = rect.left() + ((size.x - total_w) / 2.0).max(0.0);
            let frame_rect = egui::Rect::from_min_size(
                egui::pos2(start_x, rect.center().y - frame_h / 2.0),
                egui::vec2(frame_w, frame_h),
            );
            p.rect(
                frame_rect,
                egui::CornerRadius::same(theme::BUTTON_RADIUS),
                theme::bg_raised(),
                egui::Stroke::new(1.0, theme::border()),
                egui::StrokeKind::Inside,
            );
            let planners_top = frame_rect.center().y - planners_h / 2.0;
            for (i, (chip, g, w, s)) in planner_column.into_iter().enumerate() {
                let y = planners_top + i as f32 * (CHIP_HEIGHT + CHIP_GAP);
                let chip_rect = egui::Rect::from_min_size(
                    egui::pos2(frame_rect.left() + FRAME_PAD, y),
                    egui::vec2(w, CHIP_HEIGHT),
                );
                placed.push(place(chip, chip_rect, g, s));
            }
            if !rest_column.is_empty() {
                let rest_x = frame_rect.right() + LINK_GAP;
                let rest_top = rect.center().y - rest_h / 2.0;
                let target_y = rest_top + rest_h / 2.0;
                arrow(
                    &p,
                    egui::pos2(frame_rect.right(), frame_rect.center().y),
                    egui::pos2(rest_x, target_y),
                    false,
                );
                for (i, (chip, g, w, s)) in rest_column.into_iter().enumerate() {
                    let y = rest_top + i as f32 * (CHIP_HEIGHT + CHIP_GAP);
                    let chip_rect = egui::Rect::from_min_size(
                        egui::pos2(rest_x, y),
                        egui::vec2(w, CHIP_HEIGHT),
                    );
                    placed.push(place(chip, chip_rect, g, s));
                }
            }
        }
        Flow::Open { all } => {
            if all.is_empty() {
                return;
            }
            let columns = if all.len() <= 3 { 1 } else { 2 };
            let col_max = ((size.x - FRAME_PAD * 2.0 - CHIP_GAP * (columns as f32 - 1.0))
                / columns as f32)
                .max(40.0);
            let rows = all.len().div_ceil(columns);
            let mut columns_data = Vec::with_capacity(columns);
            let mut total_cols_w: f32 = 0.0;
            let mut max_col_h: f32 = 0.0;
            for chunk in all.chunks(rows) {
                let mut column = Vec::new();
                let mut col_w: f32 = 0.0;
                let mut col_h: f32 = 0.0;
                for chip in chunk {
                    let (g, w, s) = chip_metrics(ui, chip, col_max);
                    col_w = col_w.max(w);
                    col_h = col_h.max(CHIP_HEIGHT);
                    column.push((chip, g, w, s));
                }
                let height = column.len() as f32 * CHIP_HEIGHT
                    + (column.len() as f32 - 1.0).max(0.0) * CHIP_GAP;
                max_col_h = max_col_h.max(height);
                total_cols_w += col_w;
                columns_data.push((column, col_w, height));
            }
            let gap_w = CHIP_GAP * (columns_data.len().saturating_sub(1)) as f32;
            let frame_w = total_cols_w + gap_w + FRAME_PAD * 2.0;
            let frame_h = max_col_h + FRAME_PAD * 2.0;
            let start_x = rect.left() + ((size.x - frame_w) / 2.0).max(0.0);
            let frame_rect = egui::Rect::from_min_size(
                egui::pos2(start_x, rect.center().y - frame_h / 2.0),
                egui::vec2(frame_w, frame_h),
            );
            p.rect(
                frame_rect,
                egui::CornerRadius::same(theme::BUTTON_RADIUS),
                theme::bg_raised(),
                egui::Stroke::new(1.0, theme::border()),
                egui::StrokeKind::Inside,
            );
            let mut x = frame_rect.left() + FRAME_PAD;
            for (column, col_w, col_h) in columns_data {
                let top = frame_rect.center().y - col_h / 2.0;
                for (i, (chip, g, w, s)) in column.into_iter().enumerate() {
                    let y = top + i as f32 * (CHIP_HEIGHT + CHIP_GAP);
                    let chip_rect =
                        egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, CHIP_HEIGHT));
                    placed.push(place(chip, chip_rect, g, s));
                }
                x += col_w + CHIP_GAP;
            }
        }
    }
    for item in &placed {
        paint_chip(ui, &p, item);
    }
    for (index, item) in placed.iter().enumerate() {
        register_chip(ui, item, index);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn members(rows: &[(&str, &str)]) -> Vec<(String, String)> {
        rows.iter()
            .map(|(handle, role)| ((*handle).to_string(), (*role).to_string()))
            .collect()
    }

    fn labels(flow: &Flow) -> Vec<String> {
        match flow {
            Flow::Hub { lead, others } => std::iter::once(lead)
                .chain(others)
                .map(|c| c.label.clone())
                .collect(),
            Flow::PlanFirst { planners, rest } => planners
                .iter()
                .chain(rest)
                .map(|c| c.label.clone())
                .collect(),
            Flow::Open { all } => all.iter().map(|c| c.label.clone()).collect(),
        }
    }

    #[test]
    fn each_style_puts_the_right_members_in_the_right_places() {
        let team = members(&[
            ("@a-1", "Lead"),
            ("@b-1", "Planner"),
            ("@c-1", "Reviewer"),
            ("@d-1", "Builder"),
        ]);
        match flow(&team, Some(TeamStyle::LeadDirects)) {
            Flow::Hub { lead, others } => {
                assert!(lead.lead);
                assert_eq!(lead.label, "@a-1");
                assert_eq!(
                    others.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
                    ["@b-1", "@c-1", "@d-1"]
                );
            }
            other => panic!("{other:?}"),
        }
        match flow(&team, Some(TeamStyle::PlanTogetherFirst)) {
            Flow::PlanFirst { planners, rest } => {
                assert_eq!(
                    planners
                        .iter()
                        .map(|c| c.label.as_str())
                        .collect::<Vec<_>>(),
                    ["@a-1", "@b-1", "@c-1"]
                );
                assert_eq!(
                    rest.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
                    ["@d-1"]
                );
            }
            other => panic!("{other:?}"),
        }
        match flow(&team, Some(TeamStyle::OpenDiscussion)) {
            Flow::Open { all } => assert_eq!(
                all.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
                ["@a-1", "@b-1", "@c-1", "@d-1"]
            ),
            other => panic!("{other:?}"),
        }
        let two_builders = members(&[("@a-1", "Lead"), ("@b-1", "Builder"), ("@c-1", "Builder")]);
        let Flow::Hub { others, .. } = flow(&two_builders, Some(TeamStyle::LeadDirects)) else {
            panic!();
        };
        assert_eq!(
            others.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
            ["@b-1", "@c-1"]
        );
    }

    #[test]
    fn no_lead_always_draws_open_and_moves_none_first() {
        let team = members(&[("@a-1", "Builder"), ("@b-1", "Reviewer")]);
        for style in [
            None,
            Some(TeamStyle::LeadDirects),
            Some(TeamStyle::PlanTogetherFirst),
            Some(TeamStyle::OpenDiscussion),
        ] {
            let f = flow(&team, style);
            let Flow::Open { all } = f else {
                panic!("{style:?} drew {f:?}");
            };
            assert_eq!(
                all.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
                ["@a-1", "@b-1"]
            );
            assert!(all.iter().all(|c| !c.lead));
        }
        let open_with_lead = members(&[("@b-1", "Builder"), ("@a-1", "Lead")]);
        let Flow::Open { all } = flow(&open_with_lead, Some(TeamStyle::OpenDiscussion)) else {
            panic!();
        };
        assert_eq!(all[0].label, "@a-1");
        assert!(all[0].lead);
    }

    #[test]
    fn a_column_groups_same_roles_largest_first_and_never_joins_the_lead() {
        let team = members(&[
            ("@l", "Lead"),
            ("@b1", "Builder"),
            ("@r1", "Reviewer"),
            ("@b2", "Builder"),
            ("@b3", "Builder"),
            ("@b4", "Builder"),
        ]);
        let Flow::Hub { others, .. } = flow(&team, Some(TeamStyle::LeadDirects)) else {
            panic!();
        };
        assert_eq!(others.len(), 2);
        assert_eq!(others[0].label, "Builder \u{00d7}4");
        assert_eq!(others[0].role, "");
        assert_eq!(others[0].tip, "@b1, @b2, @b3, @b4");
        assert_eq!(
            others.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
            ["Builder \u{00d7}4", "@r1"]
        );
        // The Lead stays its own chip even when there is no other Lead.
        assert!(flow(&team, Some(TeamStyle::LeadDirects)).eq(&Flow::Hub {
            lead: Chip {
                label: "@l".into(),
                role: "Lead".into(),
                tip: "@l Lead".into(),
                lead: true,
            },
            others: others.clone(),
        }));
    }

    #[test]
    fn too_many_distinct_chips_end_with_plus_n_and_its_tip_lists_handles() {
        let team = members(&[
            ("@a", "Lead"),
            ("@b", "Builder"),
            ("@c", "Reviewer"),
            ("@d", "Researcher"),
            ("@e", "Planner"),
        ]);
        let Flow::Hub { others, .. } = flow(&team, Some(TeamStyle::LeadDirects)) else {
            panic!();
        };
        assert_eq!(others.len(), 3);
        assert_eq!(others[2].label, "+2");
        assert_eq!(others[2].tip, "@d, @e");
        assert!(others.iter().all(|c| !c.label.contains('×')));
    }

    #[test]
    fn open_holds_six_and_groups_beyond_that() {
        let six = members(&[
            ("@l", "Lead"),
            ("@a", "Planner"),
            ("@b", "Reviewer"),
            ("@c", "Researcher"),
            ("@d", "Builder"),
            ("@e", "Builder"),
        ]);
        let Flow::Open { all } = flow(&six, Some(TeamStyle::OpenDiscussion)) else {
            panic!();
        };
        assert_eq!(all.len(), 6);
        assert_eq!(
            labels(&Flow::Open { all: all.clone() }),
            ["@l", "@a", "@b", "@c", "@d", "@e"]
        );
        assert!(all.iter().all(|c| !c.label.contains('×')));

        let seven = members(&[
            ("@l", "Lead"),
            ("@b1", "Builder"),
            ("@b2", "Builder"),
            ("@b3", "Builder"),
            ("@r", "Reviewer"),
            ("@p", "Planner"),
            ("@s", "Researcher"),
        ]);
        let Flow::Open { all } = flow(&seven, Some(TeamStyle::OpenDiscussion)) else {
            panic!();
        };
        assert_eq!(all.len(), 5);
        assert_eq!(all[0].label, "@l");
        assert_eq!(all[1].label, "Builder \u{00d7}3");
        assert_eq!(all[1].tip, "@b1, @b2, @b3");
    }

    #[test]
    fn a_plan_first_team_with_no_rest_has_no_rest_chips() {
        let team = members(&[("@l", "Lead"), ("@p", "Planner"), ("@r", "Reviewer")]);
        match flow(&team, Some(TeamStyle::PlanTogetherFirst)) {
            Flow::PlanFirst { planners, rest } => {
                assert_eq!(planners.len(), 3);
                assert!(rest.is_empty());
            }
            other => panic!("{other:?}"),
        }
    }
}
