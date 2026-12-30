//! The greeting of an empty chat: the CLIs in use as a centered row of icons, the message below.
//! Drawn from the empty state alone; it is never a message, so nothing is stored and it is gone
//! on reopen once the conversation has history.

use crate::chat::conversation::{cli_symbol, cli_symbol_large};
use crate::settings::{background, theme};
use eframe::egui::{self, RichText, TextStyle, TextWrapMode};
use xade_core::ProviderId;

const ICON: f32 = 44.0;
const LARGE_ICON: f32 = ICON * 1.5;
/// What a large icon shrinks to at most, in a team too wide for the pane.
const MIN_ICON: f32 = 24.0;
const GAP: f32 = 18.0;

/// One member icon in the welcome row, with an optional role badge below it.
pub struct Item<'a> {
    pub cli: ProviderId,
    pub role: Option<&'a str>,
}

/// `large` icons are one and a half times the size (smaller when the row would not fit), and the first one is
/// the Lead's when `lead`.
pub struct Row {
    pub large: bool,
    pub lead: bool,
}

const BADGE_GAP: f32 = 6.0;
const BADGE_PAD_X: f32 = 6.0;
const BADGE_PAD_Y: f32 = 2.0;

pub fn show(ui: &mut egui::Ui, clis: &[Item<'_>], row: Row, message: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.3).max(24.0));
        let gaps = clis.len().saturating_sub(1) as f32 * GAP;
        let icon = if row.large {
            let fits = (ui.available_width() - gaps) / clis.len().max(1) as f32;
            LARGE_ICON.min(fits).max(MIN_ICON)
        } else {
            ICON
        };
        let badge_font = TextStyle::Small.resolve(ui.style());
        let badges: Vec<Option<std::sync::Arc<egui::Galley>>> = clis
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let role = item.role.map(str::trim).filter(|r| !r.is_empty())?;
                let color = if row.lead && i == 0 {
                    theme::text()
                } else {
                    theme::text_muted()
                };
                Some(
                    ui.painter()
                        .layout_no_wrap(role.to_string(), badge_font.clone(), color),
                )
            })
            .collect();
        let col_widths: Vec<f32> = badges
            .iter()
            .map(|g| {
                let bw = g.as_ref().map_or(0.0, |g| g.size().x + BADGE_PAD_X * 2.0);
                icon.max(bw)
            })
            .collect();
        let width = col_widths.iter().sum::<f32>() + gaps;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
            for (i, ((item, badge), col_w)) in clis
                .iter()
                .zip(badges.iter())
                .zip(col_widths.iter())
                .enumerate()
            {
                let tex = if row.large {
                    cli_symbol_large(ui.ctx(), item.cli)
                } else {
                    cli_symbol(ui.ctx(), item.cli)
                };
                let Some(tex) = tex else {
                    continue;
                };
                ui.vertical(|ui| {
                    ui.set_width(*col_w);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let pad = ((*col_w - icon) / 2.0).max(0.0);
                    ui.horizontal(|ui| {
                        ui.add_space(pad);
                        let size = egui::Vec2::splat(icon);
                        let resp =
                            ui.add(egui::Image::new((tex.id(), size)).fit_to_exact_size(size));
                        if row.lead && i == 0 {
                            let radius = (icon * 0.1).max(6.0);
                            let center = resp.rect.min + egui::Vec2::splat(radius * 0.6);
                            paint_star(ui.painter(), center, radius);
                            let label = crate::i18n::t().agents.teams_role_lead;
                            resp.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::Role::Image, true, label)
                            });
                            resp.on_hover_text(label);
                        }
                    });
                    if let Some(galley) = badge {
                        ui.add_space(BADGE_GAP);
                        let badge_size = egui::vec2(
                            galley.size().x + BADGE_PAD_X * 2.0,
                            galley.size().y + BADGE_PAD_Y * 2.0,
                        );
                        let badge_pad = ((*col_w - badge_size.x) / 2.0).max(0.0);
                        ui.horizontal(|ui| {
                            ui.add_space(badge_pad);
                            let (rect, resp) =
                                ui.allocate_exact_size(badge_size, egui::Sense::hover());
                            let stroke = if row.lead && i == 0 {
                                theme::accent()
                            } else {
                                theme::border()
                            };
                            ui.painter().rect(
                                rect,
                                egui::CornerRadius::same(theme::CHIP_RADIUS),
                                theme::bg_raised(),
                                egui::Stroke::new(1.0, stroke),
                                egui::StrokeKind::Inside,
                            );
                            let text_pos = rect.center() - galley.size() / 2.0;
                            ui.painter().galley(
                                text_pos,
                                galley.clone(),
                                if row.lead && i == 0 {
                                    theme::text()
                                } else {
                                    theme::text_muted()
                                },
                            );
                            if let Some(role) = item.role {
                                resp.widget_info(|| {
                                    egui::WidgetInfo::labeled(egui::Role::Label, true, role)
                                });
                            }
                        });
                    }
                });
            }
        });
        ui.add_space(12.0);
        // Centered by hand: the backing fills as wide as what it holds, so it must hug the text.
        let text = egui::WidgetText::from(RichText::new(message).color(theme::text_muted()));
        let wrap = (ui.available_width() - 24.0).max(0.0);
        let galley = text.into_galley(ui, Some(TextWrapMode::Wrap), wrap, TextStyle::Body);
        let lead = ((ui.available_width() - galley.size().x) / 2.0).max(0.0);
        ui.horizontal(|ui| {
            ui.add_space(lead);
            background::backed(ui, |ui| ui.label(galley));
        });
    });
}

/// A small filled star with the icons' black outline, so it reads on every background picture.
fn paint_star(painter: &egui::Painter, center: egui::Pos2, radius: f32) {
    let points: Vec<egui::Pos2> = (0..10)
        .map(|i| {
            let angle = i as f32 * std::f32::consts::PI / 5.0 - std::f32::consts::FRAC_PI_2;
            let reach = if i % 2 == 0 { radius } else { radius * 0.5 };
            center + egui::Vec2::angled(angle) * reach
        })
        .collect();
    painter.add(egui::Shape::closed_line(
        points.clone(),
        egui::Stroke::new(radius * 0.4, egui::Color32::BLACK),
    ));
    let mut fill = egui::Mesh::default();
    fill.colored_vertex(center, theme::accent());
    for point in &points {
        fill.colored_vertex(*point, theme::accent());
    }
    for i in 0..10 {
        fill.add_triangle(0, i + 1, (i + 1) % 10 + 1);
    }
    painter.add(fill);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;

    const ALL: [ProviderId; 7] = [
        ProviderId::Claude,
        ProviderId::Antigravity,
        ProviderId::Codex,
        ProviderId::OpenCode,
        ProviderId::Grok,
        ProviderId::Copilot,
        ProviderId::Local,
    ];

    fn drawn(width: f32, clis: &'static [ProviderId], large: bool, lead: bool) -> Harness<'static> {
        let mut harness = Harness::builder()
            .with_size([width, 420.0])
            .with_context_setup(theme::apply)
            .build_ui(move |ui| {
                let items: Vec<Item<'_>> =
                    clis.iter().map(|&cli| Item { cli, role: None }).collect();
                show(ui, &items, Row { large, lead }, "Ready");
            });
        harness.run_ok();
        harness
    }

    fn icons(harness: &Harness<'_>) -> Vec<egui::Rect> {
        fn walk(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(r) if r.brush.is_some() => out.push(r.rect),
                egui::Shape::Vec(all) => all.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        let shapes = &harness.output().shapes;
        shapes.iter().for_each(|s| walk(&s.shape, &mut out));
        out
    }

    #[test]
    fn team_icons_are_larger_and_shrink_to_fit_one_row() {
        assert_eq!(
            icons(&drawn(900.0, &ALL[..1], false, false))[0].width(),
            ICON
        );
        assert_eq!(
            icons(&drawn(900.0, &ALL[..2], true, true))[0].width(),
            LARGE_ICON
        );
        let narrow = icons(&drawn(420.0, &ALL, true, true));
        assert_eq!(narrow.len(), ALL.len());
        assert!(narrow.iter().all(|r| r.top() == narrow[0].top()));
        assert!(
            narrow.iter().all(|r| r.left() >= 0.0 && r.right() <= 420.0),
            "{narrow:?}"
        );
    }

    #[test]
    fn only_a_team_with_a_lead_gets_the_star() {
        let lead = crate::i18n::t().agents.teams_role_lead;
        assert!(drawn(900.0, &ALL[..2], true, true)
            .query_by_label(lead)
            .is_some());
        assert!(drawn(900.0, &ALL[..2], true, false)
            .query_by_label(lead)
            .is_none());
    }

    #[test]
    fn role_badges_render_below_their_icons() {
        let mut harness = Harness::builder()
            .with_size([900.0, 420.0])
            .with_context_setup(theme::apply)
            .build_ui(|ui| {
                let items = [
                    Item {
                        cli: ProviderId::Antigravity,
                        role: Some("Lead"),
                    },
                    Item {
                        cli: ProviderId::OpenCode,
                        role: Some("Builder"),
                    },
                ];
                show(
                    ui,
                    &items,
                    Row {
                        large: true,
                        lead: true,
                    },
                    "Ready",
                );
            });
        harness.run_ok();
        let icon_rects = icons(&harness);
        let builder = harness.get_by_label("Builder").rect();
        assert!(
            builder.top() > icon_rects[1].bottom(),
            "role badge should sit below its icon: badge={builder:?} icon={:?}",
            icon_rects[1]
        );
    }
}
