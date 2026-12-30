//! The shared collaboration card: style picker, live flow canvas and Builder worktree option.

use super::*;

const CARD_MARGIN: f32 = 12.0;
const CANVAS_MARGIN: f32 = 6.0;

/// A hash of what changes the live chart's layout, so its scroll position resets only then.
fn flow_signature(form: &SavedTeam, handles: &[String]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    form.style.map(TeamStyle::key).hash(&mut hasher);
    form.builders_use_worktrees.hash(&mut hasher);
    handles.len().hash(&mut hasher);
    for (handle, member) in handles.iter().zip(&form.members) {
        handle.hash(&mut hasher);
        member.role.trim().to_ascii_lowercase().hash(&mut hasher);
        format!("{:?}", member.provider_id).hash(&mut hasher);
    }
    hasher.finish()
}

/// The live canvas in its rounded frame, sized to its content up to `LIVE_MAX_HEIGHT`.
fn flow_canvas(
    ui: &mut egui::Ui,
    picture: &flow::Flow,
    natural: egui::Vec2,
    scroll_offset: Option<f32>,
    id_salt: &'static str,
) -> egui::containers::scroll_area::ScrollAreaOutput<()> {
    let visible_h = natural.y.min(flow::LIVE_MAX_HEIGHT);
    egui::Frame::new()
        .fill(theme::bg_window())
        .stroke(egui::Stroke::new(1.0, theme::border()))
        .corner_radius(egui::CornerRadius::same(theme::CARD_RADIUS))
        .inner_margin(egui::Margin::same(CANVAS_MARGIN as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let mut area = egui::ScrollArea::both()
                .id_salt(id_salt)
                .max_height(flow::LIVE_MAX_HEIGHT)
                .min_scrolled_height(visible_h)
                .auto_shrink([false, true]);
            if let Some(offset) = scroll_offset {
                area = area.vertical_scroll_offset(offset);
            }
            area.show(ui, |ui| {
                let width = natural.x.max(ui.available_width());
                flow::draw(
                    ui,
                    egui::vec2(width, natural.y),
                    picture,
                    flow::Metrics::LIVE,
                );
            })
        })
        .inner
}

/// Draws the collaboration family card when the team has a role or a style.
pub(crate) fn show(ui: &mut egui::Ui, form: &mut SavedTeam, worktree_choice: &mut Option<bool>) {
    let state_id = ui.make_persistent_id("team_workflow_signature");
    if !(has_any_role(&form.members) || form.style.is_some()) {
        ui.data_mut(|d| d.remove::<u64>(state_id));
        return;
    }
    let t = &crate::i18n::t().agents;
    let handles = teams::team_handles(form);
    let signature = flow_signature(form, &handles);
    let reset = ui.data(|d| d.get_temp::<u64>(state_id)) != Some(signature);
    if reset {
        ui.data_mut(|d| d.insert_temp(state_id, signature));
    }
    egui::Frame::new()
        .fill(theme::bg_raised())
        .stroke(egui::Stroke::new(1.0, theme::border()))
        .corner_radius(egui::CornerRadius::same(theme::CARD_RADIUS))
        .inner_margin(egui::Margin::same(CARD_MARGIN as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let labels: Vec<&str> = TeamStyle::ALL
                .iter()
                .map(|style| style_name(*style, t))
                .collect();
            let selected = form_style(form)
                .and_then(|style| TeamStyle::ALL.iter().position(|s| *s == style))
                .unwrap_or(usize::MAX);
            if let Some(i) = controls::segmented(ui, &labels, selected) {
                choose_style(form, TeamStyle::ALL[i]);
            }
            if let Some(line) = style_strip_line(form, t) {
                ui.add_space(2.0);
                ui.label(muted(line));
            }
            ui.add_space(8.0);
            let members: Vec<(String, String, Option<xade_core::ProviderId>)> = handles
                .iter()
                .zip(form.members.iter())
                .map(|(handle, member)| {
                    (
                        format!("@{handle}"),
                        member.role.clone(),
                        Some(member.provider_id),
                    )
                })
                .collect();
            let worktrees = form.builders_use_worktrees;
            let picture = flow::live_flow_with_providers(&members, form.style, worktrees);
            let natural = flow::natural_size(ui, &picture, flow::Metrics::LIVE);
            let scroll_offset = reset.then(|| {
                if natural.y > flow::LIVE_MAX_HEIGHT {
                    flow::lead_scroll_offset(ui, &picture, flow::Metrics::LIVE).unwrap_or(0.0)
                } else {
                    0.0
                }
            });
            let _ = flow_canvas(ui, &picture, natural, scroll_offset, "team_workflow_flow");
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);
            let has_builder = builder_count(&form.members) > 0;
            let checkbox = ui
                .add_enabled_ui(has_builder, |ui| {
                    controls::checkbox(
                        ui,
                        &mut form.builders_use_worktrees,
                        t.teams_builders_worktrees,
                    )
                })
                .inner;
            if has_builder && checkbox.changed() {
                *worktree_choice = Some(form.builders_use_worktrees);
            }
            if !has_builder {
                let _ = checkbox.on_disabled_hover_text(t.teams_builders_worktrees_no_builder);
            }
            ui.label(muted(t.teams_builders_worktrees_note));
        });
}

/// Replaces whole `@token` mentions through one old-to-new lookup map, skipping email-like
/// `user@handle` tokens. One pass means no rename can chain into another in the same edit.
fn rename_tokens(text: &str, map: &std::collections::HashMap<String, String>) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let prev_is_word = i > 0
                && text[..i]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || xade_core::is_handle_char(c));
            if !prev_is_word {
                let start = i + 1;
                let end = text[start..]
                    .char_indices()
                    .find(|&(_, c)| !xade_core::is_handle_char(c))
                    .map_or(bytes.len(), |(off, _)| start + off);
                let token = &text[start..end];
                if let Some(new) = map.get(&token.to_lowercase()) {
                    out.push('@');
                    out.push_str(new);
                    i = end;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap_or_default();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Replaces whole `@old` handle mentions with `@new` (case-insensitive on `old`, skipping
/// email-like `user@old` tokens).
#[cfg(test)]
pub(crate) fn rename_handle_mentions(text: &str, old: &str, new: &str) -> String {
    if old.is_empty() || new.is_empty() || old.eq_ignore_ascii_case(new) {
        return text.to_string();
    }
    let mut map = std::collections::HashMap::new();
    map.insert(old.to_lowercase(), new.to_string());
    rename_tokens(text, &map)
}

/// Applies every handle rename between `before` and `after` (same roster length) to `text` in
/// one pass over the text, looking each token up in the full old-to-new map.
pub(crate) fn rename_handles(text: &mut String, before: &[String], after: &[String]) {
    if text.is_empty() || before.len() != after.len() {
        return;
    }
    let mut map = std::collections::HashMap::new();
    for (old, new) in before.iter().zip(after.iter()) {
        if old != new {
            map.insert(old.to_lowercase(), new.clone());
        }
    }
    if map.is_empty() {
        return;
    }
    *text = rename_tokens(text, &map);
}

/// Inline instructions markdown card shown in New Multi-Session when Blank is selected.
pub(crate) fn instructions_card(ui: &mut egui::Ui, text: &mut String, handles: &[String]) {
    let t = &crate::i18n::t().agents;
    egui::Frame::new()
        .fill(theme::bg_raised())
        .stroke(egui::Stroke::new(1.0, theme::border()))
        .corner_radius(egui::CornerRadius::same(theme::CARD_RADIUS))
        .inner_margin(egui::Margin::same(CARD_MARGIN as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(t.teams_tab_instructions).strong());
            ui.add_space(6.0);
            named(
                ui.add(
                    egui::TextEdit::multiline(text)
                        .id(ui.make_persistent_id("new_multi_instructions_editor"))
                        .font(egui::TextStyle::Monospace)
                        .desired_width(f32::INFINITY)
                        .desired_rows(5)
                        .hint_text(t.teams_instructions_hint),
                ),
                t.teams_instructions_field,
            );
            let unknown = unknown_handles(text, handles);
            if !unknown.is_empty() {
                ui.add_space(4.0);
                let list = unknown
                    .iter()
                    .map(|(handle, close)| (t.teams_unknown_handle)(handle, close.as_deref()))
                    .collect::<Vec<_>>()
                    .join(", ");
                ui.add(
                    egui::Label::new(
                        RichText::new((t.teams_unknown_handles)(&list))
                            .small()
                            .color(theme::warn()),
                    )
                    .wrap(),
                );
            }
        });
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn members(roles: &[&str]) -> Vec<(String, String, Option<xade_core::ProviderId>)> {
        roles
            .iter()
            .enumerate()
            .map(|(i, role)| {
                (
                    format!("@m-{}", i + 1),
                    (*role).to_string(),
                    Some(xade_core::ProviderId::Claude),
                )
            })
            .collect()
    }

    /// Draws the chart inside a short parent (like the outer New Multi scroll area) and returns
    /// the height the inner scroll area reserves.
    fn canvas_viewport_height(roles: &[&str], style: Option<TeamStyle>) -> f32 {
        let members = members(roles);
        let visible_h = std::rc::Rc::new(std::cell::Cell::new(0.0));
        let measured = visible_h.clone();
        let mut harness = egui_kittest::Harness::builder()
            .with_size([820.0, 400.0])
            .with_context_setup(theme::apply)
            .build_ui(move |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(820.0, 60.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        let picture = flow::live_flow_with_providers(&members, style, false);
                        let natural = flow::natural_size(ui, &picture, flow::Metrics::LIVE);
                        let out = flow_canvas(ui, &picture, natural, None, "workflow_test_flow");
                        measured.set(out.inner_rect.height());
                    },
                );
            });
        harness.run();
        visible_h.get()
    }

    #[test]
    fn a_six_member_chart_shows_its_full_clamped_height_not_eguis_minimum() {
        let roles = ["Lead", "Builder", "", "", "", ""];
        // Inside a short parent, egui would otherwise fall back to its 64 px minimum; the chart
        // reserves min(natural, 130) instead.
        assert_eq!(
            canvas_viewport_height(&roles, Some(TeamStyle::LeadDirects)),
            flow::LIVE_MAX_HEIGHT
        );
    }

    #[test]
    fn a_tall_lead_directs_chart_scrolls_to_the_lead_row_and_other_styles_do_not() {
        let roles = [
            "Lead", "Builder", "Builder", "Builder", "Builder", "Builder", "Builder", "Builder",
        ];
        let team = members(&roles);
        let offset = std::rc::Rc::new(std::cell::Cell::new(f32::NAN));
        let found = offset.clone();
        let mut harness = egui_kittest::Harness::builder()
            .with_size([820.0, 400.0])
            .with_context_setup(theme::apply)
            .build_ui(move |ui| {
                if found.get().is_nan() {
                    let picture =
                        flow::live_flow_with_providers(&team, Some(TeamStyle::LeadDirects), false);
                    found.set(
                        flow::lead_scroll_offset(ui, &picture, flow::Metrics::LIVE)
                            .unwrap_or(f32::NAN),
                    );
                }
            });
        harness.run();
        assert!(offset.get() > 0.0, "offset was {}", offset.get());

        let team = members(&roles);
        let open = std::rc::Rc::new(std::cell::Cell::new(true));
        let open_found = open.clone();
        let mut harness = egui_kittest::Harness::builder()
            .with_size([820.0, 400.0])
            .with_context_setup(theme::apply)
            .build_ui(move |ui| {
                if open_found.get() {
                    let picture = flow::live_flow_with_providers(
                        &team,
                        Some(TeamStyle::OpenDiscussion),
                        false,
                    );
                    open_found
                        .set(flow::lead_scroll_offset(ui, &picture, flow::Metrics::LIVE).is_some());
                }
            });
        harness.run();
        assert!(!open.get(), "Open discussion should not jump to the lead");
    }

    #[test]
    fn rename_handles_does_not_chain_and_swaps_names_in_one_pass() {
        // A cleared name shifts the member below it: lead -> opus, opus -> opus-2.
        let mut text = "@lead reviews; @opus builds; @LEAD again.".to_string();
        rename_handles(
            &mut text,
            &["lead".into(), "opus".into()],
            &["opus".into(), "opus-2".into()],
        );
        assert_eq!(text, "@opus reviews; @opus-2 builds; @opus again.");

        // A numbered shift must not chain: opus-2 -> opus, opus-3 -> opus-2.
        let mut shifted = "ask @opus-2 and @opus-3".to_string();
        rename_handles(
            &mut shifted,
            &["opus-2".into(), "opus-3".into()],
            &["opus".into(), "opus-2".into()],
        );
        assert_eq!(shifted, "ask @opus and @opus-2");

        // Two members swapping names must not rewrite each other's result.
        let mut swapped = "@a and @b, mail@a stays.".to_string();
        rename_handles(
            &mut swapped,
            &["a".into(), "b".into()],
            &["b".into(), "a".into()],
        );
        assert_eq!(swapped, "@b and @a, mail@a stays.");
    }

    #[test]
    fn rename_handle_mentions_updates_whole_tokens_only() {
        assert_eq!(
            rename_handle_mentions(
                "@opus plans, @OPUS reviews, @opus-2 builds, a@opus.io",
                "opus",
                "lead"
            ),
            "@lead plans, @lead reviews, @opus-2 builds, a@opus.io"
        );
    }
}
