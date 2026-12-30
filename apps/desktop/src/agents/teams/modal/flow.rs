//! The small picture of who talks to whom: a pure layout with the tests and a painter.

use super::*;
use xade_core::{resolve_style, TeamStyle, LEAD_ROLE};

/// The chip and spacing sizes of a flow picture: compact cards for templates, roomier live.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Metrics {
    pub(crate) chip_height: f32,
    chip_pad_x: f32,
    chip_gap: f32,
    frame_pad: f32,
    link_gap: f32,
    /// Live mode shows every member without grouping and wraps open teams into rows.
    pub(crate) live: bool,
}

impl Metrics {
    pub(crate) const THUMBNAIL: Self = Self {
        chip_height: 22.0,
        chip_pad_x: 8.0,
        chip_gap: 4.0,
        frame_pad: 6.0,
        link_gap: 24.0,
        live: false,
    };

    pub(crate) const LIVE: Self = Self {
        chip_height: 26.0,
        chip_pad_x: 10.0,
        chip_gap: 6.0,
        frame_pad: 8.0,
        link_gap: 28.0,
        live: true,
    };
}

/// Room for three stacked thumbnail chips inside a frame, the tallest picture.
pub(super) const HEIGHT: f32 = 22.0 * 3.0 + 4.0 * 2.0 + 6.0 * 2.0;

/// Tallest the live flow canvas grows before scrolling.
pub(crate) const LIVE_MAX_HEIGHT: f32 = 130.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Chip {
    pub(super) label: String,
    pub(super) role: String,
    pub(super) tip: String,
    pub(super) lead: bool,
    /// A Builder chip, shown with a small folder mark while worktrees are on.
    pub(super) folder: bool,
    /// The member's provider icon, shown right before `@name` in the live team editor.
    pub(super) provider: Option<xade_core::ProviderId>,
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
    builder: bool,
    provider: Option<xade_core::ProviderId>,
}

impl Item {
    fn normal(
        label: String,
        raw_role: &str,
        lead: bool,
        provider: Option<xade_core::ProviderId>,
    ) -> Self {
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
        let builder = raw_role.eq_ignore_ascii_case("Builder");
        Self {
            label,
            raw_role,
            role,
            tip,
            handles,
            lead,
            grouped: false,
            builder,
            provider,
        }
    }

    fn chip(self, worktrees: bool) -> Chip {
        Chip {
            label: self.label,
            role: self.role,
            tip: self.tip,
            lead: self.lead,
            folder: worktrees && self.builder,
            provider: self.provider,
        }
    }
}

fn fit_chips(mut items: Vec<Item>, limit: usize, worktrees: bool) -> Vec<Chip> {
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
        let builder = items[first].builder;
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
                builder,
                provider: None,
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
            builder: false,
            provider: None,
        });
    }
    items.into_iter().map(|item| item.chip(worktrees)).collect()
}

/// Lays out a team's picture from its `(label, role)` members and saved style.
#[cfg(test)]
pub(super) fn flow(members: &[(String, String)], style: Option<TeamStyle>) -> Flow {
    flow_with_worktrees(members, style, false)
}

/// Like [`flow`], marking Builder chips with a folder when `worktrees` is on.
pub(super) fn flow_with_worktrees(
    members: &[(String, String)],
    style: Option<TeamStyle>,
    worktrees: bool,
) -> Flow {
    let with_providers: Vec<(String, String, Option<xade_core::ProviderId>)> = members
        .iter()
        .map(|(label, role)| (label.clone(), role.clone(), None))
        .collect();
    flow_with_providers(&with_providers, style, worktrees)
}

/// Like [`flow_with_worktrees`], also carrying each member's provider icon (thumbnails).
pub(super) fn flow_with_providers(
    members: &[(String, String, Option<xade_core::ProviderId>)],
    style: Option<TeamStyle>,
    worktrees: bool,
) -> Flow {
    flow_inner(members, style, worktrees, false)
}

/// The live flow: every member stays its own chip, never grouped or cut with `+N`.
pub(super) fn live_flow_with_providers(
    members: &[(String, String, Option<xade_core::ProviderId>)],
    style: Option<TeamStyle>,
    worktrees: bool,
) -> Flow {
    flow_inner(members, style, worktrees, true)
}

fn flow_inner(
    members: &[(String, String, Option<xade_core::ProviderId>)],
    style: Option<TeamStyle>,
    worktrees: bool,
    live: bool,
) -> Flow {
    let lead_index = members
        .iter()
        .position(|(_, role, _)| role.trim().eq_ignore_ascii_case(LEAD_ROLE));
    let resolved = resolve_style(style, lead_index.is_some());
    let items: Vec<Item> = members
        .iter()
        .enumerate()
        .map(|(i, (label, role, provider))| {
            Item::normal(label.clone(), role, Some(i) == lead_index, *provider)
        })
        .collect();
    let cards = |items: Vec<Item>, limit: usize| {
        if live {
            items.into_iter().map(|i| i.chip(worktrees)).collect()
        } else {
            fit_chips(items, limit, worktrees)
        }
    };
    match (resolved, lead_index) {
        (Some(TeamStyle::LeadDirects), Some(lead)) => {
            let mut items = items;
            let lead = items.remove(lead).chip(worktrees);
            Flow::Hub {
                lead,
                others: cards(items, 3),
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
                planners: cards(planners, 3),
                rest: cards(rest_items, 3),
            }
        }
        _ => {
            let mut items = items;
            if let Some(lead) = lead_index {
                let lead = items.remove(lead);
                items.insert(0, lead);
            }
            Flow::Open {
                all: cards(items, 6),
            }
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
    metrics: Metrics,
) -> (std::sync::Arc<egui::Galley>, f32, f32) {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let star_w = if chip.lead { star_width(ui) } else { 0.0 };
    let folder_w = if chip.folder { FOLDER_MARK } else { 0.0 };
    let provider_w = if chip
        .provider
        .and_then(|pid| crate::chat::conversation::cli_symbol(ui.ctx(), pid))
        .is_some()
    {
        PROVIDER_MARK
    } else {
        0.0
    };
    let inner = (max_width - metrics.chip_pad_x * 2.0 - star_w - folder_w - provider_w).max(12.0);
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
    let mut job = egui::text::LayoutJob {
        wrap: egui::text::TextWrapping::truncate_at_width(inner),
        ..Default::default()
    };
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
    let width = (galley.size().x + metrics.chip_pad_x * 2.0 + star_w + folder_w + provider_w)
        .min(max_width.max(24.0));
    (galley, width, star_w)
}

/// Room for the small folder mark before a Builder chip's label, icon and gap.
const FOLDER_MARK: f32 = 17.0;
const FOLDER_ICON: f32 = 12.0;
/// Room for a member's provider icon right before `@name`, icon and gap.
const PROVIDER_MARK: f32 = 17.0;
const PROVIDER_ICON: f32 = 13.0;

/// Wide enough for a chip to show its full label and role in the natural live layout.
const NATURAL_MAX_WIDTH: f32 = 10_000.0;

struct Placed<'a> {
    chip: &'a Chip,
    rect: egui::Rect,
    galley: std::sync::Arc<egui::Galley>,
    star_w: f32,
}

struct Connector {
    from: egui::Pos2,
    to: egui::Pos2,
    both: bool,
}

struct LayoutPlan<'a> {
    chips: Vec<Placed<'a>>,
    frames: Vec<egui::Rect>,
    connectors: Vec<Connector>,
    size: egui::Vec2,
}

fn paint_chip(
    ui: &egui::Ui,
    p: &egui::Painter,
    placed: &Placed<'_>,
    origin: egui::Vec2,
    metrics: Metrics,
) {
    let rect = placed.rect.translate(origin);
    let stroke = if placed.chip.lead {
        theme::accent()
    } else {
        theme::border()
    };
    p.rect(
        rect,
        egui::CornerRadius::same(theme::BUTTON_RADIUS),
        theme::bg_raised(),
        egui::Stroke::new(1.0, stroke),
        egui::StrokeKind::Inside,
    );
    let mut x = rect.left() + metrics.chip_pad_x;
    if placed.chip.lead {
        let font = egui::TextStyle::Button.resolve(ui.style());
        let star = p.layout_no_wrap(icons::STAR.into(), font, theme::accent());
        let pos = egui::pos2(x, rect.center().y - star.size().y / 2.0);
        p.galley(pos, star, theme::accent());
        x += placed.star_w;
    }
    if placed.chip.folder {
        let center = egui::pos2(x + FOLDER_ICON / 2.0, rect.center().y);
        let rect = egui::Rect::from_center_size(center, egui::Vec2::splat(FOLDER_ICON));
        crate::ui::controls::paint_centered_glyph(
            ui,
            rect,
            icons::FOLDER,
            FOLDER_ICON,
            theme::text_muted(),
        );
        x += FOLDER_MARK;
    }
    if let Some(tex) = placed
        .chip
        .provider
        .and_then(|pid| crate::chat::conversation::cli_symbol(ui.ctx(), pid))
    {
        let center = egui::pos2(x + PROVIDER_ICON / 2.0, rect.center().y);
        let rect = egui::Rect::from_center_size(center, egui::Vec2::splat(PROVIDER_ICON));
        p.image(
            tex.id(),
            rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        x += PROVIDER_MARK;
    }
    let pos = egui::pos2(x, rect.center().y - placed.galley.size().y / 2.0);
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

fn arrow_head(p: &egui::Painter, tip: egui::Pos2, dir: egui::Vec2) {
    let side = egui::vec2(-dir.y, dir.x) * 3.0;
    let back = tip - dir * 5.0;
    p.add(egui::Shape::convex_polygon(
        vec![tip, back + side, back - side],
        theme::text_muted(),
        egui::Stroke::NONE,
    ));
}

/// A smooth cubic curve leaving and arriving horizontally, with clean horizontal arrowheads.
fn paint_connector(p: &egui::Painter, connector: &Connector, origin: egui::Vec2) {
    let from = connector.from + origin;
    let to = connector.to + origin;
    let dx = to.x - from.x;
    if dx.abs() < 1.0 && (to.y - from.y).abs() < 1.0 {
        return;
    }
    let sign = if dx >= 0.0 { 1.0 } else { -1.0 };
    let handle = (dx.abs() * 0.5).max(24.0) * sign;
    let c1 = from + egui::vec2(handle, 0.0);
    let c2 = to - egui::vec2(handle, 0.0);
    let steps = 20;
    let mut points = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let u = 1.0 - t;
        let point = from
            + (c1 - from) * (3.0 * u * u * t)
            + (c2 - from) * (3.0 * u * t * t)
            + (to - from) * (t * t * t);
        points.push(point);
    }
    p.add(egui::Shape::line(
        points,
        egui::Stroke::new(1.0, theme::text_muted()),
    ));
    let dir = egui::vec2(sign, 0.0);
    arrow_head(p, to, dir);
    if connector.both {
        arrow_head(p, from, -dir);
    }
}

fn register_chip(ui: &egui::Ui, placed: &Placed<'_>, origin: egui::Vec2, index: usize) {
    let resp = ui.interact(
        placed.rect.translate(origin),
        ui.scope_id().with(("flow_chip", index)),
        egui::Sense::hover(),
    );
    let tip = placed.chip.tip.clone();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, tip.clone()));
    resp.on_hover_text(tip);
}

/// Computes the diagram's natural size without clipping any chip.
pub(crate) fn natural_size(ui: &egui::Ui, flow: &Flow, metrics: Metrics) -> egui::Vec2 {
    layout(ui, flow, metrics, None).size
}

/// Scroll offset that brings a Lead-directs chart's Lead row into view, when it is taller than
/// the live canvas. Returns `None` for other chart shapes.
pub(crate) fn lead_scroll_offset(ui: &egui::Ui, flow: &Flow, metrics: Metrics) -> Option<f32> {
    if !metrics.live || !matches!(flow, Flow::Hub { .. }) {
        return None;
    }
    let plan = layout(ui, flow, metrics, None);
    let lead = plan.chips.iter().find(|placed| placed.chip.lead)?;
    let max_offset = (plan.size.y - LIVE_MAX_HEIGHT).max(0.0);
    if max_offset <= 0.0 {
        return Some(0.0);
    }
    let target = lead.rect.center().y - LIVE_MAX_HEIGHT / 2.0;
    Some(target.clamp(0.0, max_offset))
}

fn layout<'a>(
    ui: &egui::Ui,
    flow: &'a Flow,
    metrics: Metrics,
    constrain: Option<f32>,
) -> LayoutPlan<'a> {
    let limit = constrain.unwrap_or(NATURAL_MAX_WIDTH);
    let mut chips = Vec::new();
    let mut frames = Vec::new();
    let mut connectors = Vec::new();
    let chip_h = metrics.chip_height;
    let size = match flow {
        Flow::Hub { lead, others } => {
            let lead_max = constrain.map_or(limit, |w| (w * 0.5).max(40.0));
            let (lead_g, lead_w, lead_star) = chip_metrics(ui, lead, lead_max, metrics);
            let others_max = constrain.map_or(limit, |w| (w - lead_w - metrics.link_gap).max(40.0));
            let mut column = Vec::new();
            let mut column_w: f32 = 0.0;
            for chip in others {
                let (g, w, s) = chip_metrics(ui, chip, others_max, metrics);
                column_w = column_w.max(w);
                column.push((chip, g, w, s));
            }
            let column_h = column_height(column.len(), chip_h, metrics.chip_gap);
            let total_w = lead_w
                + if column.is_empty() {
                    0.0
                } else {
                    metrics.link_gap + column_w
                };
            let total_h = chip_h.max(column_h);
            let lead_rect = egui::Rect::from_min_size(
                egui::pos2(0.0, (total_h - chip_h) / 2.0),
                egui::vec2(lead_w, chip_h),
            );
            let others_x = lead_rect.right() + metrics.link_gap;
            let others_top = (total_h - column_h) / 2.0;
            for (i, (chip, g, w, s)) in column.into_iter().enumerate() {
                let y = others_top + i as f32 * (chip_h + metrics.chip_gap);
                let chip_rect =
                    egui::Rect::from_min_size(egui::pos2(others_x, y), egui::vec2(w, chip_h));
                connectors.push(Connector {
                    from: egui::pos2(lead_rect.right(), lead_rect.center().y),
                    to: egui::pos2(chip_rect.left(), chip_rect.center().y),
                    both: true,
                });
                chips.push(place(chip, chip_rect, g, s));
            }
            chips.push(place(lead, lead_rect, lead_g, lead_star));
            egui::vec2(total_w, total_h)
        }
        Flow::PlanFirst { planners, rest } => {
            let planners_max = constrain.map_or(limit, |w| {
                ((w - metrics.link_gap - metrics.frame_pad * 2.0) * 0.5).max(40.0)
            });
            let mut planner_column = Vec::new();
            let mut planners_w: f32 = 0.0;
            for chip in planners {
                let (g, w, s) = chip_metrics(ui, chip, planners_max, metrics);
                planners_w = planners_w.max(w);
                planner_column.push((chip, g, w, s));
            }
            let planners_h = column_height(planner_column.len(), chip_h, metrics.chip_gap);
            let frame_w = planners_w + metrics.frame_pad * 2.0;
            let frame_h = planners_h + metrics.frame_pad * 2.0;
            let rest_max = constrain.map_or(limit, |w| (w - frame_w - metrics.link_gap).max(40.0));
            let mut rest_column = Vec::new();
            let mut rest_w: f32 = 0.0;
            for chip in rest {
                let (g, w, s) = chip_metrics(ui, chip, rest_max, metrics);
                rest_w = rest_w.max(w);
                rest_column.push((chip, g, w, s));
            }
            let rest_h = column_height(rest_column.len(), chip_h, metrics.chip_gap);
            let total_w = frame_w
                + if rest_column.is_empty() {
                    0.0
                } else {
                    metrics.link_gap + rest_w
                };
            let total_h = frame_h.max(rest_h);
            let frame_rect = egui::Rect::from_min_size(
                egui::pos2(0.0, (total_h - frame_h) / 2.0),
                egui::vec2(frame_w, frame_h),
            );
            frames.push(frame_rect);
            let planners_top = frame_rect.center().y - planners_h / 2.0;
            for (i, (chip, g, w, s)) in planner_column.into_iter().enumerate() {
                let y = planners_top + i as f32 * (chip_h + metrics.chip_gap);
                let chip_rect = egui::Rect::from_min_size(
                    egui::pos2(frame_rect.left() + metrics.frame_pad, y),
                    egui::vec2(w, chip_h),
                );
                chips.push(place(chip, chip_rect, g, s));
            }
            if !rest_column.is_empty() {
                let rest_x = frame_rect.right() + metrics.link_gap;
                let rest_top = (total_h - rest_h) / 2.0;
                connectors.push(Connector {
                    from: egui::pos2(frame_rect.right(), frame_rect.center().y),
                    to: egui::pos2(rest_x, rest_top + rest_h / 2.0),
                    both: false,
                });
                for (i, (chip, g, w, s)) in rest_column.into_iter().enumerate() {
                    let y = rest_top + i as f32 * (chip_h + metrics.chip_gap);
                    let chip_rect =
                        egui::Rect::from_min_size(egui::pos2(rest_x, y), egui::vec2(w, chip_h));
                    chips.push(place(chip, chip_rect, g, s));
                }
            }
            egui::vec2(total_w, total_h)
        }
        Flow::Open { all } => {
            if all.is_empty() {
                return LayoutPlan {
                    chips,
                    frames,
                    connectors,
                    size: egui::Vec2::ZERO,
                };
            }
            if metrics.live {
                // Live mode wraps every member into rows of three.
                let columns = all.len().min(3);
                let rows = all.len().div_ceil(columns);
                let mut measured: Vec<Vec<(f32, std::sync::Arc<egui::Galley>, f32)>> = Vec::new();
                let mut col_w = vec![0.0f32; columns];
                for row in 0..rows {
                    let mut line = Vec::new();
                    for (col, slot) in col_w.iter_mut().enumerate() {
                        let idx = row * columns + col;
                        if let Some(chip) = all.get(idx) {
                            let (g, w, s) = chip_metrics(ui, chip, limit, metrics);
                            *slot = slot.max(w);
                            line.push((w, g, s));
                        }
                    }
                    measured.push(line);
                }
                let gap = metrics.chip_gap;
                let cols_width: f32 =
                    col_w.iter().sum::<f32>() + gap * (columns.saturating_sub(1)) as f32;
                let frame_w = cols_width + metrics.frame_pad * 2.0;
                let body_h = rows as f32 * chip_h + (rows.saturating_sub(1)) as f32 * gap;
                let frame_h = body_h + metrics.frame_pad * 2.0;
                let frame_rect =
                    egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(frame_w, frame_h));
                frames.push(frame_rect);
                let mut idx = 0;
                for (row, line) in measured.into_iter().enumerate() {
                    let mut x = frame_rect.left() + metrics.frame_pad;
                    let y = frame_rect.top() + metrics.frame_pad + row as f32 * (chip_h + gap);
                    for (col, (w, g, s)) in line.into_iter().enumerate() {
                        let chip = &all[idx];
                        idx += 1;
                        let chip_rect =
                            egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, chip_h));
                        chips.push(place(chip, chip_rect, g, s));
                        x += col_w[col] + gap;
                    }
                }
                egui::vec2(frame_w, frame_h)
            } else {
                let columns = if all.len() <= 3 { 1 } else { 2 };
                let col_max = constrain.map_or(limit, |w| {
                    ((w - metrics.frame_pad * 2.0 - metrics.chip_gap * (columns as f32 - 1.0))
                        / columns as f32)
                        .max(40.0)
                });
                let rows = all.len().div_ceil(columns);
                let mut columns_data = Vec::with_capacity(columns);
                let mut total_cols_w: f32 = 0.0;
                let mut max_col_h: f32 = 0.0;
                for chunk in all.chunks(rows) {
                    let mut column = Vec::new();
                    let mut col_w: f32 = 0.0;
                    for chip in chunk {
                        let (g, w, s) = chip_metrics(ui, chip, col_max, metrics);
                        col_w = col_w.max(w);
                        column.push((chip, g, w, s));
                    }
                    let height = column_height(column.len(), chip_h, metrics.chip_gap);
                    max_col_h = max_col_h.max(height);
                    total_cols_w += col_w;
                    columns_data.push((column, col_w, height));
                }
                let gap_w = metrics.chip_gap * columns_data.len().saturating_sub(1) as f32;
                let frame_w = total_cols_w + gap_w + metrics.frame_pad * 2.0;
                let frame_h = max_col_h + metrics.frame_pad * 2.0;
                let frame_rect =
                    egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(frame_w, frame_h));
                frames.push(frame_rect);
                let mut x = frame_rect.left() + metrics.frame_pad;
                for (column, col_w, col_h) in columns_data {
                    let top = frame_rect.center().y - col_h / 2.0;
                    for (i, (chip, g, w, s)) in column.into_iter().enumerate() {
                        let y = top + i as f32 * (chip_h + metrics.chip_gap);
                        let chip_rect =
                            egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, chip_h));
                        chips.push(place(chip, chip_rect, g, s));
                    }
                    x += col_w + metrics.chip_gap;
                }
                egui::vec2(frame_w, frame_h)
            }
        }
    };
    LayoutPlan {
        chips,
        frames,
        connectors,
        size,
    }
}

fn column_height(count: usize, chip_h: f32, gap: f32) -> f32 {
    if count == 0 {
        0.0
    } else {
        count as f32 * chip_h + (count as f32 - 1.0) * gap
    }
}

/// Paints the team picture into `size` starting at the current cursor. Thumbnails constrain chips
/// to `size`; live flows keep their natural size and center inside the allocated rect.
pub(crate) fn draw(ui: &mut egui::Ui, size: egui::Vec2, flow: &Flow, metrics: Metrics) {
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let constrain = (!metrics.live).then_some(size.x);
    let plan = layout(ui, flow, metrics, constrain);
    let slack = (rect.size() - plan.size).max(egui::Vec2::ZERO);
    let offset = rect.min.to_vec2() + slack / 2.0;
    let p = ui.painter_at(rect);
    for frame in &plan.frames {
        p.rect(
            frame.translate(offset),
            egui::CornerRadius::same(theme::BUTTON_RADIUS),
            theme::bg_raised(),
            egui::Stroke::new(1.0, theme::border()),
            egui::StrokeKind::Inside,
        );
    }
    for connector in &plan.connectors {
        paint_connector(&p, connector, offset);
    }
    for item in &plan.chips {
        paint_chip(ui, &p, item, offset, metrics);
    }
    for (index, item) in plan.chips.iter().enumerate() {
        register_chip(ui, item, offset, index);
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
                folder: false,
                provider: None,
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
    fn builder_chips_get_a_folder_mark_when_worktrees_are_on() {
        let team = members(&[("@l", "Lead"), ("@b", "Builder"), ("@r", "Reviewer")]);
        let Flow::Hub { lead, others } =
            flow_with_worktrees(&team, Some(TeamStyle::LeadDirects), true)
        else {
            panic!();
        };
        assert!(!lead.folder);
        assert!(others[0].folder, "@b is a Builder");
        assert!(!others[1].folder, "@r is not a Builder");
        let Flow::Hub { others, .. } = flow(&team, Some(TeamStyle::LeadDirects)) else {
            panic!();
        };
        assert!(others.iter().all(|c| !c.folder));
        // Grouped Builders keep the mark too.
        let many = members(&[
            ("@l", "Lead"),
            ("@b1", "Builder"),
            ("@b2", "Builder"),
            ("@b3", "Builder"),
            ("@r", "Reviewer"),
        ]);
        let Flow::Hub { others, .. } =
            flow_with_worktrees(&many, Some(TeamStyle::LeadDirects), true)
        else {
            panic!();
        };
        assert!(others[0].folder);
        assert!(others[0].label.starts_with("Builder"));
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

    #[test]
    fn live_flow_never_groups_or_cuts_members() {
        let team = members(&[
            ("@l", "Lead"),
            ("@b1", "Builder"),
            ("@b2", "Builder"),
            ("@b3", "Builder"),
            ("@b4", "Builder"),
            ("@r1", "Reviewer"),
            ("@r2", "Reviewer"),
            ("@p", "Planner"),
        ]);
        let with_providers: Vec<_> = team
            .into_iter()
            .map(|(label, role)| (label, role, Some(xade_core::ProviderId::Claude)))
            .collect();
        let Flow::Open { all } =
            live_flow_with_providers(&with_providers, Some(TeamStyle::OpenDiscussion), true)
        else {
            panic!();
        };
        assert_eq!(all.len(), 8);
        assert!(all
            .iter()
            .all(|c| !c.label.contains('\u{00d7}') && !c.label.starts_with('+')));
        assert!(all.iter().all(|c| c.provider.is_some()));
        let builders: Vec<_> = all.iter().filter(|c| c.folder).collect();
        assert_eq!(builders.len(), 4);
        assert!(builders.iter().all(|c| c.role == "Builder"));

        let Flow::Hub { others, .. } =
            live_flow_with_providers(&with_providers, Some(TeamStyle::LeadDirects), false)
        else {
            panic!();
        };
        assert_eq!(others.len(), 7);
        assert!(others.iter().all(|c| c.provider.is_some()));
    }

    #[test]
    fn flow_with_providers_keeps_provider_on_individual_chips_only() {
        let team = vec![
            (
                "@l".into(),
                "Lead".into(),
                Some(xade_core::ProviderId::Claude),
            ),
            (
                "@b1".into(),
                "Builder".into(),
                Some(xade_core::ProviderId::OpenCode),
            ),
            (
                "@b2".into(),
                "Builder".into(),
                Some(xade_core::ProviderId::Codex),
            ),
            (
                "@b3".into(),
                "Builder".into(),
                Some(xade_core::ProviderId::Codex),
            ),
            (
                "@r".into(),
                "Reviewer".into(),
                Some(xade_core::ProviderId::Antigravity),
            ),
        ];
        let Flow::Hub { lead, others } =
            flow_with_providers(&team, Some(TeamStyle::LeadDirects), true)
        else {
            panic!();
        };
        assert_eq!(lead.provider, Some(xade_core::ProviderId::Claude));
        assert_eq!(others[0].provider, None);
        assert_eq!(others[1].provider, Some(xade_core::ProviderId::Antigravity));
    }
}
