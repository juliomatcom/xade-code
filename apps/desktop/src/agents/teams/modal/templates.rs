//! Starter team templates and their cards on the Teams dialog's New page.

use super::*;
use xade_core::{ProviderId, TeamStyle};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Template {
    LeadBuilder,
    LeadReviewerBuilder,
    ParallelBuilders,
    Brainstorm,
    Blank,
}

impl Template {
    pub(crate) const ALL: [Template; 5] = [
        Template::LeadBuilder,
        Template::LeadReviewerBuilder,
        Template::ParallelBuilders,
        Template::Brainstorm,
        Template::Blank,
    ];

    /// The template's roles, in member order; a blank role is a member with no role.
    pub(crate) fn roles(self) -> &'static [&'static str] {
        match self {
            Template::LeadBuilder => &["Lead", "Builder"],
            Template::LeadReviewerBuilder => &["Lead", "Reviewer", "Builder"],
            Template::ParallelBuilders => &["Lead", "Builder", "Builder"],
            Template::Brainstorm => &["Researcher", "Researcher", "Reviewer"],
            Template::Blank => &["", ""],
        }
    }

    pub(crate) fn style(self) -> Option<TeamStyle> {
        match self {
            Template::LeadBuilder | Template::ParallelBuilders => Some(TeamStyle::LeadDirects),
            Template::LeadReviewerBuilder => Some(TeamStyle::PlanTogetherFirst),
            Template::Brainstorm => Some(TeamStyle::OpenDiscussion),
            Template::Blank => None,
        }
    }

    /// The template's initial Builder-worktree choice.
    pub(crate) fn builders_use_worktrees(self) -> bool {
        self == Template::ParallelBuilders
    }

    pub(crate) fn name(self, t: &crate::i18n::agents::Strings) -> &'static str {
        match self {
            Template::LeadBuilder => t.teams_template_lead_builder,
            Template::LeadReviewerBuilder => t.teams_template_lead_reviewer_builder,
            Template::ParallelBuilders => t.teams_template_parallel_builders,
            Template::Brainstorm => t.teams_template_brainstorm,
            Template::Blank => t.teams_template_blank,
        }
    }

    fn hint(self, t: &crate::i18n::agents::Strings) -> &'static str {
        match self {
            Template::LeadBuilder => t.teams_template_lead_builder_hint,
            Template::LeadReviewerBuilder => t.teams_template_lead_reviewer_builder_hint,
            Template::ParallelBuilders => t.teams_template_parallel_builders_hint,
            Template::Brainstorm => t.teams_template_brainstorm_hint,
            Template::Blank => t.teams_template_blank_hint,
        }
    }
}

/// Builds the editable draft a template card starts, with blank member names.
pub(super) fn draft(template: Template, name: &str, choices: &[(ProviderId, String)]) -> SavedTeam {
    let members = template
        .roles()
        .iter()
        .enumerate()
        .map(|(i, role)| {
            let (provider_id, model_id) = if choices.is_empty() {
                (ProviderId::Claude, String::new())
            } else {
                choices[i % choices.len()].clone()
            };
            SavedTeamMember {
                provider_id,
                model_id,
                effort: Effort::Default,
                name: String::new(),
                lead: false,
                role: (*role).to_string(),
            }
        })
        .collect();
    SavedTeam {
        id: TeamId::new(),
        name: name.to_string(),
        members,
        style: template.style(),
        builders_use_worktrees: template.builders_use_worktrees(),
        bare_handles: true,
    }
}

fn template_flow(template: Template) -> flow::Flow {
    let t = &crate::i18n::t().agents;
    let members: Vec<(String, String)> = template
        .roles()
        .iter()
        .map(|role| {
            let raw = (*role).to_string();
            let label = if raw.is_empty() {
                raw.clone()
            } else {
                role_display(&raw, t)
            };
            (label, raw)
        })
        .collect();
    flow::flow_with_worktrees(
        &members,
        template.style(),
        template.builders_use_worktrees(),
    )
}

fn card(ui: &mut egui::Ui, template: Template, width: f32, height: f32, actions: &mut Vec<Action>) {
    let t = &crate::i18n::t().agents;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    let name = template.name(t);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hovered = resp.hovered() || resp.is_pointer_button_down_on();
    if ui.is_rect_visible(rect) {
        let p = ui.painter_at(rect);
        p.rect(
            rect,
            egui::CornerRadius::same(theme::BUTTON_RADIUS),
            if hovered {
                theme::bg_hover()
            } else {
                theme::bg_raised()
            },
            egui::Stroke::new(
                1.0,
                if hovered {
                    theme::border_strong()
                } else {
                    theme::border()
                },
            ),
            egui::StrokeKind::Inside,
        );
        let pad = 10.0;
        let picture = egui::Rect::from_min_size(
            egui::pos2(rect.left() + pad, rect.top() + pad),
            egui::vec2(width - pad * 2.0, flow::HEIGHT),
        );
        if template == Template::Blank {
            let font = egui::FontId::proportional(26.0);
            let galley = p.layout_no_wrap(icons::PLUS.into(), font, theme::text_muted());
            p.galley(
                picture.center() - galley.size() / 2.0,
                galley,
                theme::text_muted(),
            );
        } else {
            let f = template_flow(template);
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(picture)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            flow::draw(&mut child, picture.size(), &f, flow::Metrics::THUMBNAIL);
        }
        let name_pos = egui::pos2(rect.left() + pad, picture.bottom() + 8.0);
        let name_font = egui::TextStyle::Button.resolve(ui.style());
        p.text(
            name_pos,
            egui::Align2::LEFT_TOP,
            name,
            name_font,
            theme::text(),
        );
        let hint_font = egui::TextStyle::Small.resolve(ui.style());
        let hint = ui.fonts_mut(|f| {
            f.layout(
                template.hint(t).to_string(),
                hint_font,
                theme::text_muted(),
                width - pad * 2.0,
            )
        });
        p.galley(
            egui::pos2(name_pos.x, name_pos.y + 22.0),
            hint,
            theme::text_muted(),
        );
    }
    if resp.clicked() {
        actions.push(Action::Template(template));
    }
}

/// Draws the templates page, shown whenever no team form is loaded.
pub(super) fn page(ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let t = &crate::i18n::t().agents;
    ui.label(muted(t.teams_intro));
    ui.add_space(12.0);
    let width = ui.available_width();
    let gap = 12.0;
    let card_w = ((width - gap * 2.0) / 3.0).max(120.0);
    let card_h = flow::HEIGHT + 78.0;
    for row in Template::ALL.chunks(3) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for &template in row {
                card(ui, template, card_w, card_h, actions);
            }
        });
        ui.add_space(gap);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use xade_core::validate_team;

    #[test]
    fn draft_follows_the_template_table_for_one_two_and_three_providers() {
        let providers = [ProviderId::Claude, ProviderId::Codex, ProviderId::Grok];
        for count in 1..=3 {
            let choices: Vec<(ProviderId, String)> = providers[..count]
                .iter()
                .map(|&p| (p, format!("{p:?}-default")))
                .collect();
            for template in Template::ALL {
                let name = if template == Template::Blank {
                    ""
                } else {
                    template.name(&crate::i18n::EN.agents)
                };
                let team = draft(template, name, &choices);
                assert_eq!(team.name, name);
                assert_eq!(team.style, template.style());
                assert_eq!(
                    team.builders_use_worktrees,
                    template == Template::ParallelBuilders
                );
                assert_eq!(team.members.len(), template.roles().len());
                for (i, member) in team.members.iter().enumerate() {
                    assert_eq!(member.provider_id, choices[i % count].0);
                    assert_eq!(member.model_id, choices[i % count].1);
                    assert_eq!(member.role, template.roles()[i]);
                    assert!(member.name.is_empty());
                    assert!(!member.lead);
                }
                let mut named = team.clone();
                if named.name.trim().is_empty() {
                    named.name = "Named".into();
                }
                assert!(validate_team(&named).is_ok(), "{template:?}: {named:?}");
            }
        }
    }

    #[test]
    fn blank_matches_a_one_off_team_with_the_same_providers() {
        for count in 1..=3 {
            let providers = [ProviderId::Claude, ProviderId::Codex, ProviderId::Grok];
            let choices: Vec<(ProviderId, String)> = providers[..count]
                .iter()
                .map(|&p| (p, format!("{p:?}-default")))
                .collect();
            let first = choices[0].clone();
            let second = choices.get(1).cloned().unwrap_or(first.clone());
            let expected: Vec<_> = [first, second]
                .into_iter()
                .map(|(provider_id, model_id)| SavedTeamMember {
                    provider_id,
                    model_id,
                    effort: Effort::Default,
                    name: String::new(),
                    lead: false,
                    role: String::new(),
                })
                .collect();
            let team = draft(Template::Blank, "", &choices);
            assert_eq!(team.members, expected);
            assert_eq!(team.name, "");
            assert_eq!(team.style, None);
        }
    }

    #[test]
    fn the_template_table_has_the_expected_roles_and_styles() {
        assert_eq!(Template::LeadBuilder.roles(), ["Lead", "Builder"]);
        assert_eq!(Template::LeadBuilder.style(), Some(TeamStyle::LeadDirects));
        assert_eq!(
            Template::LeadReviewerBuilder.roles(),
            ["Lead", "Reviewer", "Builder"]
        );
        assert_eq!(
            Template::LeadReviewerBuilder.style(),
            Some(TeamStyle::PlanTogetherFirst)
        );
        assert_eq!(
            Template::ParallelBuilders.roles(),
            ["Lead", "Builder", "Builder"]
        );
        assert_eq!(
            Template::ParallelBuilders.style(),
            Some(TeamStyle::LeadDirects)
        );
        assert_eq!(
            Template::Brainstorm.roles(),
            ["Researcher", "Researcher", "Reviewer"]
        );
        assert_eq!(
            Template::Brainstorm.style(),
            Some(TeamStyle::OpenDiscussion)
        );
        assert_eq!(Template::Blank.roles(), ["", ""]);
        assert_eq!(Template::Blank.style(), None);
    }
}
