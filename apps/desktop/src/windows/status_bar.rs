//! Bottom status bar: active providers, the git state of the active directory, and the Support
//! Xade Code button.

use std::time::{Duration, Instant};

use egui::{Align, Layout, RichText};
use xade_runtime::GitState;

use crate::app::dialogs::update::UpdatePhase;
use crate::app::App;
use crate::settings::{background, keymap, theme, update};
use crate::ui::controls;

/// Side of the GitHub mark at the right edge.
const GITHUB_SIZE: f32 = 18.0;

/// Width reserved for the FPS text, wide enough for "~999+ fps" in any font.
const FPS_SLOT_WIDTH: f32 = 64.0;

const CHIP_PAD_X: f32 = 8.0;
const CHIP_GAP: f32 = 6.0;
const DOT_GAP: f32 = 5.0;
const PROVIDER_ICON: f32 = 14.0;
const PROVIDER_NAME_GAP: f32 = 6.0;
const PROVIDER_GAP: f32 = 12.0;
const RIGHT_GAP: f32 = 8.0;
const LEFT_GAP: f32 = 8.0;
const CLUSTER_GAP: f32 = 12.0;

/// A gap longer than this between frames means the UI was idle, not animating.
const IDLE_GAP: Duration = Duration::from_millis(250);

/// Short gaps in a row before the meter reads the frame rate rather than the capacity.
const ANIMATING_AFTER: u32 = 3;

/// The shown number changes at most this often, so it can be read.
const FPS_REFRESH: Duration = Duration::from_millis(500);

/// Frame rate readout. Xade Code only repaints on demand, so an idle UI has no rate: while frames
/// follow each other it shows the measured rate, otherwise the rate it could sustain
/// (1 / the last frame's CPU time, prefixed "~").
pub struct FpsMeter {
    last_start: Option<Instant>,
    /// Gap between frame starts, smoothed while frames keep coming.
    gap: Duration,
    /// Frames in a row that came within `IDLE_GAP` of the one before.
    short: u32,
    /// CPU time of the last frame, smoothed.
    work: Duration,
    started: Option<Instant>,
    /// The text on screen and when it was set; see `FPS_REFRESH`.
    shown: String,
    shown_at: Option<Instant>,
}

impl FpsMeter {
    pub fn new() -> Self {
        FpsMeter {
            last_start: None,
            gap: IDLE_GAP,
            short: 0,
            work: Duration::ZERO,
            started: None,
            shown: String::new(),
            shown_at: None,
        }
    }

    pub fn frame_start(&mut self, now: Instant) {
        if let Some(prev) = self.last_start {
            let dt = now.saturating_duration_since(prev);
            if dt < IDLE_GAP {
                self.short += 1;
                self.gap = if self.short == 1 {
                    dt
                } else {
                    self.gap.mul_f32(0.8) + dt.mul_f32(0.2)
                };
            } else {
                self.short = 0;
                self.gap = dt;
            }
        }
        self.last_start = Some(now);
        self.started = Some(now);
    }

    pub fn frame_end(&mut self, now: Instant) {
        let Some(start) = self.started.take() else {
            return;
        };
        let took = now.saturating_duration_since(start);
        self.work = if self.work.is_zero() {
            took
        } else {
            self.work.mul_f32(0.8) + took.mul_f32(0.2)
        };
        if self
            .shown_at
            .is_none_or(|at| now.saturating_duration_since(at) >= FPS_REFRESH)
        {
            self.shown = self.current();
            self.shown_at = Some(now);
        }
    }

    /// "120 fps" while animating, "~900 fps" (capacity) when idle; empty before a frame ran.
    pub fn label(&self) -> String {
        self.shown.clone()
    }

    fn current(&self) -> String {
        if self.last_start.is_none() {
            return String::new();
        }
        // A wakeup or two (two messages a millisecond apart) is not an animation.
        if self.short >= ANIMATING_AFTER {
            return format!("{} fps", fps_text(1.0 / self.gap.as_secs_f32().max(1e-4)));
        }
        if self.work.is_zero() {
            return String::new();
        }
        format!("~{} fps", fps_text(1.0 / self.work.as_secs_f32().max(1e-4)))
    }
}

/// At most three digits; anything above 999 reads "999+".
fn fps_text(fps: f32) -> String {
    let n = fps.round();
    if n > 999.0 {
        "999+".into()
    } else {
        format!("{n}")
    }
}

/// Where the missing-git hint sends users.
pub(crate) const GIT_DOWNLOAD_URL: &str = "https://git-scm.com/downloads";

/// What the user clicked in the bottom status bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    None,
    Status,
    Git,
    Support,
    Update,
}

/// Draws the bar and reports which section, if any, was clicked.
pub fn show(app: &App, ui: &mut egui::Ui) -> Click {
    let t = &crate::i18n::t().windows;
    let mut clicked = Click::None;
    let frame = egui::Frame::new()
        .fill(background::fill_or_clear(ui.ctx(), theme::bg_status()))
        .inner_margin(egui::Margin {
            left: 12,
            right: 12,
            top: 0,
            bottom: 4,
        });
    // The panel adds 12 pt of inner margin on each side.
    let width = (ui.available_width() - 24.0).max(0.0);
    let view = repo_view(app, t);
    let pending = app.chord.pending(Instant::now()).map(|first| {
        let first = keymap::stroke_label(&first, cfg!(target_os = "macos"));
        format!("{first} \u{2026}")
    });
    let warning = app.warning_text().map(str::to_string);
    let providers = provider_views(app);
    let dot_w = dot_width(ui);
    let provider_name_gaps: f32 = providers
        .iter()
        .map(|p| PROVIDER_NAME_GAP + small_width(ui, &p.name))
        .sum();
    let provider_group_width = if providers.is_empty() {
        0.0
    } else {
        providers.len() as f32 * PROVIDER_ICON
            + PROVIDER_GAP * (providers.len() - 1) as f32
            + provider_name_gaps
    };
    let update = app
        .update_status
        .as_ref()
        .and_then(update::UpdateStatus::available_version)
        .map(|version| {
            (
                version.to_string(),
                app.update_modal.phase == UpdatePhase::Done,
            )
        });
    let update_label = update.as_ref().map(|(version, restart)| {
        if *restart {
            (t.bar_update_restart)(version)
        } else {
            (t.bar_update_available)(version)
        }
    });
    let update_width = update_label.as_ref().map_or(0.0, |label| {
        small_width(ui, label) + 2.0 * ui.spacing().button_padding.x
    });
    let change_text_width = view
        .as_ref()
        .map_or(0.0, |view| chip_change_text_width(ui, view));

    let mut left_width = match &view {
        Some(view) => {
            chip_prefix_width(ui, view, t)
                + match &view.detail {
                    RepoDetail::Repo { changes, .. } if !changes.is_empty() => {
                        dot_w + DOT_GAP + change_text_width
                    }
                    RepoDetail::Repo { .. } => change_text_width,
                    _ => 0.0,
                }
        }
        None => small_width(ui, t.bar_no_directory),
    };
    if let Some(pending) = &pending {
        left_width += LEFT_GAP + small_width(ui, pending);
    }
    if let Some(warning) = &warning {
        left_width += LEFT_GAP + small_width(ui, warning);
    }
    let mut right_width = GITHUB_SIZE;
    if app.config.show_fps {
        right_width += RIGHT_GAP + FPS_SLOT_WIDTH;
    }
    if update_label.is_some() {
        right_width += RIGHT_GAP + update_width;
    }
    if !providers.is_empty() {
        right_width += RIGHT_GAP + provider_group_width;
    }

    // Narrow widths give way in order: provider names go first (icons and dots stay), then the
    // change text truncates.
    let mut excess = (left_width + CLUSTER_GAP + right_width - width).max(0.0);
    let mut show_provider_names = true;
    let mut provider_group_width = provider_group_width;
    if excess > 0.5 && !providers.is_empty() {
        show_provider_names = false;
        provider_group_width = (provider_group_width - provider_name_gaps).max(0.0);
        excess = (excess - provider_name_gaps).max(0.0);
    }
    let mut change_cap = None;
    if excess > 0.5 && change_text_width > 0.0 {
        let budget = (change_text_width - excess).max(0.0);
        excess -= change_text_width - budget;
        change_cap = Some(budget);
    }
    let _ = excess;

    let bar = egui::Panel::bottom("status_bar")
        .frame(frame)
        .show_separator_line(false)
        .show(ui, |ui| {
            background::paint_bar(ui, ui.max_rect() + frame.inner_margin);
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                match &view {
                    Some(view) => {
                        if repo_chip(ui, view, change_cap) {
                            clicked = Click::Git;
                        }
                    }
                    None => {
                        small_label(ui, t.bar_no_directory, theme::text_muted());
                    }
                }
                if let Some(pending) = &pending {
                    ui.add_space(LEFT_GAP);
                    small_label(ui, pending.as_str(), theme::text_muted());
                }
                if let Some(warning) = &warning {
                    ui.add_space(LEFT_GAP);
                    small_label(ui, warning.as_str(), theme::text_muted());
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if support_button(ui, t.menu_support) {
                        clicked = Click::Support;
                    }
                    if app.config.show_fps {
                        ui.add_space(RIGHT_GAP);
                        // A fixed-width slot so the number never shifts anything.
                        ui.allocate_ui_with_layout(
                            egui::vec2(FPS_SLOT_WIDTH, ui.spacing().interact_size.y),
                            Layout::right_to_left(Align::Center),
                            |ui| {
                                ui.set_min_width(FPS_SLOT_WIDTH);
                                ui.label(
                                    RichText::new(app.fps.label())
                                        .small()
                                        .color(theme::text_muted()),
                                )
                                .on_hover_text(t.bar_fps_tip);
                            },
                        );
                    }
                    if let Some((version, restart)) = &update {
                        ui.add_space(RIGHT_GAP);
                        if update_badge(ui, version, *restart) {
                            clicked = Click::Update;
                        }
                    }
                    if !providers.is_empty() {
                        ui.add_space(RIGHT_GAP);
                        let row_h = ui.spacing().interact_size.y;
                        ui.allocate_ui_with_layout(
                            egui::vec2(provider_group_width, row_h),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                if providers_with(ui, &providers, show_provider_names) {
                                    clicked = Click::Status;
                                }
                            },
                        );
                    }
                });
            });
        });
    let kind = crate::ui::effects::Kind::StatusBar;
    crate::ui::effects::mark(ui, kind, bar.response.rect, 0, false);
    clicked
}

/// GitHub's mark, opening the Support Xade Code modal.
fn support_button(ui: &mut egui::Ui, label: &str) -> bool {
    let Some(mark) = crate::chat::conversation::github_mark(ui.ctx()) else {
        return false;
    };
    let image = egui::Image::new(&mark)
        .fit_to_exact_size(egui::Vec2::splat(GITHUB_SIZE))
        .tint(theme::text_muted())
        .alt_text(label)
        .sense(egui::Sense::click());
    ui.add(image)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label)
        .clicked()
}

/// Clickable update pill in the right cluster.
fn update_badge(ui: &mut egui::Ui, version: &str, restart: bool) -> bool {
    let t = &crate::i18n::t().windows;
    let label = if restart {
        (t.bar_update_restart)(version)
    } else {
        (t.bar_update_available)(version)
    };
    // The bar is thinner than a standard button.
    ui.spacing_mut().button_padding.y = 1.0;
    let btn = egui::Button::new(RichText::new(&label).small().color(theme::text()))
        .fill(theme::button_fill())
        .stroke(egui::Stroke::new(1.0, theme::border_strong()))
        .corner_radius(controls::BADGE_RADIUS);
    ui.add(btn)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text((t.bar_update_tip)(version))
        .clicked()
}

/// One available provider in the status bar: its visible display name, its hover tooltip
/// (which alone may carry the account label), and its health dot color.
struct ProviderView {
    id: xade_core::ProviderId,
    name: String,
    tip: String,
    health: egui::Color32,
}

fn provider_health(app: &App, id: xade_core::ProviderId) -> egui::Color32 {
    if app.home.pending.contains(&id) {
        return theme::indicator_warn();
    }
    match app.home.preflight.get(&id) {
        Some(Err(xade_core::ProviderError::NotLoggedIn)) => theme::indicator_warn(),
        Some(Err(_)) => theme::indicator_danger(),
        _ => theme::indicator_ok(),
    }
}

fn provider_views(app: &App) -> Vec<ProviderView> {
    let t = &crate::i18n::t().windows;
    app.providers
        .iter()
        .filter(|p| app.available(p.id()))
        .map(|p| {
            let name = p.display_name().to_string();
            let tip = match p.account_label() {
                Some(label) => format!("{}\n{} ({label})", t.bar_provider_status, name),
                None => t.bar_provider_status.to_string(),
            };
            ProviderView {
                id: p.id(),
                name,
                tip,
                health: provider_health(app, p.id()),
            }
        })
        .collect()
}

fn dot_font(ui: &egui::Ui) -> egui::FontId {
    let mut font = egui::TextStyle::Body.resolve(ui.style());
    font.size = 8.0;
    font
}

fn dot_width(ui: &egui::Ui) -> f32 {
    ui.painter()
        .layout_no_wrap("\u{25CF}".into(), dot_font(ui), theme::text())
        .size()
        .x
}

fn small_width(ui: &egui::Ui, text: &str) -> f32 {
    ui.painter()
        .layout_no_wrap(
            text.to_owned(),
            egui::TextStyle::Small.resolve(ui.style()),
            theme::text(),
        )
        .size()
        .x
}

fn small_label(ui: &mut egui::Ui, text: impl Into<String>, color: egui::Color32) -> egui::Response {
    ui.add(egui::Label::new(RichText::new(text.into()).small().color(color)).selectable(false))
}

fn truncated_small_label(
    ui: &mut egui::Ui,
    text: &str,
    color: egui::Color32,
    max_width: f32,
    row_h: f32,
) {
    ui.allocate_ui_with_layout(
        egui::vec2(max_width, row_h),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.add(
                egui::Label::new(RichText::new(text).small().color(color))
                    .truncate()
                    .selectable(false),
            );
        },
    );
}

fn dot_label(ui: &mut egui::Ui, color: egui::Color32) {
    ui.add(egui::Label::new(RichText::new("\u{25CF}").size(8.0).color(color)).selectable(false));
}

fn hairline(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(1.0, 12.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme::border());
}

struct RepoView {
    name: String,
    detail: RepoDetail,
}

enum RepoDetail {
    Unknown,
    NotRepo,
    Missing,
    Repo {
        head: String,
        upstream: Option<(u32, u32)>,
        changes: String,
    },
}

fn repo_view(app: &App, t: &crate::i18n::windows::Strings) -> Option<RepoView> {
    let dir = app.active_dir()?;
    let name = dir.file_name().map_or_else(
        || dir.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let detail = match app.git.get(&dir) {
        None => RepoDetail::Unknown,
        Some(GitState::NotARepo | GitState::TimedOut) => RepoDetail::NotRepo,
        Some(GitState::GitMissing) => RepoDetail::Missing,
        Some(GitState::Repo {
            branch,
            detached_sha,
            has_upstream,
            ahead,
            behind,
            staged,
            modified,
            untracked,
            ..
        }) => {
            let head = match (branch, detached_sha) {
                (Some(b), _) => b.clone(),
                (None, Some(sha)) => (t.bar_git_detached)(sha),
                (None, None) => t.bar_git_unknown.into(),
            };
            let upstream = (*has_upstream).then_some((*ahead, *behind));
            let changes = [
                (*staged, t.bar_git_staged),
                (*modified, t.bar_git_modified),
                (*untracked, t.bar_git_untracked),
            ]
            .iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, l)| format!("{n} {l}"))
            .collect::<Vec<_>>()
            .join("  ");
            RepoDetail::Repo {
                head,
                upstream,
                changes,
            }
        }
    };
    Some(RepoView { name, detail })
}

/// Width of the repository chip before its change summary.
fn chip_prefix_width(ui: &egui::Ui, view: &RepoView, t: &crate::i18n::windows::Strings) -> f32 {
    let pad = 2.0 * CHIP_PAD_X;
    match &view.detail {
        RepoDetail::Unknown => pad + small_width(ui, &view.name),
        RepoDetail::NotRepo | RepoDetail::Missing => {
            let detail = match &view.detail {
                RepoDetail::NotRepo => t.bar_not_a_repo,
                _ => t.bar_git_missing,
            };
            pad + small_width(ui, &view.name) + CHIP_GAP + 1.0 + CHIP_GAP + small_width(ui, detail)
        }
        RepoDetail::Repo { head, upstream, .. } => {
            let mut parts = vec![
                small_width(ui, &view.name),
                1.0,
                small_width(ui, &(t.bar_git_head)(head)),
            ];
            if let Some((ahead, behind)) = upstream {
                parts.push(small_width(ui, &format!("\u{2191}{ahead}")));
                parts.push(small_width(ui, &format!("\u{2193}{behind}")));
            }
            parts.push(1.0);
            pad + parts.iter().sum::<f32>() + CHIP_GAP * parts.len() as f32
        }
    }
}

/// Width of the change summary's text, not counting the warn dot.
fn chip_change_text_width(ui: &egui::Ui, view: &RepoView) -> f32 {
    let t = &crate::i18n::t().windows;
    match &view.detail {
        RepoDetail::Repo { changes, .. } if changes.is_empty() => small_width(ui, t.bar_git_clean),
        RepoDetail::Repo { changes, .. } => small_width(ui, changes),
        _ => 0.0,
    }
}

/// The repository chip: workspace name, branch, upstream and change summary; clicking it opens
/// the Git window, the same target as the git section always had.
fn repo_chip(ui: &mut egui::Ui, view: &RepoView, change_cap: Option<f32>) -> bool {
    let t = &crate::i18n::t().windows;
    let clickable = matches!(view.detail, RepoDetail::Repo { .. });
    let mut prepared = egui::Frame::new()
        .corner_radius(egui::CornerRadius::same(theme::CHIP_RADIUS))
        .inner_margin(egui::Margin::symmetric(8, 1))
        .begin(ui);
    prepared.content_ui.spacing_mut().item_spacing.x = 0.0;
    let row_h = prepared.content_ui.spacing().interact_size.y;
    let mut missing_clicked = false;
    prepared.content_ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        small_label(ui, view.name.as_str(), theme::text());
        match &view.detail {
            RepoDetail::Unknown => {}
            RepoDetail::NotRepo => {
                ui.add_space(CHIP_GAP);
                hairline(ui);
                ui.add_space(CHIP_GAP);
                small_label(ui, t.bar_not_a_repo, theme::text_muted());
            }
            RepoDetail::Missing => {
                ui.add_space(CHIP_GAP);
                hairline(ui);
                ui.add_space(CHIP_GAP);
                let hint = RichText::new(t.bar_git_missing)
                    .small()
                    .color(theme::warn());
                let resp = ui
                    .add(
                        egui::Label::new(hint)
                            .selectable(false)
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text((t.bar_git_missing_tip)(GIT_DOWNLOAD_URL));
                if resp.clicked() {
                    missing_clicked = true;
                }
            }
            RepoDetail::Repo {
                head,
                upstream,
                changes,
            } => {
                ui.add_space(CHIP_GAP);
                hairline(ui);
                ui.add_space(CHIP_GAP);
                small_label(ui, (t.bar_git_head)(head), theme::text_muted());
                if let Some((ahead, behind)) = upstream {
                    let up_color = if *ahead > 0 {
                        theme::warn()
                    } else {
                        theme::text_muted()
                    };
                    let down_color = if *behind > 0 {
                        theme::warn()
                    } else {
                        theme::text_muted()
                    };
                    ui.add_space(CHIP_GAP);
                    small_label(ui, format!("\u{2191}{ahead}"), up_color);
                    ui.add_space(CHIP_GAP);
                    small_label(ui, format!("\u{2193}{behind}"), down_color);
                }
                ui.add_space(CHIP_GAP);
                hairline(ui);
                ui.add_space(CHIP_GAP);
                if changes.is_empty() {
                    match change_cap {
                        Some(cap) if cap > 0.0 => {
                            truncated_small_label(
                                ui,
                                t.bar_git_clean,
                                theme::text_muted(),
                                cap,
                                row_h,
                            );
                        }
                        Some(_) => {}
                        None => {
                            small_label(ui, t.bar_git_clean, theme::text_muted());
                        }
                    }
                } else {
                    dot_label(ui, theme::indicator_warn());
                    ui.add_space(DOT_GAP);
                    match change_cap {
                        Some(cap) if cap > 0.0 => {
                            truncated_small_label(ui, changes, theme::warn(), cap, row_h);
                        }
                        Some(_) => {}
                        None => {
                            small_label(ui, changes.as_str(), theme::warn());
                        }
                    }
                }
            }
        }
    });
    let rect = prepared.allocate_space(ui).rect;
    let resp = clickable.then(|| {
        ui.interact(
            rect,
            egui::Id::unique("status_git_section"),
            egui::Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(t.bar_review_changes)
    });
    if resp.as_ref().is_some_and(|r| r.hovered()) {
        prepared.frame.fill = theme::active_fill();
    }
    prepared.paint(ui);
    if missing_clicked {
        ui.ctx().open_url(egui::OpenUrl::new_tab(GIT_DOWNLOAD_URL));
    }
    resp.is_some_and(|r| r.clicked())
}

/// Monochrome provider icon + display name, with a health dot on the icon's corner.
fn providers_with(ui: &mut egui::Ui, views: &[ProviderView], show_names: bool) -> bool {
    if views.is_empty() {
        return false;
    }
    let row_h = ui.spacing().interact_size.y;
    let font = egui::TextStyle::Small.resolve(ui.style());
    let mut clicked = false;
    ui.spacing_mut().item_spacing.x = 0.0;
    for (i, view) in views.iter().enumerate() {
        if i > 0 {
            ui.add_space(PROVIDER_GAP);
        }
        let name_w = if show_names {
            small_width(ui, &view.name)
        } else {
            0.0
        };
        let width = PROVIDER_ICON
            + if show_names {
                PROVIDER_NAME_GAP + name_w
            } else {
                0.0
            };
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, row_h), egui::Sense::click());
        let color = if resp.hovered() {
            theme::text()
        } else {
            theme::text_muted()
        };
        if ui.is_rect_visible(rect) {
            let icon_rect = egui::Rect::from_center_size(
                egui::pos2(rect.left() + PROVIDER_ICON / 2.0, rect.center().y),
                egui::Vec2::splat(PROVIDER_ICON),
            );
            let painter = ui.painter();
            if let Some(tex) = crate::chat::conversation::company_symbol_mono(ui.ctx(), view.id) {
                painter.image(
                    tex.id(),
                    icon_rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    color,
                );
            }
            let corner = icon_rect.right_bottom();
            painter.circle_filled(corner, 3.0, theme::bg_status());
            painter.circle_filled(corner, 2.5, view.health);
            if show_names {
                let galley = painter.layout_no_wrap(view.name.clone(), font.clone(), color);
                let pos = egui::pos2(
                    icon_rect.right() + PROVIDER_NAME_GAP,
                    rect.center().y - galley.size().y / 2.0,
                );
                painter.galley(pos, galley, color);
            }
        }
        if resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(view.tip.clone())
            .clicked()
        {
            clicked = true;
        }
    }
    clicked
}

#[cfg(test)]
fn providers(app: &App, ui: &mut egui::Ui) -> bool {
    let views = provider_views(app);
    providers_with(ui, &views, true)
}

/// A provider that reports a fixed account label, for tests.
#[cfg(test)]
pub(crate) struct LabelledProvider(pub &'static str);

#[cfg(test)]
impl xade_core::AgentProvider for LabelledProvider {
    fn id(&self) -> xade_core::ProviderId {
        xade_core::ProviderId::Claude
    }
    fn display_name(&self) -> &'static str {
        "Claude"
    }
    fn models(&self) -> Vec<xade_core::ModelOption> {
        Vec::new()
    }
    fn default_model(&self) -> String {
        String::new()
    }
    fn effort_levels(&self) -> Vec<xade_core::Effort> {
        Vec::new()
    }
    fn preflight(&self) -> Result<(), xade_core::ProviderError> {
        Ok(())
    }
    fn account_label(&self) -> Option<String> {
        Some(self.0.into())
    }
    fn spawn(
        &self,
        _cfg: xade_core::SpawnConfig,
    ) -> Result<xade_core::SessionHandle, xade_core::ProviderError> {
        Err(xade_core::ProviderError::NotInstalled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xade_runtime::git::parse_porcelain_v2;

    /// `(text, rect)` of everything the bar draws for `porcelain` in a directory named `name`.
    fn bar(porcelain: &str, name: &str, width: f32) -> Vec<(String, egui::Rect)> {
        bar_with(porcelain, name, width, None, false)
    }

    /// As `bar`, optionally with a warning and a provider labelled `a-long-account-label`.
    fn bar_with(
        porcelain: &str,
        name: &str,
        width: f32,
        warning: Option<&str>,
        provider: bool,
    ) -> Vec<(String, egui::Rect)> {
        bar_state(
            parse_porcelain_v2(porcelain),
            name,
            width,
            warning,
            provider,
        )
    }

    /// As `bar_with`, for a given git state.
    #[allow(clippy::unwrap_used)]
    fn bar_state(
        state: xade_runtime::GitState,
        name: &str,
        width: f32,
        warning: Option<&str>,
        provider: bool,
    ) -> Vec<(String, egui::Rect)> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("xade-bar-{}", uuid::Uuid::new_v4()));
        let root = dir.join(name);
        std::fs::create_dir_all(&root).unwrap();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        app.home.workspaces.push(xade_core::Workspace {
            id: xade_core::WorkspaceId::new(),
            root_path: root.clone(),
            display_name: name.into(),
            last_opened_at: time::OffsetDateTime::now_utc(),
            is_open: true,
        });
        app.git.insert(root, state);
        if provider {
            app.providers = vec![std::sync::Arc::new(LabelledProvider(
                "a-long-account-label",
            ))];
        }
        if let Some(w) = warning {
            app.warn(w);
        }
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 760.0),
            )),
            ..Default::default()
        };
        let run = || {
            let mut out = ctx.run_ui(input(), |ui| {
                show(&app, ui);
            });
            out.textures_delta.clear();
            out
        };
        run();
        let out = run();
        let _ = std::fs::remove_dir_all(&dir);
        fn walk(s: &egui::Shape, v: &mut Vec<(String, egui::Rect)>) {
            match s {
                egui::Shape::Text(t) => v.push((
                    t.galley.text().to_string(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                egui::Shape::Vec(l) => l.iter().for_each(|s| walk(s, v)),
                _ => {}
            }
        }
        let mut v = Vec::new();
        out.shapes.iter().for_each(|c| walk(&c.shape, &mut v));
        v
    }

    #[test]
    fn a_missing_git_shows_a_friendly_hint_instead_of_a_repo_state() {
        let texts = bar_state(
            xade_runtime::GitState::GitMissing,
            "w",
            crate::MIN_WINDOW_SIZE[0],
            None,
            false,
        );
        assert!(
            texts
                .iter()
                .any(|(t, _)| t.starts_with("Git is not installed")),
            "{texts:?}"
        );
        assert!(!texts.iter().any(|(t, _)| t.starts_with("git: ")));
    }

    /// The branch (or detached head) and the change counts both show, branch first, whatever
    /// the repo state and however long the directory name.
    #[test]
    fn branch_shows_next_to_the_change_counts() {
        const OID: &str = "# branch.oid 0123456789abcdef0123456789abcdef01234567\n";
        let t = &crate::i18n::t().windows;
        let branch = |head: &str| (t.bar_git_head)(head);
        let cases = [
            (
                "# branch.oid (initial)\n# branch.head main\n? a\n? b\n? c\n".to_string(),
                branch("main"),
            ),
            (
                format!("{OID}# branch.head feat/x\n# branch.upstream origin/feat/x\n# branch.ab +1 -0\n? a\n? b\n? c\n"),
                branch("feat/x"),
            ),
            (
                format!("{OID}# branch.head (detached)\n? a\n? b\n? c\n"),
                branch(&(t.bar_git_detached)("0123456")),
            ),
        ];
        let long = "a-rather-long-workspace-directory-name-for-a-checkout";
        for (porcelain, head) in cases {
            for name in ["w", long] {
                let texts = bar(&porcelain, name, crate::MIN_WINDOW_SIZE[0]);
                let at = |needle: &str| texts.iter().find(|(t, _)| t == needle).map(|(_, r)| *r);
                let (h, c) = (at(&head), at("3 untracked"));
                assert!(
                    h.is_some() && c.is_some(),
                    "{head:?} / counts missing: {texts:?}"
                );
                assert!(h.unwrap().max.x <= c.unwrap().min.x, "branch after counts");
                assert!(
                    c.unwrap().max.x <= crate::MIN_WINDOW_SIZE[0],
                    "counts clipped"
                );
            }
        }
    }

    #[test]
    fn fps_label_shows_measured_rate_when_animating_and_capacity_when_idle() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut m = FpsMeter::new();
        assert_eq!(m.label(), "");
        m.frame_start(t0);
        m.frame_end(t0 + ms(2));
        // First frame has no previous one: capacity from a 2 ms frame.
        assert_eq!(m.label(), "~500 fps");
        // Frames 10 ms apart: the number is held for 500 ms, then shows the measured 100 fps.
        let frame = |m: &mut FpsMeter, at: u64| {
            m.frame_start(t0 + ms(at));
            m.frame_end(t0 + ms(at + 2));
        };
        for at in (1000..=1100).step_by(10) {
            frame(&mut m, at);
        }
        assert_eq!(m.label(), "~500 fps", "held within the refresh interval");
        for at in (1110..=1600).step_by(10) {
            frame(&mut m, at);
        }
        assert_eq!(m.label(), "100 fps");
        // A long pause means idle again.
        frame(&mut m, 5000);
        assert!(m.label().starts_with('~'), "{}", m.label());
    }

    #[test]
    fn a_brief_wakeup_while_idle_does_not_read_as_a_frame_rate() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut m = FpsMeter::new();
        m.frame_start(t0);
        m.frame_end(t0 + ms(2));
        // Two wakeups 1 ms apart after a pause, past the refresh interval.
        m.frame_start(t0 + ms(1000));
        m.frame_end(t0 + ms(1001));
        m.frame_start(t0 + ms(1002));
        m.frame_end(t0 + ms(1003));
        assert!(
            m.label().starts_with('~'),
            "capacity, not 999+: {}",
            m.label()
        );
    }

    #[test]
    fn fps_text_caps_at_999_plus() {
        assert_eq!(fps_text(999.4), "999");
        assert_eq!(fps_text(1000.0), "999+");
        assert_eq!(fps_text(50_000.0), "999+");
    }

    #[test]
    fn widest_fps_label_fits_its_slot() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut w = 0.0;
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let g = ui.painter().layout_no_wrap(
                "~999+ fps".into(),
                egui::TextStyle::Small.resolve(ui.style()),
                egui::Color32::WHITE,
            );
            w = g.size().x;
        });
        out.drop_without_applying_deltas();
        assert!(w <= FPS_SLOT_WIDTH, "{w} > {FPS_SLOT_WIDTH}");
    }

    #[test]
    fn the_provider_icon_and_name_sit_in_the_right_cluster() {
        let w = crate::MIN_WINDOW_SIZE[0];
        let texts = bar_with("# branch.oid x\n# branch.head main\n", "w", w, None, true);
        let (_, name) = texts
            .iter()
            .find(|(t, _)| t == "Claude")
            .expect("provider name drawn");
        assert!(name.min.x > w / 2.0, "{name:?}");
        assert!(name.max.x <= w - 12.0, "{name:?}");
        assert!(
            !texts
                .iter()
                .any(|(t, _)| t.contains("a-long-account-label")),
            "account label leaked into bar text: {texts:?}"
        );
    }

    /// The provider names and dot colours the bar draws, with `agy` as Antigravity's preflight.
    #[allow(clippy::unwrap_used)]
    fn provider_bar(
        agy: Option<Result<(), xade_core::ProviderError>>,
    ) -> (Vec<String>, Vec<egui::Color32>) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("xade-bar-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        app.providers
            .push(std::sync::Arc::new(crate::app::StubProvider::antigravity()));
        if let Some(r) = agy {
            app.home
                .preflight
                .insert(xade_core::ProviderId::Antigravity, r);
        }
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            providers(&app, ui);
        });
        out.textures_delta.clear();
        let _ = std::fs::remove_dir_all(&dir);
        let (mut names, mut dots) = (Vec::new(), Vec::new());
        fn walk(s: &egui::Shape, n: &mut Vec<String>, d: &mut Vec<egui::Color32>) {
            match s {
                egui::Shape::Text(t) => n.push(t.galley.text().to_string()),
                egui::Shape::Circle(c) if (c.radius - 2.5).abs() < 0.01 => d.push(c.fill),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, n, d)),
                _ => {}
            }
        }
        out.shapes
            .iter()
            .for_each(|c| walk(&c.shape, &mut names, &mut dots));
        (names, dots)
    }

    #[test]
    fn only_available_providers_show_a_green_dot() {
        use xade_core::ProviderError;
        let (names, dots) = provider_bar(None);
        assert_eq!(names, vec!["Claude", "Antigravity"]);
        assert_eq!(dots, vec![theme::indicator_ok(), theme::indicator_ok()]);
        for err in [ProviderError::NotLoggedIn, ProviderError::NotInstalled] {
            let (names, dots) = provider_bar(Some(Err(err)));
            assert_eq!(names, vec!["Claude"], "only available providers show");
            assert_eq!(dots, vec![theme::indicator_ok()]);
        }
    }

    #[test]
    fn provider_label_git_info_and_warning_do_not_overlap() {
        let w = crate::MIN_WINDOW_SIZE[0];
        let long = "a-rather-long-workspace-directory-name-for-a-checkout";
        let porcelain = "# branch.oid x\n# branch.head feat/some-branch\n? a\n? b\n";
        let texts = bar_with(
            porcelain,
            long,
            w,
            Some("settings.json: invalid value on line 12"),
            true,
        );
        let provider = texts
            .iter()
            .find(|(t, _)| t == "Claude")
            .expect("provider name drawn");
        assert!(
            !texts
                .iter()
                .any(|(t, _)| t.contains("a-long-account-label")),
            "account label leaked into bar text: {texts:?}"
        );
        let t = &crate::i18n::t().windows;
        let branch = (t.bar_git_head)("feat/some-branch");
        let mut rects: Vec<_> = texts.iter().filter(|(t, _)| !t.trim().is_empty()).collect();
        assert!(rects.iter().any(|(t, _)| t.contains("settings.json")));
        assert!(rects.iter().any(|(t, _)| *t == branch));
        rects.sort_by(|a, b| a.1.min.x.total_cmp(&b.1.min.x));
        assert_eq!(rects[0].0, long, "workspace name leads the chip");
        for pair in rects.windows(2) {
            assert!(
                pair[0].1.max.x <= pair[1].1.min.x + 0.5,
                "{:?} overlaps {:?}",
                pair[0],
                pair[1]
            );
        }
        let at = |what: &dyn Fn(&str) -> bool| rects.iter().position(|(t, _)| what(t)).unwrap();
        let (name, git) = (at(&|t| t == long), at(&|t| *t == branch));
        assert!(name < git, "the branch follows the workspace name");
        let provider_at = at(&|t| t == "Claude");
        assert!(git < provider_at, "providers sit in the right cluster");
        let last = rects.last().unwrap();
        assert!(last.1.max.x <= w, "{last:?}");
        assert!(provider.1.min.x > w / 2.0, "{provider:?}");
    }

    #[test]
    fn narrow_bar_drops_provider_names_before_truncating_the_change_text() {
        let long = "a-rather-long-workspace-directory-name-for-a-checkout";
        let porcelain = "# branch.oid x\n# branch.head feat/some-branch\n? a\n? b\n";
        let wide = bar_with(porcelain, long, crate::MIN_WINDOW_SIZE[0], None, true);
        let wide_change = wide
            .iter()
            .find(|(t, _)| t == "2 untracked")
            .expect("change label drawn");
        let texts = bar_with(porcelain, long, 630.0, None, true);
        assert!(
            !texts.iter().any(|(t, _)| t.starts_with("Claude")),
            "provider names should drop before the change text: {texts:?}"
        );
        let change = texts
            .iter()
            .find(|(t, _)| t == "2 untracked")
            .expect("change text still shown with provider names dropped");
        assert!(
            (change.1.width() - wide_change.1.width()).abs() < 0.5,
            "change text truncated before provider names dropped: {change:?} vs {wide_change:?}"
        );
        let narrower = bar_with(porcelain, long, 600.0, None, true);
        assert!(!narrower.iter().any(|(t, _)| t.starts_with("Claude")));
        let change = narrower
            .iter()
            .find(|(t, _)| t == "2 untracked")
            .expect("truncated change label drawn");
        assert!(
            change.1.width() < wide_change.1.width(),
            "change text should truncate after names are gone: {change:?} vs {wide_change:?}"
        );
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn update_badge_sits_in_the_right_cluster_without_overlap() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("xade-bar-upd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        app.config.show_fps = true;
        let t0 = Instant::now();
        app.fps.frame_start(t0);
        app.fps.frame_end(t0 + Duration::from_millis(2));
        app.update_status = Some(update::UpdateStatus::Available(update::ReleaseInfo {
            version: "0.11.0".into(),
            notes: Vec::new(),
            url: update::INSTALL_URL.into(),
        }));
        let w = crate::MIN_WINDOW_SIZE[0];
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(w, 760.0),
            )),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input(), |ui| {
            show(&app, ui);
        });
        out.textures_delta.clear();
        let mut out = ctx.run_ui(input(), |ui| {
            show(&app, ui);
        });
        out.textures_delta.clear();
        let _ = std::fs::remove_dir_all(&dir);
        fn walk(s: &egui::Shape, v: &mut Vec<(String, egui::Rect)>) {
            match s {
                egui::Shape::Text(t) => v.push((
                    t.galley.text().to_string(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                egui::Shape::Vec(l) => l.iter().for_each(|s| walk(s, v)),
                _ => {}
            }
        }
        let mut texts = Vec::new();
        out.shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
        let (_, badge) = texts
            .iter()
            .find(|(t, _)| t.contains("Update available: v0.11.0"))
            .expect("update badge drawn");
        assert!(
            badge.min.x > w / 2.0,
            "badge should sit on the right: {badge:?}"
        );
        let (_, fps) = texts
            .iter()
            .find(|(t, _)| t.ends_with("fps"))
            .expect("fps meter drawn");
        assert!(badge.max.x <= fps.min.x + 0.5, "{badge:?} overlaps {fps:?}");
        assert!(fps.max.x <= w - 12.0, "{fps:?}");
    }
}
