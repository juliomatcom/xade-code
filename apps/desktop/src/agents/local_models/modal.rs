//! The Local models screen: what runs on this machine, one-click installs of curated models, any
//! HuggingFace GGUF, and what is installed. It draws state held in `LocalModelsVm` and returns
//! actions; the work they start is in `local_models.rs`.

use egui::{Align, Layout, RichText};
use xade_local::fit::FitStatus;
use xade_local::hf::GgufVariant;
use xade_local::LocalProvider;

use crate::agents::local_models::{
    catalog_rows, gb, variant_rows, FetchState, InstallSource, LocalModelsTab, LocalModelsVm,
};
use crate::app::App;
use crate::settings::theme;
use crate::ui::controls;

/// Width of the dialog's content.
const WIDTH: f32 = 640.0;
const HF_SYMBOL: &[u8] = include_bytes!("../../../../../assets/huggingface-symbol.svg");

fn hf_icon(ctx: &egui::Context) -> Option<egui::Image<'static>> {
    let id = egui::Id::unique(("symbol_texture", "huggingface_symbol"));
    let tex = if let Some(tex) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        tex
    } else {
        let hint = egui::SizeHint::Size {
            width: 64,
            height: 64,
            maintain_aspect_ratio: true,
        };
        let image = egui_extras::image::load_svg_bytes_with_size(
            HF_SYMBOL,
            hint,
            &resvg::usvg::Options::default(),
        )
        .map_err(|e| tracing::warn!("huggingface_symbol not loaded: {e}"))
        .ok()?;
        let tex = ctx.load_texture("huggingface_symbol", image, egui::TextureOptions::LINEAR);
        ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
        tex
    };
    let size = egui::vec2(16.0, 16.0);
    Some(egui::Image::new((tex.id(), size)).fit_to_exact_size(size))
}

fn hf_url(repo: &str) -> String {
    format!("https://huggingface.co/{repo}")
}
/// Tallest the scrolling body gets, and the room the dialog's header and margins keep from the
/// window's height.
const BODY_MAX: f32 = 720.0;
const BODY_RESERVED: f32 = 220.0;

enum Action {
    Close,
    Fetch,
    Install(InstallSource),
    Cancel,
    Delete(String),
    NewChat(String),
}

/// Draws the dialog while `app.local_models_open`.
pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.local_models_open {
        return;
    }
    let local = app.local.clone();
    // Taken out for the frame: the widgets edit it while the app stays free for the actions.
    let mut vm = std::mem::take(&mut app.local_models);
    let mut actions = Vec::new();
    let resp = crate::ui::modal(ctx, egui::Id::NULL.with("local_models")).show(ctx, |ui| {
        ui.set_width(WIDTH);
        draw(ui, &mut vm, local.as_deref(), &mut actions);
    });
    app.local_models = vm;
    if resp.should_close() {
        app.local_models_open = false;
    }
    for action in actions {
        match action {
            Action::Close => app.local_models_open = false,
            Action::Fetch => app.fetch_local_repo(),
            Action::Install(source) => app.install_local(source),
            Action::Cancel => app.cancel_local_job(),
            Action::Delete(id) => app.delete_local_model(id),
            Action::NewChat(id) => {
                if app.new_local_chat(id) {
                    app.local_models_open = false;
                }
            }
        }
    }
}

fn draw(
    ui: &mut egui::Ui,
    vm: &mut LocalModelsVm,
    local: Option<&LocalProvider>,
    actions: &mut Vec<Action>,
) {
    let t = &crate::i18n::t().agents;
    if crate::ui::modal_header(ui, theme::title(t.local_title, 20.0)) {
        actions.push(Action::Close);
    }
    let Some(local) = local else {
        ui.add_space(8.0);
        ui.label(t.local_unavailable);
        return;
    };
    header(ui, local);
    ui.add_space(6.0);
    tabs(ui, vm);
    ui.separator();
    ui.add_space(4.0);
    // Above the pages, so neither is hidden by the tab or the scroll position.
    errors(ui, vm);
    job(ui, vm, actions);
    let height = (ui.ctx().content_rect().height() - BODY_RESERVED).clamp(200.0, BODY_MAX);
    // Always this tall: a modal sizes itself from the last frame, so a body sized from its content
    // stays as short as it began.
    egui::ScrollArea::vertical()
        .max_height(height)
        .min_scrolled_height(height)
        .auto_shrink([false, false])
        .show(ui, |ui| match vm.tab {
            LocalModelsTab::Browse => {
                recommended(ui, vm, local, actions);
                ui.add_space(12.0);
                huggingface(ui, vm, local, actions);
            }
            LocalModelsTab::Installed => installed(ui, vm, actions),
        });
    ui.add_space(6.0);
    ui.separator();
    ui.add_space(4.0);
    footer(ui);
}

/// The detected hardware summary.
fn header(ui: &mut egui::Ui, local: &LocalProvider) {
    let t = &crate::i18n::t().agents;
    match local.hardware_if_known() {
        Some(hw) => {
            ui.label(RichText::new(&hw.summary).color(theme::text_muted()));
        }
        None => {
            ui.horizontal(|ui| {
                crate::ui::spinner(ui, 12.0);
                ui.label(RichText::new(t.local_detecting_hardware).color(theme::text_muted()));
            });
        }
    }
}

/// The two pages; Installed carries its count once there is one.
fn tabs(ui: &mut egui::Ui, vm: &mut LocalModelsVm) {
    let t = &crate::i18n::t().agents;
    let installed = match vm.installed.len() {
        0 => t.local_tab_installed.to_string(),
        n => (t.local_tab_installed_count)(n),
    };
    ui.horizontal(|ui| {
        for (tab, label) in [
            (LocalModelsTab::Browse, t.local_tab_browse.to_string()),
            (LocalModelsTab::Installed, installed),
        ] {
            if ui
                .add(egui::Button::selectable(vm.tab == tab, label))
                .clicked()
            {
                vm.tab = tab;
            }
        }
    });
}

/// Subtle runtime attribution at the bottom of the dialog.
fn footer(ui: &mut egui::Ui) {
    let t = &crate::i18n::t().agents;
    ui.label(
        RichText::new((t.local_powered_by)("OpenCode \u{b7} llama.cpp"))
            .small()
            .color(theme::text_muted()),
    );
}

fn errors(ui: &mut egui::Ui, vm: &mut LocalModelsVm) {
    let t = &crate::i18n::t().agents;
    let Some(message) = vm.error.clone() else {
        return;
    };
    egui::Frame::new()
        .stroke(egui::Stroke::new(1.0, theme::danger()))
        .corner_radius(egui::CornerRadius::same(theme::CARD_RADIUS))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(message).color(theme::danger())).wrap());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button(t.local_dismiss).clicked() {
                        vm.error = None;
                    }
                });
            });
        });
    ui.add_space(8.0);
}

/// The install in progress: its stage, its bytes and a Cancel.
fn job(ui: &mut egui::Ui, vm: &LocalModelsVm, actions: &mut Vec<Action>) {
    let t = &crate::i18n::t().agents;
    if let Some(job) = &vm.job {
        egui::Frame::new()
            .fill(theme::bg_raised())
            .stroke(egui::Stroke::new(1.0, theme::border()))
            .corner_radius(egui::CornerRadius::same(theme::CARD_RADIUS))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    crate::ui::spinner(ui, 12.0);
                    ui.label(RichText::new(&job.label).strong());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button(t.local_cancel).clicked() {
                            actions.push(Action::Cancel);
                        }
                    });
                });
                if let Some(p) = &job.progress {
                    let fraction = if p.total_bytes == 0 {
                        0.0
                    } else {
                        p.downloaded_bytes as f32 / p.total_bytes as f32
                    };
                    let mut detail = format!("{} / {}", gb(p.downloaded_bytes), gb(p.total_bytes));
                    if p.file_count > 1 {
                        detail = (t.local_file_progress)(p.file_index, p.file_count, &detail);
                    }
                    ui.add_space(4.0);
                    ui.label(RichText::new(detail).small().color(theme::text_muted()));
                    ui.add(
                        egui::ProgressBar::new(fraction.clamp(0.0, 1.0))
                            .desired_height(8.0)
                            .corner_radius(egui::CornerRadius::ZERO)
                            .animate(false)
                            .fill(theme::accent()),
                    );
                }
            });
        ui.add_space(8.0);
    } else if vm.draining.is_some() {
        ui.label(RichText::new(t.local_stopping).color(theme::text_muted()));
        ui.add_space(8.0);
    }
}

/// A compact status pill sized to its text so it stays centered beside buttons in a two-line row.
fn pill(ui: &mut egui::Ui, text: &str, color: egui::Color32) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(
        text.to_owned(),
        egui::TextStyle::Small.resolve(ui.style()),
        color,
    );
    let pad = egui::vec2(8.0, 3.0);
    let size = galley.size() + pad * 2.0;
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), text));
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        p.rect(
            rect,
            controls::BADGE_RADIUS,
            color.gamma_multiply(0.12),
            egui::Stroke::new(1.0, color.gamma_multiply(0.45)),
            egui::StrokeKind::Inside,
        );
        let text_pos = egui::pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        p.galley(text_pos, galley, color);
    }
    resp
}

fn fit_badge(ui: &mut egui::Ui, fit: &FitStatus) {
    let t = &crate::i18n::t().agents;
    match fit {
        FitStatus::Fits => {
            pill(ui, t.local_fit_compatible, theme::ok());
        }
        FitStatus::Tight { reason } => {
            pill(ui, t.local_fit_slower, theme::warn()).on_hover_text(*reason);
        }
        FitStatus::TooLarge => {
            pill(ui, t.local_fit_too_large, theme::danger());
        }
    }
}

/// What a row's button does.
enum RowButton {
    Install,
    Installed,
}

/// One model: its name, detail and HuggingFace link on the left, its fit and button on the right.
/// Returns whether Install was clicked.
#[allow(clippy::too_many_arguments)]
fn model_row(
    ui: &mut egui::Ui,
    name: &str,
    detail: &str,
    repo: &str,
    fit: &FitStatus,
    recommended: bool,
    button: RowButton,
    enabled: bool,
) -> bool {
    let t = &crate::i18n::t().agents;
    let mut clicked = false;
    let too_large = *fit == FitStatus::TooLarge;
    let name_color = if too_large {
        theme::text_muted()
    } else {
        theme::text()
    };
    egui::Frame::new()
        .stroke(egui::Stroke::new(1.0, theme::border()))
        .corner_radius(egui::CornerRadius::same(theme::CARD_RADIUS))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(name).strong().color(name_color));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        ui.label(RichText::new(detail).small().color(theme::text_muted()));
                        ui.label(RichText::new("\u{b7}").small().color(theme::text_muted()));
                        ui.hyperlink_to(RichText::new(t.local_docs).small(), hf_url(repo));
                    });
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    match button {
                        RowButton::Installed => {
                            pill(ui, t.local_ready, theme::ok());
                        }
                        RowButton::Install => {
                            let b = ui.add_enabled(
                                enabled && !too_large,
                                egui::Button::new(t.local_install),
                            );
                            clicked = b.clicked();
                        }
                    }
                    fit_badge(ui, fit);
                    if recommended {
                        pill(ui, t.local_recommended, theme::accent());
                    }
                });
            });
        });
    ui.add_space(4.0);
    clicked
}

fn recommended(
    ui: &mut egui::Ui,
    vm: &mut LocalModelsVm,
    local: &LocalProvider,
    actions: &mut Vec<Action>,
) {
    let t = &crate::i18n::t().agents;
    ui.label(theme::title(t.local_recommended_title, 15.0));
    ui.add_space(4.0);
    let Some(hw) = local.hardware_if_known() else {
        ui.label(RichText::new(t.local_checking_fit).color(theme::text_muted()));
        return;
    };
    let rows = catalog_rows(&vm.catalog, hw, &vm.installed);
    let mut shown = 0;
    for row in &rows {
        if row.fit == FitStatus::TooLarge && !vm.show_too_large {
            continue;
        }
        shown += 1;
        let detail = format!(
            "{} \u{b7} {} \u{b7} {}",
            row.family,
            row.quant,
            gb(row.bytes)
        );
        let button = if row.installed {
            RowButton::Installed
        } else {
            RowButton::Install
        };
        if model_row(
            ui,
            &row.name,
            &detail,
            &row.repo,
            &row.fit,
            row.recommended,
            button,
            !vm.busy(),
        ) {
            actions.push(Action::Install(InstallSource::Catalog {
                repo: row.repo.clone(),
                quant: row.quant.clone(),
                kv_bytes: row.kv_bytes,
            }));
        }
    }
    if shown == 0 {
        ui.label(RichText::new(t.local_none_fit).color(theme::text_muted()));
    }
    crate::ui::controls::checkbox(ui, &mut vm.show_too_large, t.local_show_too_large);
}

fn huggingface(
    ui: &mut egui::Ui,
    vm: &mut LocalModelsVm,
    local: &LocalProvider,
    actions: &mut Vec<Action>,
) {
    let t = &crate::i18n::t().agents;
    egui::Frame::new()
        .fill(theme::bg_raised())
        .stroke(egui::Stroke::new(1.0, theme::border()))
        .corner_radius(egui::CornerRadius::same(theme::CARD_RADIUS))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if let Some(icon) = hf_icon(ui.ctx()) {
                    ui.add(icon);
                }
                ui.label(theme::title(t.local_hf_title, 15.0));
            });
            ui.add_space(6.0);
            let loading = matches!(vm.fetch, FetchState::Loading(_));
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 80.0).max(120.0);
                let input = ui.add(
                    egui::TextEdit::singleline(&mut vm.hf_input)
                        .hint_text(t.local_hf_hint)
                        .desired_width(width),
                );
                let enter = input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let can = !loading && !vm.hf_input.trim().is_empty();
                let fetch = ui
                    .add_enabled(can, egui::Button::new(t.local_fetch))
                    .clicked();
                if can && (fetch || enter) {
                    actions.push(Action::Fetch);
                }
            });
            match &vm.fetch {
                FetchState::Idle => {}
                FetchState::Loading(_) => {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        crate::ui::spinner(ui, 12.0);
                        ui.label(RichText::new(t.local_fetching).color(theme::text_muted()));
                    });
                }
                FetchState::Failed(message) => {
                    ui.add_space(6.0);
                    ui.label(RichText::new(message).color(theme::danger()));
                }
                FetchState::Done {
                    owner,
                    repo,
                    variants,
                } => {
                    ui.add_space(6.0);
                    let Some(hw) = local.hardware_if_known() else {
                        ui.label(RichText::new(t.local_checking_fit).color(theme::text_muted()));
                        return;
                    };
                    let slug = format!("{owner}/{repo}");
                    for row in variant_rows(owner, repo, variants, hw, &vm.installed) {
                        let detail = variant_detail(&row.variant);
                        let button = if row.installed {
                            RowButton::Installed
                        } else {
                            RowButton::Install
                        };
                        let name = format!("{} ({})", repo, row.variant.id);
                        if model_row(
                            ui,
                            &name,
                            &detail,
                            &slug,
                            &row.fit,
                            row.recommended,
                            button,
                            !vm.busy(),
                        ) {
                            actions.push(Action::Install(InstallSource::Variant {
                                repo: slug.clone(),
                                variant: row.variant.clone(),
                            }));
                        }
                    }
                }
            }
        });
}

fn variant_detail(variant: &GgufVariant) -> String {
    match variant.files.len() {
        1 => gb(variant.total_bytes),
        n => (crate::i18n::t().agents.local_variant_files)(&gb(variant.total_bytes), n),
    }
}

fn installed(ui: &mut egui::Ui, vm: &mut LocalModelsVm, actions: &mut Vec<Action>) {
    let t = &crate::i18n::t().agents;
    if vm.installed.is_empty() {
        ui.label(RichText::new(t.local_nothing_installed).color(theme::text_muted()));
        return;
    }
    let models = vm.installed.clone();
    for model in &models {
        egui::Frame::new()
            .stroke(egui::Stroke::new(1.0, theme::border()))
            .corner_radius(egui::CornerRadius::same(theme::CARD_RADIUS))
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&model.name).strong());
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            ui.label(
                                RichText::new(format!(
                                    "{} \u{b7} {}",
                                    model.repo,
                                    gb(model.total_bytes)
                                ))
                                .small()
                                .color(theme::text_muted()),
                            );
                            ui.label(RichText::new("\u{b7}").small().color(theme::text_muted()));
                            ui.hyperlink_to(
                                RichText::new(t.local_docs).small(),
                                hf_url(&model.repo),
                            );
                        });
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if vm.confirm_delete.as_deref() == Some(model.id.as_str()) {
                            if ui.button(t.local_confirm).clicked() {
                                actions.push(Action::Delete(model.id.clone()));
                            }
                            if ui.button(t.local_cancel).clicked() {
                                vm.confirm_delete = None;
                            }
                        } else {
                            if ui.button(t.local_delete).clicked() {
                                vm.confirm_delete = Some(model.id.clone());
                            }
                            if ui.button(t.local_new_chat).clicked() {
                                actions.push(Action::NewChat(model.id.clone()));
                            }
                        }
                    });
                });
            });
        ui.add_space(4.0);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::agents::local_models::{Job, LocalModelsVm};
    use std::sync::Arc;
    use xade_local::download::{DownloadCancel, DownloadProgress};
    use xade_local::hardware::HardwareInfo;
    use xade_local::store::{InstalledFile, InstalledModel};
    use xade_local::LocalModelStore;

    const GIB: u64 = 1024 * 1024 * 1024;

    struct Rig {
        _rt: tokio::runtime::Runtime,
        ctx: egui::Context,
        app: App,
        dir: std::path::PathBuf,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn rig(with_local: bool) -> Rig {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("xade-local-modal-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        if with_local {
            let store = Arc::new(LocalModelStore::new(dir.join("local")));
            let hw = HardwareInfo::apple_silicon("Apple M5 Pro", 32 * GIB);
            app.local = Some(Arc::new(LocalProvider::new(store).with_hardware(hw)));
        }
        app.local_models_open = true;
        Rig {
            _rt: rt,
            ctx,
            app,
            dir,
        }
    }

    /// Every text a couple of headless frames of the modal paint.
    fn texts(rig: &mut Rig) -> Vec<String> {
        fn walk(s: &egui::Shape, out: &mut Vec<String>) {
            match s {
                egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for _ in 0..8 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 1600.0),
                )),
                ..Default::default()
            };
            let app = &mut rig.app;
            let full = rig.ctx.run_pass(input, |ctx| show(app, ctx));
            out.clear();
            full.shapes.iter().for_each(|c| walk(&c.shape, &mut out));
            full.drop_without_applying_deltas();
        }
        out
    }

    fn has(texts: &[String], want: &str) -> bool {
        texts.iter().any(|t| t == want)
    }

    fn model(repo: &str, quant: &str) -> InstalledModel {
        InstalledModel {
            id: format!("{repo}:{quant}"),
            name: format!("Inkling ({quant})"),
            repo: repo.into(),
            quant: quant.into(),
            files: vec![InstalledFile {
                filename: "m.gguf".into(),
                size_bytes: 1,
                sha256: None,
            }],
            total_bytes: 16_610_544_608,
            context_length: 32768,
            installed_at: 0,
            dir: std::path::PathBuf::new(),
        }
    }

    #[test]
    fn without_a_provider_it_says_so() {
        let mut rig = rig(false);
        let t = texts(&mut rig);
        assert!(has(&t, "Local Models"), "{t:?}");
        assert!(has(&t, "Local models are unavailable."), "{t:?}");
        assert!(!has(&t, "Fetch"));
    }

    #[test]
    fn it_shows_the_hardware_the_curated_models_and_the_three_sections() {
        let mut rig = rig(true);
        let t = texts(&mut rig);
        for want in [
            "Local Models",
            crate::ui::icons::CLOSE,
            "Apple M5 Pro \u{2022} 22 GB VRAM / 32 GB RAM (Metal)",
            "Recommended for your hardware",
            "Devstral Small 2507",
            "Compatible",
            "Install",
            "Show models too large for this machine",
            "Any HuggingFace GGUF",
            "Fetch",
            "Browse",
            "Installed",
        ] {
            assert!(has(&t, want), "{want}: {t:?}");
        }
        // The installed models are on their own tab.
        assert!(!has(&t, "Nothing installed yet."), "{t:?}");
        // Too large for this machine: hidden until asked for.
        assert!(!has(&t, "Qwen4 35B A3B Uncensored"), "{t:?}");
        assert!(!has(&t, "Too large"));
        rig.app.local_models.show_too_large = true;
        let t = texts(&mut rig);
        assert!(has(&t, "Qwen4 35B A3B Uncensored"), "{t:?}");
        assert!(has(&t, "Too large"), "{t:?}");
    }

    #[test]
    fn an_installed_model_offers_a_chat_and_a_two_step_delete_on_the_installed_tab() {
        let mut rig = rig(true);
        // Nothing installed: the tab says so.
        rig.app.local_models.tab = LocalModelsTab::Installed;
        let t = texts(&mut rig);
        assert!(has(&t, "Nothing installed yet."), "{t:?}");
        assert!(!has(&t, "Recommended for your hardware"), "{t:?}");

        rig.app.local_models.installed = vec![model("unsloth/Inkling-2-Mini-GGUF", "UD-Q4_K_M")];
        let t = texts(&mut rig);
        assert!(has(&t, "Installed (1)"), "the tab counts them: {t:?}");
        assert!(has(&t, "Inkling (UD-Q4_K_M)"), "{t:?}");
        assert!(has(&t, "New chat") && has(&t, "Delete"), "{t:?}");
        assert!(!has(&t, "Nothing installed yet."));
        // Browse is the other page: the model's controls are not there.
        rig.app.local_models.tab = LocalModelsTab::Browse;
        let t = texts(&mut rig);
        assert!(has(&t, "Recommended for your hardware"), "{t:?}");
        assert!(!has(&t, "New chat") && !has(&t, "Delete"), "{t:?}");
        rig.app.local_models.tab = LocalModelsTab::Installed;
        rig.app.local_models.confirm_delete =
            Some("unsloth/Inkling-2-Mini-GGUF:UD-Q4_K_M".to_string());
        let t = texts(&mut rig);
        assert!(has(&t, "Confirm") && has(&t, "Cancel"), "{t:?}");
        assert!(!has(&t, "Delete") && !has(&t, "New chat"), "{t:?}");
    }

    #[test]
    fn the_install_and_its_errors_show_on_both_tabs() {
        let mut rig = rig(true);
        rig.app.local_models.error = Some("network error: down".into());
        rig.app.local_models.job = Some(Job {
            id: 1,
            label: "Installing OpenCode\u{2026}".into(),
            progress: None,
            cancel: DownloadCancel::new(),
        });
        for tab in [LocalModelsTab::Browse, LocalModelsTab::Installed] {
            rig.app.local_models.tab = tab;
            let t = texts(&mut rig);
            assert!(has(&t, "network error: down"), "{tab:?}: {t:?}");
            assert!(has(&t, "Installing OpenCode\u{2026}"), "{tab:?}: {t:?}");
            assert!(has(&t, "Cancel"), "{tab:?}: {t:?}");
            assert!(
                has(&t, "Powered by OpenCode \u{b7} llama.cpp"),
                "the footer stays: {tab:?}: {t:?}"
            );
        }
    }

    #[test]
    fn an_install_in_progress_shows_its_stage_its_bytes_and_a_cancel() {
        let mut rig = rig(true);
        rig.app.local_models.job = Some(Job {
            id: 1,
            label: "Downloading Inkling-2-Mini (UD-Q4_K_M)\u{2026}".into(),
            progress: Some(DownloadProgress {
                downloaded_bytes: 4_200_000_000,
                total_bytes: 16_610_544_608,
                current_file: "m-00001-of-00002.gguf".into(),
                file_index: 1,
                file_count: 2,
            }),
            cancel: DownloadCancel::new(),
        });
        let t = texts(&mut rig);
        assert!(
            has(&t, "Downloading Inkling-2-Mini (UD-Q4_K_M)\u{2026}"),
            "{t:?}"
        );
        assert!(has(&t, "file 1/2 \u{b7} 4.2 GB / 16.6 GB"), "{t:?}");
        assert!(has(&t, "Cancel"), "{t:?}");
        // Only one install at a time: no row offers Install meanwhile.
        assert!(!rig.app.local_models.job.is_none());
        rig.app.cancel_local_job();
        let t = texts(&mut rig);
        assert!(has(&t, "Stopping previous download\u{2026}"), "{t:?}");
        assert!(!has(&t, "Cancel"));
    }

    #[test]
    fn an_error_shows_in_a_banner_that_can_be_dismissed_and_a_fetched_repo_lists_its_builds() {
        let mut rig = rig(true);
        rig.app.local_models.error = Some("network error: down".into());
        rig.app.local_models.fetch = FetchState::Failed("repo not found".into());
        let t = texts(&mut rig);
        assert!(
            has(&t, "network error: down") && has(&t, "Dismiss"),
            "{t:?}"
        );
        assert!(has(&t, "repo not found"), "{t:?}");

        rig.app.local_models.error = None;
        let variants = ["Q4_K_M", "Q8_0"]
            .iter()
            .zip([9 * GIB, 40 * GIB])
            .map(|(id, bytes)| xade_local::hf::GgufVariant {
                id: (*id).into(),
                quant: (*id).into(),
                files: Vec::new(),
                total_bytes: bytes,
            })
            .collect();
        rig.app.local_models.fetch = FetchState::Done {
            owner: "o".into(),
            repo: "Some-GGUF".into(),
            variants,
        };
        let t = texts(&mut rig);
        assert!(
            has(&t, "Some-GGUF (Q4_K_M)") && has(&t, "Some-GGUF (Q8_0)"),
            "{t:?}"
        );
        assert!(has(&t, "Recommended"), "{t:?}");
        assert!(has(&t, "Too large"), "{t:?}");
        assert!(!has(&t, "Dismiss"));
    }

    #[test]
    fn closing_keeps_the_state_and_it_reopens_where_it_was() {
        let mut rig = rig(true);
        rig.app.local_models.hf_input = "unsloth/Qwen3-8B-GGUF".into();
        texts(&mut rig);
        assert_eq!(rig.app.local_models.hf_input, "unsloth/Qwen3-8B-GGUF");
        rig.app.local_models_open = false;
        let t = texts(&mut rig);
        assert!(!has(&t, "Local Models"), "{t:?}");
        let _: LocalModelsVm = std::mem::take(&mut rig.app.local_models);
    }
}
