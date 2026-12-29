//! "New Multi-Session" dialog: compose an immutable team of N models across any available
//! providers before launching.

use std::path::PathBuf;

use egui::class::HasClasses as _;
use egui::{Align, Layout, RichText};
use xade_core::{
    assign_named_handles, Effort, MultiMemberSpec, ProviderId, SavedTeam, SavedTeamMember,
    SessionId, TeamId, WorkspaceId,
};
use xade_runtime::ManagerCmd;

use crate::agents::teams;
use crate::agents::teams::modal::Tab;
use crate::app::{App, SessionVm};
use crate::settings::theme;
use crate::ui::controls;
use crate::ui::icons;

const MIN_WIDTH: f32 = 760.0;
pub(crate) const COL_HANDLE: f32 = 116.0;
pub(crate) const COL_ROLE: f32 = 116.0;
const COL_PROVIDER: f32 = 132.0;
const COL_MODEL: f32 = 228.0;
const COL_EFFORT: f32 = 96.0;
const COL_AUTO: f32 = 96.0;
pub(crate) const COL_LEAD: f32 = 28.0;
pub(crate) const COL_DUPLICATE: f32 = 28.0;
pub(crate) const COL_REMOVE: f32 = 28.0;
pub(crate) const ROW_HEIGHT: f32 = 24.0;

pub struct MultiCreateState {
    pub workspace_id: WorkspaceId,
    pub cwd: PathBuf,
    pub title: String,
    pub rows: Vec<MultiMemberSpec>,
    /// The saved team picked; `None` is a one-off.
    pub team: Option<TeamId>,
    /// A name here saves a one-off team when it starts.
    pub save_as: String,
    /// Single session being promoted to a multi-session, if any.
    pub source_session: Option<SessionId>,
    /// The row index of the picked team's lead, kept across row edits.
    pub lead: Option<usize>,
}

impl MultiCreateState {
    /// Picks a saved team (its roster replaces the rows) or goes back to a one-off, which keeps
    /// them. Auto mode is not part of a team: members start as new ones do.
    pub(crate) fn pick(&mut self, team: Option<&SavedTeam>) {
        self.team = team.map(|t| t.id);
        self.save_as.clear();
        if let Some(team) = team {
            self.rows = crate::agents::teams::team_specs(team);
            self.lead = team.members.iter().position(|m| m.lead);
        }
    }

    /// Removes row `idx`, keeping the lead on the same member when another row goes.
    pub(crate) fn remove_row(&mut self, idx: usize) {
        if idx >= self.rows.len() {
            return;
        }
        self.rows.remove(idx);
        self.lead = match self.lead {
            Some(lead) if lead == idx => None,
            Some(lead) if lead > idx => Some(lead - 1),
            lead => lead,
        };
    }

    /// The rows as a team saves them.
    fn roster(&self) -> Vec<SavedTeamMember> {
        self.rows
            .iter()
            .enumerate()
            .map(|(i, r)| SavedTeamMember {
                provider_id: r.provider_id,
                model_id: r.model_id.clone(),
                effort: r.effort,
                name: r.name.clone(),
                lead: self.lead == Some(i),
                role: r.role.clone(),
            })
            .collect()
    }

    /// Whether the rows no longer say what `team` does.
    pub(crate) fn edits(&self, team: &SavedTeam) -> bool {
        team.members.len() != self.rows.len()
            || team.members.iter().zip(&self.rows).any(|(m, r)| {
                m.provider_id != r.provider_id
                    || m.model_id != r.model_id
                    || m.effort != r.effort
                    || m.name != r.name
            })
    }
}

impl MultiCreateState {
    pub fn default_for(app: &App, workspace_id: WorkspaceId, cwd: PathBuf) -> Option<Self> {
        let providers = app.selectable_providers();
        if providers.is_empty() {
            return None;
        }
        let mut rows = Vec::new();
        if providers.len() >= 2 {
            for p in providers.iter().take(2) {
                rows.push(default_spec(app, *p));
            }
        } else {
            let p = providers[0];
            rows.push(default_spec(app, p));
            rows.push(default_spec(app, p));
        }
        Some(Self {
            workspace_id,
            cwd,
            title: String::new(),
            rows,
            team: None,
            save_as: String::new(),
            source_session: None,
            lead: None,
        })
    }

    /// Pre-fills the dialog from an existing single session so the user can add models and
    /// continue the conversation as a multi-session.
    pub fn from_session(app: &App, vm: &SessionVm) -> Option<Self> {
        let providers = app.selectable_providers();
        if providers.is_empty() {
            return None;
        }
        let first = MultiMemberSpec {
            provider_id: vm.session.provider_id,
            model_id: vm.session.model_id.clone(),
            effort: vm.session.effort,
            auto_mode: vm.session.auto_mode,
            name: String::new(),
            role: String::new(),
        };
        let second_provider = providers
            .iter()
            .copied()
            .find(|&p| p != vm.session.provider_id)
            .unwrap_or(providers[0]);
        let rows = vec![first, default_spec(app, second_provider)];
        Some(Self {
            workspace_id: vm.session.workspace_id,
            cwd: vm.cwd.clone(),
            title: vm.session.title.clone(),
            rows,
            team: None,
            save_as: String::new(),
            source_session: Some(vm.session.id),
            lead: None,
        })
    }
}

pub(crate) fn default_spec(app: &App, provider_id: ProviderId) -> MultiMemberSpec {
    let models = app.provider_models(provider_id);
    let default_id = app.provider_default_model(provider_id);
    let model_id = if !default_id.is_empty()
        && (models.is_empty() || models.iter().any(|m| m.id == default_id))
    {
        default_id
    } else {
        models.first().map(|m| m.id.clone()).unwrap_or(default_id)
    };
    MultiMemberSpec {
        provider_id,
        model_id,
        effort: Effort::Default,
        auto_mode: true,
        name: String::new(),
        role: String::new(),
    }
}

/// The member's handle, editable: a rounded input with a muted `@` and, while blank, a pencil.
/// Blank keeps the `generated` handle, shown as the hint.
pub(crate) fn handle_field(ui: &mut egui::Ui, name: &mut String, generated: &str) {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(COL_HANDLE - 4.0, ROW_HEIGHT), egui::Sense::CLICK);
    let response = response.on_hover_cursor(egui::CursorIcon::Text);
    ui.painter()
        .rect_filled(rect, theme::BUTTON_RADIUS, theme::bg_raised());
    let inner = rect.shrink2(egui::vec2(8.0, 0.0));
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 4.0;
    row.add(egui::Label::new(RichText::new("@").color(theme::text_muted())).selectable(false));
    // The pencil's room is kept once the name is typed, so the text does not shift.
    let font = egui::TextStyle::Body.resolve(ui.style());
    let pencil = ui
        .painter()
        .layout_no_wrap(icons::RENAME.into(), font, theme::text_muted());
    let room = pencil.size().x + 4.0;
    let field = row
        .add(
            egui::TextEdit::singleline(name)
                .frame(egui::Frame::NONE)
                .hint_text(generated)
                .text_color(theme::accent())
                .char_limit(24)
                .desired_width(row.available_width() - room),
        )
        .on_hover_text(crate::i18n::t().windows.mm_handle_tip);
    if response.clicked() {
        field.request_focus();
    }
    if name.is_empty() {
        let at = egui::pos2(
            inner.right() - pencil.size().x,
            rect.center().y - pencil.size().y / 2.0,
        );
        ui.painter().galley(at, pencil, theme::text_muted());
    }
    let edge = if field.has_focus() {
        theme::accent()
    } else if ui.rect_contains_pointer(rect) {
        theme::border_strong()
    } else {
        theme::border()
    };
    ui.painter().rect_stroke(
        rect,
        theme::BUTTON_RADIUS,
        egui::Stroke::new(1.0, edge),
        egui::StrokeKind::Inside,
    );
    // Only handle characters stay (a space becomes `-`, an invisible character is refused), and
    // leaving the field shows the handle the text makes (`Ada Lovelace` is `Ada-Lovelace`).
    if field.changed() {
        *name = name
            .chars()
            .map(|c| if c.is_whitespace() { '-' } else { c })
            .filter(|&c| xade_core::is_handle_char(c))
            .collect();
    }
    if field.lost_focus() {
        *name = xade_core::sanitize_handle(name).unwrap_or_default();
    }
}

/// The column titles above a roster's rows: handle, provider (when shown), model and thinking.
/// Returns the height they take, for a list below that keeps the total.
pub(crate) fn roster_header(ui: &mut egui::Ui, columns: Columns) -> f32 {
    let tw = &crate::i18n::t().windows;
    let t = &crate::i18n::t().agents;
    ui.horizontal(|ui| {
        let title = |ui: &mut egui::Ui, width: f32, text: &str| {
            cell(ui, width, |ui| {
                ui.label(RichText::new(text).small().color(theme::text_muted()));
            });
        };
        title(ui, COL_HANDLE, tw.mm_col_handle);
        if columns.role {
            title(ui, COL_ROLE, t.teams_role_col);
        }
        if columns.provider {
            title(ui, COL_PROVIDER, tw.mm_col_provider);
        }
        title(ui, columns.model, tw.mm_col_model);
        title(ui, COL_EFFORT, tw.mm_col_thinking);
    })
    .response
    .rect
    .height()
        + ui.spacing().item_spacing.y
}

fn effort_label(e: Effort) -> &'static str {
    let tw = &crate::i18n::t().windows;
    match e {
        Effort::Default => tw.effort_default,
        Effort::Low => tw.effort_low,
        Effort::Medium => tw.effort_medium,
        Effort::High => tw.effort_high,
        Effort::XHigh => tw.effort_xhigh,
        Effort::Max => tw.effort_max,
    }
}

/// A `×` remove button painted dead-center inside `COL_REMOVE × ROW_HEIGHT`.
pub(crate) fn remove_button(ui: &mut egui::Ui, enabled: bool) -> egui::Response {
    let tw = &crate::i18n::t().windows;
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, mut resp) = ui.allocate_exact_size(egui::vec2(COL_REMOVE, ROW_HEIGHT), sense);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tw.mm_remove_model));
    if enabled {
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let visuals = if enabled {
            ui.style().interact(&resp)
        } else {
            &ui.visuals().widgets.noninteractive
        };
        let stroke = if !enabled {
            egui::Stroke::NONE
        } else if resp.hovered() || resp.is_pointer_button_down_on() {
            egui::Stroke::new(1.0, theme::border_strong())
        } else {
            egui::Stroke::new(1.0, theme::border())
        };
        ui.painter().rect(
            rect,
            theme::BUTTON_RADIUS,
            visuals.weak_bg_fill,
            stroke,
            egui::StrokeKind::Inside,
        );
        let color = if enabled {
            visuals.text_color()
        } else {
            theme::text_muted().gamma_multiply(0.5)
        };
        let galley = ui.painter().layout_no_wrap(
            icons::CLOSE.into(),
            egui::TextStyle::Button.resolve(ui.style()),
            color,
        );
        let pos = rect.center() - galley.mesh_bounds.center().to_vec2();
        ui.painter().galley(pos, galley, color);
    }
    resp.on_hover_text(tw.mm_remove_model)
}

pub(crate) fn cell(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(
        egui::vec2(width, ROW_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_width(width);
            ui.set_max_width(width);
            add(ui);
        },
    );
}

pub(crate) fn auto_toggle_button(ui: &mut egui::Ui, on: &mut bool) {
    let tw = &crate::i18n::t().windows;
    let (text, fill, fg) = if *on {
        (
            icons::with(icons::AUTO, tw.auto_on),
            theme::ok_bg(),
            theme::ok(),
        )
    } else {
        (
            icons::with(icons::AUTO, tw.auto_off),
            theme::button_fill(),
            theme::text_muted(),
        )
    };
    let mut btn = egui::Button::new(RichText::new(text).small().color(fg))
        .fill(fill)
        .min_size(egui::vec2(COL_AUTO, ROW_HEIGHT));
    if *on {
        btn = btn.with_class(theme::TINTED_CLASS);
    }
    if ui.add(btn).on_hover_text(tw.mm_auto_tip).clicked() {
        *on = !*on;
    }
}

/// Which pickers a roster shows and how wide the model's is.
#[derive(Clone, Copy)]
pub(crate) struct Columns {
    pub provider: bool,
    pub role: bool,
    pub model: f32,
}

impl Columns {
    /// `model` wide beside the provider picker, and over its room too without one.
    pub fn new(provider: bool, model: f32) -> Self {
        let model = if provider {
            model
        } else {
            model + COL_PROVIDER + 8.0
        };
        Self {
            provider,
            role: false,
            model,
        }
    }

    /// Adds the Teams dialog's role column after the handle.
    pub fn with_role(mut self) -> Self {
        self.role = true;
        self
    }
}

/// What one roster row picks.
pub(crate) struct MemberFields<'a> {
    pub provider_id: &'a mut ProviderId,
    pub model_id: &'a mut String,
    pub effort: &'a mut Effort,
}

/// Whether a member can run here: its provider is usable and still lists its model (one that
/// lists none yet is trusted).
pub(crate) fn usable(
    app: &App,
    providers: &[ProviderId],
    provider_id: ProviderId,
    model_id: &str,
) -> bool {
    if !providers.contains(&provider_id) {
        return false;
    }
    let models = app.provider_models(provider_id);
    models.is_empty() || models.iter().any(|m| m.id == model_id)
}

/// `label` prefixed with `pid`'s CLI icon, for ComboBox selected values and dropdown rows.
pub(crate) fn with_provider_icon<'a>(
    ctx: &egui::Context,
    pid: ProviderId,
    label: impl Into<egui::WidgetText>,
) -> egui::Atoms<'a> {
    use egui::IntoAtoms as _;
    let text: egui::WidgetText = label.into();
    match crate::windows::home::provider_icon(ctx, pid) {
        Some(icon) => (icon, text).into_atoms(),
        None => text.into_atoms(),
    }
}

/// The provider, model and thinking pickers of roster row `i`.
pub(crate) fn member_fields(
    app: &App,
    ui: &mut egui::Ui,
    i: usize,
    providers: &[ProviderId],
    columns: Columns,
    row: MemberFields<'_>,
) {
    if columns.provider {
        cell(ui, COL_PROVIDER, |ui| {
            let prev = *row.provider_id;
            egui::ComboBox::from_id_salt(("multi_prov", i))
                .selected_text(with_provider_icon(ui.ctx(), prev, app.provider_name(prev)))
                .width(COL_PROVIDER)
                .truncate()
                .show_ui(ui, |ui| {
                    for &pid in providers {
                        let atoms = with_provider_icon(ui.ctx(), pid, app.provider_name(pid));
                        if ui
                            .add(egui::Button::selectable(*row.provider_id == pid, atoms))
                            .clicked()
                        {
                            *row.provider_id = pid;
                        }
                    }
                });
            if *row.provider_id != prev {
                *row.model_id = default_spec(app, *row.provider_id).model_id;
                *row.effort = Effort::Default;
            }
        });
    }
    let models = app.provider_models(*row.provider_id);
    cell(ui, columns.model, |ui| {
        let ct = &crate::i18n::t().chat;
        let icon = (!columns.provider)
            .then(|| {
                crate::chat::conversation::cli_symbol(ui.ctx(), *row.provider_id)
                    .map(|tex| (tex, egui::Color32::WHITE))
            })
            .flatten();
        let options: Vec<crate::ui::search_select::SearchOption<'_>> = models
            .iter()
            .map(|m| crate::ui::search_select::SearchOption {
                id: &m.id,
                label: &m.label,
                tooltip: None,
            })
            .collect();
        crate::ui::search_select::SearchSelect {
            id: ui.make_persistent_id(("multi_model", i)),
            placeholder: "",
            search_hint: ct.model_search_hint,
            empty_text: ct.model_search_empty,
            hover_text: None,
            width: columns.model,
            max_width: None,
            popup_width: columns.model.max(320.0),
            allow_custom: false,
            monospace: false,
            icon,
        }
        .show_options(ui, &options, row.model_id, |_| false);
    });
    let efforts = app.model_effort_levels(*row.provider_id, row.model_id);
    // A member that cannot run here keeps what it says until it is replaced.
    if !efforts.contains(row.effort) && usable(app, providers, *row.provider_id, row.model_id) {
        *row.effort = Effort::Default;
    }
    cell(ui, COL_EFFORT, |ui| {
        egui::ComboBox::from_id_salt(("multi_effort", i))
            .selected_text(effort_label(*row.effort))
            .width(COL_EFFORT)
            .truncate()
            .show_ui(ui, |ui| {
                for e in efforts {
                    ui.selectable_value(row.effort, e, effort_label(e));
                }
            });
    });
}

/// The `Team:` dropdown; returns a new choice (`Some(None)` is a one-off).
fn team_picker(app: &App, ui: &mut egui::Ui, current: Option<TeamId>) -> Option<Option<TeamId>> {
    let one_off = crate::i18n::t().windows.mm_one_off;
    let selected = current
        .and_then(|id| app.saved_team(id))
        .map_or(one_off, |t| t.name.as_str());
    let mut choice = None;
    egui::ComboBox::from_id_salt("multi_team")
        .selected_text(selected)
        .width(COL_MODEL + COL_PROVIDER)
        .truncate()
        .show_ui(ui, |ui| {
            if ui.selectable_label(current.is_none(), one_off).clicked() {
                choice = Some(None);
            }
            for team in &app.saved_teams {
                let members = teams::handle_list(&team.members);
                let mut label = egui::text::LayoutJob::default();
                let font = egui::TextStyle::Button.resolve(ui.style());
                let name = egui::TextFormat::simple(font.clone(), theme::text());
                label.append(&team.name, 0.0, name);
                let muted = egui::TextFormat::simple(font, theme::text_muted());
                label.append(&format!("   {members}"), 0.0, muted);
                let picked = current == Some(team.id);
                if ui.selectable_label(picked, label).clicked() {
                    choice = Some(Some(team.id));
                }
            }
        });
    choice.filter(|c| *c != current)
}

impl App {
    /// Starts what the dialog holds, first saving a one-off team it names.
    pub(crate) fn start_multi(&self, mut st: MultiCreateState) {
        let name = st.save_as.trim();
        if st.team.is_none() && !name.is_empty() {
            let team = SavedTeam {
                id: TeamId::new(),
                name: name.to_string(),
                members: st.roster(),
                style: None,
            };
            st.team = Some(team.id);
            let _ = self.cmd_tx.send(ManagerCmd::SaveTeam(team));
        }
        if let Some(source_session_id) = st.source_session {
            let _ = self.cmd_tx.send(ManagerCmd::PromoteToMulti {
                source_session_id,
                workspace_id: st.workspace_id,
                cwd: st.cwd,
                title: st.title,
                members: st.rows,
                team_id: st.team,
            });
        } else {
            let _ = self.cmd_tx.send(ManagerCmd::CreateMulti {
                workspace_id: st.workspace_id,
                cwd: st.cwd,
                title: st.title,
                members: st.rows,
                team_id: st.team,
            });
        }
    }
}

/// The saved team with its roster replaced by `members`, keeping its name and style.
fn updated_team(team: &SavedTeam, members: Vec<SavedTeamMember>) -> SavedTeam {
    SavedTeam {
        members,
        ..team.clone()
    }
}

/// A member's role in the UI language, or nothing without one.
fn role_label(ui: &mut egui::Ui, role: &str) {
    if !role.is_empty() {
        let role = crate::agents::teams::modal::role_display(role, &crate::i18n::t().agents);
        ui.add(egui::Label::new(role).truncate());
    }
}

/// Draws the creation modal when open; Start sends `ManagerCmd::CreateMulti`.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(mut st) = app.multi_create.take() else {
        return;
    };
    let tw = &crate::i18n::t().windows;
    let providers = app.selectable_providers();
    let ws_open = app
        .home
        .workspaces
        .iter()
        .any(|w| w.id == st.workspace_id && w.is_open);
    let source_open = st
        .source_session
        .is_some_and(|id| app.sessions.contains_key(&id));
    if providers.is_empty() || (!ws_open && !source_open) {
        return;
    }
    let ws_name = app.workspace_name(st.workspace_id);
    // Deleted while the dialog was open: the rows stay, as a one-off.
    if st.team.is_some_and(|id| app.saved_team(id).is_none()) {
        st.team = None;
    }
    let named: Vec<(&str, &str)> = st
        .rows
        .iter()
        .map(|r| (r.model_id.as_str(), r.name.as_str()))
        .collect();
    let handles = assign_named_handles(&named);
    // A team can name a provider that is not usable here; its picker must show to replace it.
    let show_provider =
        providers.len() > 1 || st.rows.iter().any(|r| !providers.contains(&r.provider_id));
    let mut columns = Columns::new(show_provider, COL_MODEL);
    let mut min_width = MIN_WIDTH;
    if st.rows.iter().any(|r| !r.role.is_empty()) {
        columns = columns.with_role();
        min_width += COL_ROLE + 8.0;
    }
    let model_col = columns.model;
    let mut start = false;
    let mut cancel = false;
    let mut add_row = false;
    let mut remove_idx = None;
    let mut update_team = false;
    let mut picked = None;
    let mut unavailable = false;
    let mut manage = false;

    let promoting = st.source_session.is_some();
    let resp = crate::ui::modal(ctx, egui::Id::unique("create_multi_session")).show(ctx, |ui| {
        ui.set_min_width(min_width);
        ui.label(theme::title(
            if promoting {
                tw.mm_title_continue
            } else {
                tw.mm_title_new
            },
            18.0,
        ));
        let subtitle = if promoting {
            (tw.mm_subtitle_promote)(&ws_name)
        } else {
            (tw.mm_subtitle_new)(&ws_name)
        };
        ui.label(RichText::new(subtitle).small().color(theme::text_muted()));
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(tw.mm_team_label);
            picked = team_picker(app, ui, st.team);
            manage = ui
                .button(tw.mm_manage)
                .on_hover_text(tw.mm_manage_tip)
                .clicked();
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(tw.mm_title_label);
            ui.add(
                egui::TextEdit::singleline(&mut st.title)
                    .hint_text(tw.mm_title_hint)
                    .desired_width(f32::INFINITY),
            )
            // Its hint is not a name.
            .widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::TextInput, true, tw.mm_title_label)
            });
        });
        ui.add_space(12.0);
        ui.label(RichText::new(tw.mm_members).strong());
        ui.add_space(4.0);

        // Column headers aligned with the member rows below.
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(10, 0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let hdr = |ui: &mut egui::Ui, w: f32, text: &str| {
                        cell(ui, w, |ui| {
                            ui.label(RichText::new(text).small().color(theme::text_muted()));
                        });
                    };
                    hdr(ui, COL_HANDLE, tw.mm_col_handle);
                    if columns.role {
                        hdr(ui, COL_ROLE, crate::i18n::t().agents.teams_role_col);
                    }
                    if show_provider {
                        hdr(ui, COL_PROVIDER, tw.mm_col_provider);
                    }
                    hdr(ui, model_col, tw.mm_col_model);
                    hdr(ui, COL_EFFORT, tw.mm_col_thinking);
                    hdr(ui, COL_AUTO, tw.mm_col_auto);
                });
            });
        ui.add_space(2.0);

        let can_remove = st.rows.len() > 1;
        egui::ScrollArea::vertical()
            .max_height(380.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (i, row) in st.rows.iter_mut().enumerate() {
                    let handle = handles.get(i).map_or("agent", String::as_str);
                    // A saved member keeps what it says until the user replaces it.
                    let usable = usable(app, &providers, row.provider_id, &row.model_id);
                    unavailable |= !usable;
                    egui::Frame::new()
                        .fill(theme::bg_raised())
                        .stroke(egui::Stroke::new(1.0, theme::border()))
                        .inner_margin(egui::Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                cell(ui, COL_HANDLE, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("@{handle}"))
                                                .strong()
                                                .color(theme::accent()),
                                        )
                                        .truncate(),
                                    );
                                });
                                if columns.role {
                                    // Roles are changed in the Teams dialog.
                                    cell(ui, COL_ROLE, |ui| role_label(ui, &row.role));
                                }
                                let fields = MemberFields {
                                    provider_id: &mut row.provider_id,
                                    model_id: &mut row.model_id,
                                    effort: &mut row.effort,
                                };
                                member_fields(app, ui, i, &providers, columns, fields);
                                cell(ui, COL_AUTO, |ui| {
                                    auto_toggle_button(ui, &mut row.auto_mode);
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if remove_button(ui, can_remove).clicked() {
                                        remove_idx = Some(i);
                                    }
                                });
                            });
                            if !usable {
                                ui.label(
                                    RichText::new(tw.mm_unavailable)
                                        .small()
                                        .color(theme::warn()),
                                );
                            }
                        });
                    ui.add_space(6.0);
                }
            });

        ui.add_space(4.0);
        if ui
            .button(icons::with(icons::PLUS, tw.mm_add_model))
            .clicked()
        {
            add_row = true;
        }

        ui.add_space(10.0);
        match st.team.and_then(|id| app.saved_team(id)) {
            None => {
                ui.horizontal(|ui| {
                    ui.label(tw.mm_save_as_team);
                    ui.add(
                        egui::TextEdit::singleline(&mut st.save_as)
                            .hint_text(tw.mm_save_as_hint)
                            .desired_width(f32::INFINITY),
                    );
                });
            }
            Some(team) if st.edits(team) => {
                let complete = st.rows.iter().all(|r| !r.model_id.is_empty());
                update_team = ui
                    .add_enabled(complete, egui::Button::new(tw.mm_update_team))
                    .on_hover_text(tw.mm_update_team_tip)
                    .clicked();
            }
            Some(_) => {}
        }

        ui.add_space(14.0);
        crate::ui::modal_actions(ui, |ui| {
            let can_start = !unavailable
                && !st.rows.is_empty()
                && st.rows.iter().all(|r| !r.model_id.is_empty());
            let start_label = if promoting {
                tw.mm_title_continue
            } else {
                tw.mm_start
            };
            start = ui
                .add_enabled(can_start, controls::primary_button(start_label))
                .clicked();
            cancel = ui.button(tw.win_cancel).clicked();
        });
    });

    if let Some(idx) = remove_idx {
        if st.rows.len() > 1 {
            st.remove_row(idx);
        }
    }
    if add_row {
        let pid = st.rows.last().map_or(providers[0], |r| r.provider_id);
        st.rows.push(default_spec(app, pid));
    }

    if update_team {
        if let Some(team) = st.team.and_then(|id| app.saved_team(id)) {
            let _ = app
                .cmd_tx
                .send(ManagerCmd::SaveTeam(updated_team(team, st.roster())));
        }
    }
    if manage {
        app.open_teams(st.team, Tab::Members);
    }
    if let Some(choice) = picked {
        let team = choice.and_then(|id| app.saved_team(id));
        st.pick(team);
    } else if start {
        app.start_multi(st);
        return;
    }
    if cancel || resp.should_close() {
        return;
    }
    app.multi_create = Some(st);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::{NodeT, Queryable};
    use egui_kittest::Harness;

    fn shape_rects(harness: &Harness<'_, ()>) -> Vec<(String, egui::Rect)> {
        fn walk(s: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
            match s {
                egui::Shape::Text(t) => {
                    out.push((t.galley.text().to_string(), s.visual_bounding_rect()));
                }
                egui::Shape::Vec(l) => l.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        harness
            .output()
            .shapes
            .iter()
            .for_each(|c| walk(&c.shape, &mut out));
        out
    }

    fn click(harness: &mut Harness<'_, ()>, at: egui::Pos2) {
        harness.event(egui::Event::PointerMoved(at));
        harness.step();
        for pressed in [true, false] {
            harness.event(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            harness.step();
        }
        harness.step();
    }

    fn field_is_focused_after_clicking(target: &str) {
        let mut name = String::new();
        let mut harness = Harness::builder()
            .with_size([COL_HANDLE + 60.0, ROW_HEIGHT + 60.0])
            .with_context_setup(crate::settings::theme::apply)
            .build_ui(|ui| handle_field(ui, &mut name, "agent"));
        harness.step();
        let at = shape_rects(&harness)
            .into_iter()
            .find(|(text, _)| text == target)
            .map(|(_, rect)| rect.center())
            .unwrap_or_else(|| panic!("no {target:?} painted"));
        click(&mut harness, at);
        let input = harness.get_by_role(egui::accesskit::Role::TextInput);
        assert!(
            input.accesskit_node().is_focused(),
            "clicking {target:?} did not focus the handle"
        );
    }

    #[test]
    fn clicking_the_pencil_focuses_the_handle() {
        field_is_focused_after_clicking(icons::RENAME);
    }

    #[test]
    fn clicking_the_at_focuses_the_handle() {
        field_is_focused_after_clicking("@");
    }

    #[test]
    fn updating_a_team_keeps_its_style() {
        let team = SavedTeam {
            id: TeamId::new(),
            name: "Crew".into(),
            members: Vec::new(),
            style: Some(xade_core::TeamStyle::PlanTogetherFirst),
        };
        let updated = updated_team(
            &team,
            vec![SavedTeamMember {
                provider_id: ProviderId::Claude,
                model_id: "claude-opus-4-6".into(),
                effort: Effort::Default,
                name: String::new(),
                lead: false,
                role: String::new(),
            }],
        );
        assert_eq!(updated.id, team.id);
        assert_eq!(updated.name, team.name);
        assert_eq!(updated.style, Some(xade_core::TeamStyle::PlanTogetherFirst));
        assert_eq!(updated.members.len(), 1);
    }

    #[test]
    fn updating_a_team_keeps_its_lead_through_row_removal() {
        let member = |model: &str, name: &str, lead: bool| SavedTeamMember {
            provider_id: ProviderId::Claude,
            model_id: model.into(),
            effort: Effort::Default,
            name: name.into(),
            lead,
            role: String::new(),
        };
        let saved = SavedTeam {
            id: TeamId::new(),
            name: "Crew".into(),
            members: vec![
                member("claude-opus-4-6", "first", false),
                member("claude-sonnet-4-6", "lead", true),
                member("claude-haiku-4-5", "third", false),
            ],
            style: None,
        };
        let mut state = MultiCreateState {
            workspace_id: WorkspaceId::new(),
            cwd: "/tmp".into(),
            title: String::new(),
            rows: Vec::new(),
            team: None,
            save_as: String::new(),
            source_session: None,
            lead: None,
        };
        let mut saved = saved;
        saved.members[1].role = "Lead".into();
        state.pick(Some(&saved));
        assert_eq!(state.lead, Some(1));
        assert_eq!(state.rows[1].role, "Lead");
        assert_eq!(state.roster()[1].role, "Lead");
        state.remove_row(0);
        assert_eq!(state.lead, Some(0));
        let roster = state.roster();
        assert_eq!(roster.len(), 2);
        assert!(roster[0].lead && !roster[1].lead);
        assert_eq!(roster[0].name, "lead");
        assert_eq!(roster[0].role, "Lead");
        // Switching to one-off keeps both rows and the lead for Save as.
        state.pick(None);
        assert_eq!(state.rows.len(), 2);
        assert_eq!(state.lead, Some(0));
        assert!(state.roster()[0].lead);
        // Removing the lead itself clears it.
        state.remove_row(0);
        assert_eq!(state.lead, None);
        assert!(state.roster().iter().all(|m| !m.lead));
    }
}
